# The extent of an assembled `makearray` and which of its regions are empty
# (esm-spec §4.3.2). Every site that sizes a makearray or walks its regions
# reads these, so the rule lives in one place:
#
#   * a region is a list of inclusive `[start, stop]` pairs, one per axis; a
#     pair with `stop == start - 1` is the empty spelling, and a region with an
#     empty pair on any axis is empty;
#   * an empty region contributes nothing: not to the extent, not to any cell,
#     and its value is never evaluated;
#   * the extent along each axis is `1 … max stop` over the non-empty regions
#     (positions are absolute, so cells before the first start read 0), and 0
#     when every region is empty.
#
# The helpers take either the typed regions (`Int` or `ASTExpr` bounds) or the
# raw JSON ones (mount lifting works on the raw tree).

_region_int_bound(x) = (x isa Integer && !(x isa Bool)) ? Int(x) : nothing

"""
    _region_pair_empty(pair) -> Bool

Whether the bound pair `[start, stop]` is the empty spelling `stop == start - 1`.
A pair whose bounds are not both integers is not known to be empty.
"""
function _region_pair_empty(pair)
    length(pair) == 2 || return false
    lo, hi = _region_int_bound(pair[1]), _region_int_bound(pair[2])
    return lo !== nothing && hi !== nothing && hi == lo - 1
end

"""
    _makearray_region_empty(region) -> Bool

Whether a `makearray` region is empty: an empty bound pair on any axis.
"""
_makearray_region_empty(region) = any(_region_pair_empty, region)

"""
    _makearray_region_defect(region) -> Union{Nothing, Tuple{Symbol, Int}}

The load-time defect of a `makearray` region (esm-spec §4.3.2), checked on the
expanded, metaparameter-folded form, as `(kind, axis)` with `axis` 1-based:

  * `(:inverted, d)` when the pair on axis `d` has `stop < start - 1`;
  * otherwise `(:out_of_range, d)` when the region is non-empty and its start
    on axis `d` is below 1 (positions are absolute and 1-based).

`nothing` when the region is sound, or when the answer waits on a bound that
has not folded to an integer yet: an inverted pair needs both of its bounds,
and a start below 1 counts only once every pair is an integer pair, since an
unfolded pair might still turn out empty. An empty region with a start below 1
(`[0, -1]`) is not a defect.
"""
function _makearray_region_defect(region)
    folded = true
    for (d, pair) in enumerate(region)
        if !(pair isa AbstractVector && length(pair) == 2)
            folded = false
            continue
        end
        lo, hi = _region_int_bound(pair[1]), _region_int_bound(pair[2])
        if lo === nothing || hi === nothing
            folded = false
        elseif hi < lo - 1
            return (:inverted, d)
        end
    end
    (folded && !_makearray_region_empty(region)) || return nothing
    d = findfirst(pair -> _region_int_bound(pair[1]) < 1, region)
    return d === nothing ? nothing : (:out_of_range, d)
end

"""
    _makearray_extents(regions) -> Union{Vector{Int}, Nothing}
    _makearray_extents(ma::OpExpr) -> Union{Vector{Int}, Nothing}

The per-axis extent of the array a `makearray` assembles: the largest `stop`
on each axis over its non-empty regions, the rank that of the first region,
and 0 on every axis when every region is empty. `Int[]` when there are no
regions. `nothing` when a non-empty region has a different rank or a bound
that is not an integer (an unfolded metaparameter).
"""
function _makearray_extents(regions)::Union{Vector{Int}, Nothing}
    (regions === nothing || isempty(regions)) && return Int[]
    rank = length(first(regions))
    ext = zeros(Int, rank)
    for region in regions
        _makearray_region_empty(region) && continue
        length(region) == rank || return nothing
        for d in 1:rank
            length(region[d]) == 2 || return nothing
            hi = _region_int_bound(region[d][2])
            hi === nothing && return nothing
            ext[d] = max(ext[d], hi)
        end
    end
    return ext
end
_makearray_extents(ma::OpExpr) = _makearray_extents(ma.regions)

"""
    _makearray_without_empty(ma::OpExpr) -> OpExpr

`ma` with its empty regions and their values dropped; `ma` itself (the same
node) when it has none. For a consumer that rebuilds the node anyway: the
extent of the result can differ (an all-empty makearray loses its rank), so a
site that sizes the array reads [`_makearray_extents`](@ref) of `ma`.
"""
function _makearray_without_empty(ma::OpExpr)
    (ma.regions === nothing || ma.values === nothing) && return ma
    any(_makearray_region_empty, ma.regions) || return ma
    keep = findall(!_makearray_region_empty, ma.regions)
    return reconstruct(ma; regions = ma.regions[keep], values = ma.values[keep])
end
