"""
    EarthSciASTEarthSciIOExt

Wires the EarthSciIO Julia `Provider` into EarthSciAST's data-provider seam
([`provider_refresh_times`](@ref) / [`provider_sample`](@ref)), loaded
automatically whenever `EarthSciIO` is in the session alongside
EarthSciAST: `esm_problem(...; providers = Dict("<ModelPath>.<param>" => provider))`
accepts an EarthSciIO provider with no per-script glue. The key is the CONSUMING
PARAMETER's flattened name: a data source declares no variables of
its own, so the parameter IS the loaded field (esm-spec §8.5).

DELIBERATELY THIN. EarthSciAST is agnostic to dimension order: the provider sample is
handed straight to the forcing-write / const-array fold, which
linearizes it column-major against the CONSUMER's declared shape and never
inspects the data's named dims or coordinates (`_write_forcing!`,
`forcing_from_sample`, the `LinearIndices(pg.dims)` gather). So this adapter
does NOT reproject, transpose, or reorder — it returns the provider's array in
its native file order. Any grid/orientation reconciliation is the model's job
(declare the loader field in the source's native dim order, then regrid/reindex
in a coupling expression), exactly as it would be for any other provider. The
one exception is the record axis of a two-record parameter (esm-spec §8.5.1),
which the providers `providers_from_document` builds move to the first axis.

Kept a weak-dependency extension so the base package carries no EarthSciIO dependency; without it loaded, the core seam throws
a `RefreshError` naming what to load.
"""
module EarthSciASTEarthSciIOExt

using EarthSciAST: RefreshError, OutputError, StateSnapshot, VarGridding,
    derive_output_gridding, scatter_grid!, gather_flat!, OutputMeta, DimCoord,
    plan_dimension_coordinates, output_var_dims, DEFAULT_TIME_DIM
# The declared §8.5 unit conversion, parsed once per loader variable and applied
# at delivery (see `_convert_units`).
using EarthSciAST: parse_unit_conversion, apply_unit_conversion
using EarthSciAST: load_path, serialize_esm_file
# The §2.2.7 clock: the time origin and the `solver.time_span` conversion.
using EarthSciAST: time_origin
import EarthSciAST
import Dates
# The §8.5.1 record-shape rule and the deprecated written value, shared with
# flatten and validation.
using EarthSciAST: _record_shapes, _record_axis_verdict, _written_records_per_sample

# Explicit imports so we can add the extension methods to these generics.
import EarthSciAST: provider_refresh_times, provider_sample, provider_sample_times,
    provider_supports_selection
import EarthSciAST: provider_gate_spec, provider_extent_metaparameter
import EarthSciAST: providers_from_document
import EarthSciAST: build_zarr_sink, sink_output_times, sink_open!, sink_write!,
    sink_flush!, sink_close!, sink_observed_names, zarr_restart_state
import EarthSciIO

# The cadence anchors, straight from the provider (empty ⇒ CONST, which makes the
# default `provider_is_const` — `isempty(provider_refresh_times(p))` — report true
# with no extra method).
provider_refresh_times(p::EarthSciIO.Provider) = EarthSciIO.refresh_times(p)

# The anchors of the records `EarthSciIO.sample_at(p, t)` holds, in record
# order, on `p`'s own clock (seconds from its time origin, Unix seconds without
# one): the record at or before `t`, then for two records per sample its
# successor. Empty for a CONST provider. EarthSciIO's own `_sample_url_times`
# answers it: the anchor its sampler snaps `t` to (by the calendar for a
# `temporal` provider, so a `P1M` source's months exactly) and the successor
# its bracket reads, which is absent where the bracket holds its last record
# (the successor at or past the source's `stop`, or the last tick of a `times`
# grid); the held record is then listed twice, as the sample holds it. A
# successor whose file cannot be read or does not hold it also makes the
# bracket hold, which only a read shows and this does not reflect. A `t`
# before the first record raises what `sample_at` raises.
function _record_anchors(p::EarthSciIO.Provider, t::Float64)
    EarthSciIO.is_const(p) && return Float64[]
    anchors = collect(Float64, EarthSciIO._sample_url_times(p, t))
    p.records_per_sample == 2 && length(anchors) == 1 && push!(anchors, anchors[1])
    return anchors
end

provider_sample_times(p::EarthSciIO.Provider, t::Real) = _record_anchors(p, Float64(t))

# Capability bridge: whether this provider can push a projection down (true for a
# store-backed zarr provider, false for a whole-file reader). The generic default
# (`provider_supports_selection(::Any) = false`, data_refresh.jl) already covers
# every non-EarthSciIO source.
provider_supports_selection(p::EarthSciIO.Provider) = EarthSciIO.supports_selection(p)

# Translate the provider-NEUTRAL, 1-based, per-axis positional `selection` into
# EarthSciIO's native `Dict("axes" => [...])` with 0-based indices:
#   Colon()                       → "all"                     (whole axis)
#   Integer i                     → Dict("indices" => [i-1])  (single fixed index)
#   AbstractVector v (of Integer) → Dict("indices" => v .- 1) (ordered index list)
# 1-based is validated here (every index ≥ 1) so an accidental 0-based caller gets
# a clear error rather than a silently-shifted, off-by-one slice.
function _neutral_selection_to_native(selection::AbstractVector)
    axes = Any[]
    for (d, ax) in enumerate(selection)
        if ax isa Colon
            push!(axes, "all")
        elseif ax isa Integer
            ax >= 1 || throw(
                RefreshError(
                    "selection axis $d: index must be 1-based (≥ 1), got $ax",
                    EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
                )
            )
            push!(axes, Dict("indices" => [Int(ax) - 1]))
        elseif ax isa AbstractVector{<:Integer}
            idx = collect(Int, ax)
            all(>=(1), idx) || throw(
                RefreshError(
                    "selection axis $d: indices must be 1-based (≥ 1), got $idx",
                    EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
                )
            )
            push!(axes, Dict("indices" => idx .- 1))
        else
            throw(
                RefreshError(
                    "selection axis $d: unrecognized entry $(ax)::$(typeof(ax)); use " *
                        "Colon() (whole axis), an Integer (1-based single index), or an " *
                        "AbstractVector{<:Integer} (1-based ordered index list)",
                    EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
                )
            )
        end
    end
    return Dict("axes" => axes)
end
_neutral_selection_to_native(selection) = throw(
    RefreshError(
        "selection must be an AbstractVector with one entry per native axis " *
            "(Colon / Integer / integer vector), got $(typeof(selection))",
        EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
    )
)

# One forcing field at cadence tick `t`, in the source's NATIVE layout (no
# reorder — see the module docstring). `providers` is keyed one entry per consumer
# variable, so a sample carries exactly one data variable; a multi-variable blob
# is a binding error the caller must split (EarthSciAST can't know which field a bare
# array means). Returns the bare `AbstractArray` that `_write_forcing!` /
# `forcing_from_sample` expect for a single-variable sample.
#
# `selection===nothing` (default) samples the whole array. A non-nothing `selection` is translated to the native zarr
# `select` and pushed down so only the intersecting chunks are fetched; the gated
# axis is returned in EXACTLY the requested index order (the reader gathers in the
# order of the index vector — see EarthSciIO `_resolve_axis`/`_assemble`).
function provider_sample(p::EarthSciIO.Provider, t::Real; selection = nothing)
    if selection === nothing
        nds = EarthSciIO.refresh(p, Float64(t))          # == materialize(p, t)
    else
        provider_supports_selection(p) || throw(
            RefreshError(
                "provider does not support selection/pushdown: $(typeof(p)) is not a " *
                    "store-backed reader (provider_supports_selection is false). Sample it " *
                    "without a `selection`, or bind a pushdown-capable provider (zarr)",
                EarthSciAST.ERROR_CODES.PROVIDER_METHOD_MISSING
            )
        )
        native = _neutral_selection_to_native(selection)
        nds = EarthSciIO.refresh(p, Float64(t); select = native)
    end
    vars = EarthSciIO.variable_names(nds)
    length(vars) == 1 || throw(
        RefreshError(
            "EarthSciIO provider yields $(length(vars)) variables $(vars); bind one " *
                "provider per consumer variable (providers[\"<ModelPath>.<param>\"] => " *
                "provider) so " *
                "each sample is a single field, or slice the provider upstream",
            EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
        )
    )
    return nds[vars[1]].data
end

# --------------------------------------------------------------------------- #
# providers_from_document — document-declared provider construction. The
# document's `data_sources` say WHAT to read (source URL, ingest options) and
# `metadata.esio_format` says HOW (the EarthSciIO format registry name).
#
# The BINDING lives on the consumer: a source exposes no variables of its own,
# and a model reads one by declaring a PARAMETER whose `update` names the source
# and binds a `file_variable` (esm-spec §8.5). So the walk is over the models'
# parameters, and each provider is keyed by the CONSUMING PARAMETER's flattened
# name ("<ModelPath>.<param>") — which is exactly the name `esm_problem`'s
# providers contract binds ("one provider per consumer variable"), the name the
# single-variable `provider_sample` adapter returns, and the name the
# record-derived pushdown path attaches its per-key gate to. All the parameters
# drawing from one source share that source's Cache (a per-source subdir under
# `cache_root`), so a store's metadata objects are fetched once.
# --------------------------------------------------------------------------- #

# Raw document from any accepted carrier — a native `Dict`, a path, or an
# `EsmFile`. `providers_from_document` needs the WHOLE document, not just its
# `data_sources`: a `select` range bound may name a `metaparameters` entry, and
# the bindings live on the models' parameters.
_doc_raw(doc::AbstractDict) = doc
_doc_raw(doc::AbstractString) = _doc_raw(load_path(doc))
# EsmFile (or anything typed that serializes): reuse the round-trip emitter.
_doc_raw(file) = _doc_raw(serialize_esm_file(file))

# --------------------------------------------------------------------------- #
# The DECLARED ingest (esm-spec §8.9). Between the bytes and a usable array sit
# four document fields — how the format decodes (`reader_options`), how a text
# column becomes numbers (`codes`), which records are real (`record_filter`),
# and what the loader delivers (`select`) — plus a fifth, `extent`, by which a
# loader tells `esm_problem` its own record count. NONE of them is a caller-side
# transform any more: a runner that does not know this model can run it.
# --------------------------------------------------------------------------- #

"""A loader variable's declared string→number code map (`codes`, §8.9.1).
`unmapped` is `:drop` (lose the whole record), `:error`, or a `Float64`."""
struct CodeMap
    map::Dict{String, Float64}
    case_insensitive::Bool
    unmapped::Union{Symbol, Float64}
end

# The code for one raw cell, or `nothing` when it is unmapped and the declared
# policy is to drop the record. Surrounding whitespace is always trimmed.
function _code_lookup(cm::CodeMap, raw::AbstractString, var::AbstractString)
    key = strip(String(raw))
    cm.case_insensitive && (key = uppercase(key))
    haskey(cm.map, key) && return cm.map[key]
    cm.unmapped isa Float64 && return cm.unmapped::Float64
    cm.unmapped === :drop && return nothing
    throw(
        RefreshError(
            "loader variable '$var': value $(repr(String(raw))) is not in its declared " *
                "`codes` map (set codes.unmapped to \"drop\" or a number to accept it)",
            EarthSciAST.ERROR_CODES.PROVIDER_DATA_INVALID
        )
    )
end

"""One column of a record-table loader: where it comes from, how it decodes."""
struct ColumnSpec
    # The CONSUMING PARAMETER's flattened name ("Ingest.lon") — the column's
    # identity, because two models may bind a same-named parameter to one source
    # with different `file_variable`s and their columns must not collide.
    name::String
    file_variable::String     # the on-disk column
    codes::Union{Nothing, CodeMap}
    # The declared `unit_conversion` (esm-spec §8.5), parsed; `nothing` when the
    # variable declares none.
    unit_conversion::Any
end

"""
A record-table loader's decode, SHARED by its per-variable providers.

A `points` loader declaring a `record_filter` or a `codes` map is a TABLE, not a
bag of independent arrays: which rows survive is a property of the whole
RECORD, so every column must be filtered by the same mask or the columns
silently misalign (esm-spec §8.9.3). That forces one decode — this type —
rather than one per variable, which also means the 69 MB FF10 zip is unzipped
and parsed once for all eight of its columns instead of eight times.

Materialized lazily on first use and then held: `esm_problem` samples the providers
one after another (single-threaded, which is why the memo needs no lock), and
the second must not re-read.

On a time-varying source the decode follows time: it is keyed by the source's
RECORD ANCHOR (the last refresh anchor at or before the requested instant, in
Unix seconds; a const source has the one key `nothing`), decoded with
EarthSciIO's stateless `sample_at` at that instant, and only the most recent
decode is held. Every column served for an instant comes from the decode for
that instant's anchor, so the columns stay aligned across a refresh.
"""
mutable struct RecordTable
    loader::String
    provider::EarthSciIO.Provider
    columns::Vector{ColumnSpec}
    require_finite::Vector{String}      # FILE variable names (esm-spec §8.9)
    extent_only::Bool
    anchor::Union{Nothing, Float64}     # the anchor `cache` was decoded at
    cache::Union{Nothing, Dict{String, Vector{Float64}}, Int}
end

RecordTable(loader, provider, columns, require_finite; extent_only = false) =
    RecordTable(loader, provider, columns, require_finite, extent_only, nothing, nothing)

# The record anchor (Unix seconds) the source is in at instant `u`: the
# anchor at or before it that the sampler reads (`_record_anchors`), whether or
# not it is inside the run window, `nothing` for a const source.
_record_anchor(p::EarthSciIO.Provider, u::Float64) =
    EarthSciIO.is_const(p) ? nothing : first(_record_anchors(p, u))

# One numeric EarthSciIO column widened to Float64. A TEXT column with no
# `codes` map is a modelling mistake, not a silent drop: a model forcing must be
# numeric, so it is refused at the loader boundary (§8.9.1).
function _widen_column(name::AbstractString, data)
    eltype(data) <: Real && return Float64[Float64(x) for x in data]
    throw(
        RefreshError(
            "loader variable '$name' decoded as strings; a model forcing must be " *
                "numeric (declare a `codes` map for it)",
            EarthSciAST.ERROR_CODES.PROVIDER_DATA_INVALID
        )
    )
end

"""Decode + filter once per record anchor; every later column read at that anchor
is free. `u` is the instant in Unix seconds (ignored for a const source)."""
function _table_columns(t::RecordTable, u::Float64)
    anchor = _record_anchor(t.provider, u)
    t.cache === nothing || isequal(t.anchor, anchor) || (t.cache = nothing)
    t.cache === nothing || return t.cache
    nds = anchor === nothing ? EarthSciIO.sample_at(t.provider) :
        EarthSciIO.sample_at(t.provider, anchor)

    # Raw columns (unfiltered), plus the per-record keep mask that the `codes`
    # drops and the finite requirement build up together.
    raw = Dict{String, Vector{Float64}}()
    by_file = Dict{String, Vector{Float64}}()
    keep = Bool[]
    nrec = -1
    for spec in t.columns
        haskey(nds.variables, spec.file_variable) || throw(
            RefreshError(
                "loader '$(t.loader)': the reader returned no column " *
                    "'$(spec.file_variable)' for variable '$(spec.name)' " *
                    "(present: $(EarthSciIO.variable_names(nds)))",
                EarthSciAST.ERROR_CODES.UNDEFINED_VARIABLE
            )
        )
        f = nds.variables[spec.file_variable]
        ndims(f.data) == 1 || throw(
            RefreshError(
                "loader '$(t.loader)' declares a record filter, but variable " *
                    "'$(spec.name)' is rank $(ndims(f.data)) $(size(f.data)); a record " *
                    "filter needs a single record axis",
                EarthSciAST.ERROR_CODES.ARRAY_SHAPE_MISMATCH
            )
        )
        n = length(f.data)
        if nrec < 0
            nrec = n
            keep = trues(n)
        elseif nrec != n
            throw(
                RefreshError(
                    "loader '$(t.loader)': column '$(spec.name)' has $n records but an " *
                        "earlier column has $nrec; the reader did not return one aligned table",
                    EarthSciAST.ERROR_CODES.PROVIDER_EXTENT_CONFLICT
                )
            )
        end
        # Pinned bindings still have to align, but only the decoders used by
        # the shared mask contribute to an extent-only read.
        if t.extent_only
            drops_rows = spec.codes !== nothing && spec.codes.unmapped === :drop
            used_by_finite = spec.file_variable in t.require_finite && !haskey(by_file, spec.file_variable)
            (drops_rows || used_by_finite) || continue
        end
        col = if spec.codes === nothing
            _widen_column(spec.name, f.data)
        elseif eltype(f.data) <: AbstractString
            col = Vector{Float64}(undef, n)
            for i in 1:n
                v = _code_lookup(spec.codes, f.data[i], spec.name)
                if v === nothing
                    keep[i] = false
                    col[i] = NaN
                else
                    col[i] = v
                end
            end
            col
        else
            throw(
                RefreshError(
                    "loader '$(t.loader)' variable '$(spec.name)' declares `codes`, but " *
                        "the column decoded as $(eltype(f.data)); a code map maps a TEXT " *
                        "column to numbers",
                    EarthSciAST.ERROR_CODES.PROVIDER_DATA_INVALID
                )
            )
        end
        t.extent_only || (raw[spec.name] = col)
        get!(by_file, spec.file_variable, col)
    end
    nrec < 0 && (nrec = 0)

    # `require_finite` names FILE variables (esm-spec §8.9): a source
    # declares no variables of its own, so the filter is stated in the reader's
    # vocabulary. Resolve it there — through a bound parameter's already-decoded
    # column when one reads it, and straight from the reader otherwise, since a
    # source may filter on a column no parameter goes on to read.
    for name in t.require_finite
        col = if haskey(by_file, name)
            by_file[name]
        elseif haskey(nds.variables, name)
            _widen_column(name, nds.variables[name].data)
        else
            throw(
                RefreshError(
                    "loader '$(t.loader)': record_filter.require_finite names file " *
                        "variable '$name', which the source does not deliver (present: " *
                        "$(EarthSciIO.variable_names(nds)))",
                    EarthSciAST.ERROR_CODES.UNDEFINED_VARIABLE
                )
            )
        end
        length(col) == nrec || throw(
            RefreshError(
                "loader '$(t.loader)': record_filter.require_finite column '$name' has " *
                    "$(length(col)) records but the table has $nrec",
                EarthSciAST.ERROR_CODES.PROVIDER_EXTENT_CONFLICT
            )
        )
        for i in 1:nrec
            isfinite(col[i]) || (keep[i] = false)
        end
    end

    kept = count(keep)
    out = t.extent_only ? kept : Dict{String, Vector{Float64}}(name => col[keep] for (name, col) in raw)
    kept == nrec ||
        @info "loader '$(t.loader)': $nrec records read, $kept kept by its declared record filter"
    t.anchor = anchor
    t.cache = out
    return out
end

function _table_column(t::RecordTable, name::AbstractString, u::Float64)
    cols = _table_columns(t, u)
    # A one-based range lets each pinned binding apply its own declared
    # selection to the kept rows without allocating or using column values.
    cols isa Int && return Base.OneTo(cols)
    haskey(cols, name) || throw(
        RefreshError(
            "loader '$(t.loader)' has no column '$name' (declared: $(sort!(collect(keys(cols)))))",
            EarthSciAST.ERROR_CODES.UNDEFINED_VARIABLE
        )
    )
    return cols[name]
end

# --- `select`: the per-axis vocabulary, parsed once (§8.9.2) ----------------- #

# A `range` bound may be an integer or the NAME of a metaparameter, which
# resolves to that metaparameter's document default — so a loader can say
# `W[0:N_SRC]` in the model's own terms instead of repeating 52411 and drifting
# from the index set sized by the same metaparameter.
function _resolve_bound(doc, ctx::AbstractString, what::AbstractString, v)
    v isa Integer && return Int(v)
    v isa AbstractString || throw(
        RefreshError(
            "$ctx: range.$what must be an integer or a metaparameter name, got $(repr(v))",
            EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID
        )
    )
    mps = get(doc, "metaparameters", nothing)
    mp = mps isa AbstractDict ? get(mps, String(v), nothing) : nothing
    d = mp isa AbstractDict ? get(mp, "default", nothing) : nothing
    d isa Integer || throw(
        RefreshError(
            "$ctx: range.$what names $(repr(String(v))), which is not a metaparameter " *
                "with an integer default",
            EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID
        )
    )
    return Int(d)
end

# One axis of a declared `select.axes` (§8.9.2), parsed once. Indices are the
# document's 0-based ones.
abstract type _AxisSelect end
struct _AllAxis <: _AxisSelect end                      # "all"
struct _FixedAxis <: _AxisSelect                        # {"fixed": i}: one index, axis dropped
    index::Int
end
struct _RangeAxis <: _AxisSelect                        # {"range": {start, stop, step}}, stop exclusive
    start::Int
    stop::Int
    step::Int
end
struct _GatedAxis <: _AxisSelect                        # {"gated_by": set}: resolved by value invention
    set::String
end

function _parse_select_axis(doc, ctx::AbstractString, i::Int, ax)::_AxisSelect
    (ax == "all") && return _AllAxis()
    ax isa AbstractDict || throw(
        RefreshError(
            "$ctx axis $i: expected \"all\" or an object, got $(repr(ax))",
            EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID
        )
    )
    ks = Set(String(k) for k in keys(ax))
    if ks == Set(["fixed"])
        fx = ax["fixed"]
        return _FixedAxis(Int(fx isa AbstractVector ? first(fx) : fx))
    elseif ks == Set(["range"])
        r = ax["range"]
        r isa AbstractDict && haskey(r, "stop") || throw(
            RefreshError(
                "$ctx axis $i: range needs a \"stop\"",
                EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID
            )
        )
        start = haskey(r, "start") ? _resolve_bound(doc, "$ctx axis $i", "start", r["start"]) : 0
        stop = _resolve_bound(doc, "$ctx axis $i", "stop", r["stop"])
        step = haskey(r, "step") ? _resolve_bound(doc, "$ctx axis $i", "step", r["step"]) : 1
        step >= 1 || throw(RefreshError("$ctx axis $i: range.step must be >= 1, got $step", EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID))
        return _RangeAxis(start, stop, step)
    elseif ks == Set(["gated_by"])
        return _GatedAxis(String(ax["gated_by"]))
    end
    throw(
        RefreshError(
            "$ctx axis $i: unrecognised axis selector keys $(sort!(collect(ks))); one axis " *
                "is \"all\", {\"fixed\": i}, {\"range\": {start, stop, step}} or " *
                "{\"gated_by\": \"<derived set>\"}",
            EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID
        )
    )
end

# The axis in the gate vocabulary EarthSciAST's build speaks
# (`provider_gate_spec`, src/data_refresh.jl).
_gate_axis(::_AllAxis) = "all"
_gate_axis(a::_FixedAxis) = Dict{String, Any}("fixed" => a.index)
_gate_axis(a::_RangeAxis) = Dict{String, Any}(
    "range" => Dict{String, Any}("start" => a.start, "stop" => a.stop, "step" => a.step)
)
_gate_axis(a::_GatedAxis) = Dict{String, Any}("gated_by" => a.set)

# The axis as EarthSciIO's native reader selection. A contiguous range stays a
# `slice` rather than expanding to a long index list, so a store-backed reader
# fetches only the intersecting chunks. A gated axis is never pushed to the
# reader (it is resolved by value invention first).
_native_axis(::_AllAxis) = "all"
_native_axis(a::_FixedAxis) = Dict("indices" => [a.index])
_native_axis(a::_RangeAxis) = Dict("slice" => [a.start, a.stop, a.step])

# The 1-based index this axis takes out of a materialized axis of length `dim`,
# and whether the axis is dropped afterwards.
_take_axis(::_AllAxis, key, i, dim) = (Colon(), false)
function _take_axis(a::_FixedAxis, key, i, dim)
    0 <= a.index < dim || throw(
        RefreshError(
            "provider '$key': the declared select reaches index $(a.index) on axis $i, " *
                "whose native length is $dim",
            EarthSciAST.ERROR_CODES.PROVIDER_EXTENT_CONFLICT
        )
    )
    return ((a.index + 1):(a.index + 1), true)
end
function _take_axis(a::_RangeAxis, key, i, dim)
    a.stop <= dim || throw(
        RefreshError(
            "provider '$key': the declared select reaches index $(a.stop - 1) on " *
                "axis $i, whose native length is $dim",
            EarthSciAST.ERROR_CODES.PROVIDER_EXTENT_CONFLICT
        )
    )
    return ((a.start + 1):a.step:a.stop, false)
end
_take_axis(a::_GatedAxis, key, i, dim) = throw(
    RefreshError(
        "provider '$key': axis $i gates on '$(a.set)', which is " *
            "resolved by value-invention inside esm_problem, not by an eager sample",
        EarthSciAST.ERROR_CODES.DERIVED_INDEX_SET_UNMATERIALIZED
    )
)

function _parse_declared_select(doc, ctx::AbstractString, node)
    sel = get(node, "select", nothing)
    sel === nothing && return nothing
    sel isa AbstractDict || throw(RefreshError("$ctx.select must be an object", EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID))
    axes = get(sel, "axes", nothing)
    axes isa AbstractVector || throw(RefreshError("$ctx.select needs an \"axes\" array", EarthSciAST.ERROR_CODES.PROVIDER_GATE_INVALID))
    return _AxisSelect[_parse_select_axis(doc, "$ctx.select", i, ax) for (i, ax) in enumerate(axes)]
end

function _parse_codes(ctx::AbstractString, vd)
    codes = get(vd, "codes", nothing)
    codes === nothing && return nothing
    codes isa AbstractDict || throw(RefreshError("$ctx.codes must be an object", EarthSciAST.ERROR_CODES.SCHEMA_VALIDATION_ERROR))
    m = get(codes, "map", nothing)
    m isa AbstractDict || throw(RefreshError("$ctx.codes needs a \"map\" object", EarthSciAST.ERROR_CODES.SCHEMA_VALIDATION_ERROR))
    ci = Bool(get(codes, "case_insensitive", false))
    unmapped = if !haskey(codes, "unmapped")
        :error                                   # fail-closed default
    else
        u = codes["unmapped"]
        u == "drop" ? :drop : u == "error" ? :error :
            u isa Real ? Float64(u) :
            throw(RefreshError("$ctx.codes.unmapped must be \"drop\", \"error\" or a number", EarthSciAST.ERROR_CODES.SCHEMA_VALIDATION_ERROR))
    end
    out = Dict{String, Float64}()
    for (k, v) in m
        v isa Real || throw(RefreshError("$ctx.codes.map[$(repr(String(k)))] must be a number", EarthSciAST.ERROR_CODES.SCHEMA_VALIDATION_ERROR))
        out[ci ? uppercase(String(k)) : String(k)] = Float64(v)
    end
    return CodeMap(out, ci, unmapped)
end

_declared_to_native(axes::Vector{_AxisSelect}) = Dict("axes" => Any[_native_axis(ax) for ax in axes])

# Apply the declared axes to an ALREADY-materialized array: take each axis's
# indices, then DROP the `fixed` axes (a fixed index is a choice, not a
# dimension). The reader-pushed and engine-applied paths MUST agree exactly;
# this is the second of the two.
function _apply_declared_select(key::AbstractString, arr::AbstractArray, axes::Vector{_AxisSelect})
    all(ax -> ax isa _AllAxis, axes) && return arr
    length(axes) == ndims(arr) || throw(
        RefreshError(
            "provider '$key': the declared select has $(length(axes)) axes but the array " *
                "is rank $(ndims(arr)) $(size(arr))",
            EarthSciAST.ERROR_CODES.ARRAY_SHAPE_MISMATCH
        )
    )
    idx = Any[]
    drop = Int[]
    for (i, ax) in enumerate(axes)
        r, dropped = _take_axis(ax, key, i, size(arr, i))
        push!(idx, r)
        dropped && push!(drop, i)
    end
    out = arr[idx...]
    isempty(drop) && return out
    return dropdims(out; dims = Tuple(drop))
end

"""
    DeclaredProvider

One loader VARIABLE, served with the ingest its document declares (§8.9): the
format's decode options, an optional shared [`RecordTable`], the per-axis
`select`, and the metaparameter its extent binds. A loader with none of those
degenerates to a bare EarthSciIO provider read whole — the pre-§8.9 behaviour.

It runs on the MODEL clock (esm-spec §2.2.7): `origin` is the instant of model
time 0 in Unix seconds, a sample at model time `t` reads the instant
`origin + t`, and [`provider_refresh_times`](@ref) reports the source's anchors
as `unix - origin`.
"""
struct DeclaredProvider
    key::String                                   # "<ModelPath>.<param>"
    varname::String                               # its LOCAL name (the model array)
    inner::EarthSciIO.Provider
    table::Union{Nothing, RecordTable}
    column::String
    # The EFFECTIVE axes of the delivered array: the declared select, with a
    # leading "all" for the record axis when the parameter receives two records.
    select::Union{Nothing, Vector{_AxisSelect}}
    push_to_reader::Bool                          # where `select` is honoured
    extent_mp::Union{Nothing, String}
    unit_conversion::Any                          # the declared §8.5 conversion
    origin::Float64                               # model time 0, in Unix seconds
    # A source whose `temporal` declares a `start` is TIME-VARYING: it is read
    # at `t`, its declared select covers the file variable's dims other than
    # `time_dim` (§8.9.2), and with `records = 2` the delivered array carries
    # the two bracketing records along a leading record axis (§8.5.1).
    time_varying::Bool
    time_dim::String                              # `temporal.time_variable`
    records::Int                                  # records per sample (§8.5.1 record shape)
end

# A constant source's provider: no time dim, one record per sample.
DeclaredProvider(key, varname, inner, table, column, select, push, extent_mp, uc, origin) =
    DeclaredProvider(
    key, varname, inner, table, column, select, push, extent_mp, uc, origin,
    false, "time", 1
)

_is_const(p::DeclaredProvider) = EarthSciIO.is_const(p.inner)

# The source's anchors are Unix seconds; the runtime's clock is model seconds.
provider_refresh_times(p::DeclaredProvider) =
    Float64[u - p.origin for u in EarthSciIO.refresh_times(p.inner)]

# A record-table column never supports a pushed-down selection: its rows are
# chosen by the loader's declared filter AFTER the decode, so an index pushed to
# the reader would address raw rows rather than delivered ones. Nor does a
# time-varying source: a reader-side select addresses the FILE's axes, which
# include the record axis no selection names, so its record is fetched whole
# and sliced here.
provider_supports_selection(p::DeclaredProvider) =
    p.table === nothing && _is_const(p) && EarthSciIO.supports_selection(p.inner)

provider_extent_metaparameter(p::DeclaredProvider) = p.extent_mp

_has_gated_axis(axes::Vector{_AxisSelect}) = any(ax -> ax isa _GatedAxis, axes)

# A declared select carrying a `gated_by` axis IS a provider-declared gate:
# `esm_problem` defers it past value-invention and fetches it pre-sliced to the
# materialised members, through the machinery the record-derived gate uses.
function provider_gate_spec(p::DeclaredProvider)
    p.select === nothing && return nothing
    _has_gated_axis(p.select) || return nothing
    return Dict{String, Any}(
        "axes" => Any[_gate_axis(ax) for ax in p.select], "applies_to" => Any[p.varname]
    )
end

# Produce the values in the variable's DECLARED `units` (esm-spec §8.5).
#
# Applied at DELIVERY — after the loader's decode, `codes`, `record_filter` and
# `select` — so the filter still reasons about the raw column (a conversion
# cannot turn a dropped record into a kept one) and every delivered array is
# converted exactly once, whether it arrived through the record table, a
# reader-pushed select, or the engine's gated fetch.
#
# A variable with no declared conversion returns the array untouched: this is a
# no-op for every document that does not declare one.
function _convert_units(p::DeclaredProvider, arr)
    p.unit_conversion === nothing && return arr
    return apply_unit_conversion(arr, p.unit_conversion; variable_name = p.key)
end

# The single data variable of a sample (dims and data).
function _only_field(key::AbstractString, nds)
    vars = EarthSciIO.variable_names(nds)
    length(vars) == 1 || throw(
        RefreshError(
            "provider '$key': the reader returned $(length(vars)) variables $vars",
            EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
        )
    )
    return nds[vars[1]]
end

# The whole record at model time `t` (the const source's one array), read with
# EarthSciIO's stateless sampler at `origin + t`. `select` is a native reader
# select, handed over only for a const source (see `provider_supports_selection`).
# EarthSciIO drops the time dim for one record per sample and keeps it IN PLACE
# for two (its position in the file's dims), so a two-record field has
# `time_dim` moved to axis 1 here, before any select is applied (esm-spec
# §8.5.1).
function _sample_inner(p::DeclaredProvider, t::Real; select = nothing)
    if _is_const(p)
        return _only_field(p.key, EarthSciIO.materialize(p.inner; select = select)).data
    end
    select === nothing || throw(
        RefreshError(
            "provider '$(p.key)': a reader-side select on a time-varying source " *
                "would address the file's record axis",
            EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
        )
    )
    f = _only_field(p.key, EarthSciIO.sample_at(p.inner, p.origin + Float64(t)))
    p.records == 2 || return f.data
    pos = findfirst(==(p.time_dim), f.dims)
    pos === nothing && throw(
        RefreshError(
            "provider '$(p.key)': two records per sample are stacked along the time " *
                "dimension '$(p.time_dim)', which the field does not carry (dims: $(f.dims))",
            EarthSciAST.ERROR_CODES.ARRAY_SHAPE_MISMATCH
        )
    )
    pos == 1 && return f.data
    n = ndims(f.data)
    return permutedims(f.data, (pos, (d for d in 1:n if d != pos)...))
end

# Apply a provider-neutral, 1-based per-axis `selection` engine-side, with the
# shape a reader-pushed one has: an Integer keeps its axis at length 1.
function _apply_neutral_selection(key::AbstractString, arr::AbstractArray, selection)
    _neutral_selection_to_native(selection)       # the same validation
    length(selection) == ndims(arr) || throw(
        RefreshError(
            "provider '$key': the selection has $(length(selection)) axes but the array " *
                "is rank $(ndims(arr)) $(size(arr))",
            EarthSciAST.ERROR_CODES.ARRAY_SHAPE_MISMATCH
        )
    )
    idx = Any[ax isa Colon ? Colon() : ax isa Integer ? (Int(ax):Int(ax)) : collect(Int, ax) for ax in selection]
    return arr[idx...]
end

function provider_sample(p::DeclaredProvider, t::Real; selection = nothing)
    if selection !== nothing
        # The GATED path: `esm_problem` resolved the members and is asking for that
        # slab. It supersedes the declared select it was derived from — but NOT
        # the declared unit_conversion, which is a property of the VALUES rather
        # than of which of them were fetched. A provider that cannot push it
        # down (a time-varying source) reads the record at `t` whole and slices.
        arr = if provider_supports_selection(p)
            _sample_inner(p, t; select = _neutral_selection_to_native(selection))
        else
            _apply_neutral_selection(p.key, _record_at(p, t), selection)
        end
        return _convert_units(p, arr)
    end
    arr = _record_at(p, t)
    p.select === nothing && return _convert_units(p, arr)
    # A gated select is resolved by the engine (`provider_gate_spec`): its
    # fallback for a provider that cannot push a selection down samples the
    # record whole here and slices it to the materialised members itself.
    _has_gated_axis(p.select) && return _convert_units(p, arr)
    # Pushed to the reader, only the `fixed` axes still need dropping; applied
    # engine-side, the whole select does. Both produce the same array.
    axes = p.push_to_reader ?
        _AxisSelect[ax isa _FixedAxis ? _FixedAxis(0) : _AllAxis() for ax in p.select] :
        p.select
    return _convert_units(p, _apply_declared_select(p.key, arr, axes))
end

# The anchors, on the model clock, of the records the sample at model time `t`
# holds: a record-table column's from its table's decode anchor, any other
# source's from what `_sample_inner` reads at `origin + t`.
function provider_sample_times(p::DeclaredProvider, t::Real)
    _is_const(p) && return Float64[]
    u = p.origin + Float64(t)
    anchors = p.table === nothing ? _record_anchors(p.inner, u) :
        Float64[_record_anchor(p.table.provider, u)]
    return Float64[a - p.origin for a in anchors]
end

# The record at model time `t` before the declared select's engine-side part:
# the table column, the reader-pushed select, or the whole record.
function _record_at(p::DeclaredProvider, t::Real)
    p.table !== nothing && return _table_column(p.table, p.column, p.origin + Float64(t))
    p.select !== nothing && p.push_to_reader &&
        return _sample_inner(p, t; select = _declared_to_native(p.select))
    return _sample_inner(p, t)
end

# Every (flattened-name, declaration-dict) pair of a raw component tree,
# recursing through `subsystems` exactly as `flatten` namespaces them. `vars_key`
# is where the declarations live: `"variables"` on a model, `"parameters"` on a
# reaction system.
function _walk_model_variables(models, prefix::String, cb; vars_key::String = "variables")
    models isa AbstractDict || return
    for mname0 in sort!(String[String(k) for k in keys(models)])
        m = models[mname0]
        m isa AbstractDict || continue
        path = isempty(prefix) ? mname0 : "$(prefix).$(mname0)"
        vars = get(m, vars_key, nothing)
        if vars isa AbstractDict
            for vname0 in sort!(String[String(k) for k in keys(vars)])
                cb("$(path).$(vname0)", vname0, vars[vname0])
            end
        end
        _walk_model_variables(get(m, "subsystems", nothing), path, cb; vars_key)
    end
    return
end

# The FIRST `data` rule of a parameter's `update`, or `nothing`. `update` is a
# single rule object or an ordered array of two or more (esm-spec §5.4).
function _data_update_rule(vd)
    vd isa AbstractDict || return nothing
    u = get(vd, "update", nothing)
    rules = u isa AbstractVector ? u : (u isa AbstractDict ? Any[u] : Any[])
    for r in rules
        r isa AbstractDict && get(r, "kind", nothing) == "data" && return r
    end
    return nothing
end

# --- the model clock (esm-spec §2.2.7) ----------------------------------------- #

# The run window as Unix seconds: a 2-tuple (or 2-vector) whose entries are each
# a `DateTime` (read as UTC) or a real number of Unix seconds.
_window_seconds(::Nothing) = nothing
function _window_seconds(window)
    (window isa Tuple || window isa AbstractVector) && length(window) == 2 || throw(
        ArgumentError(
            "providers_from_document: window must be a 2-tuple (start, stop) of " *
                "DateTimes (UTC) or Unix seconds, got $(repr(window))"
        )
    )
    return (_window_entry("start", window[1]), _window_entry("stop", window[2]))
end
_window_entry(::String, v::Dates.DateTime) = Dates.datetime2unix(v)
function _window_entry(which::String, v)
    (v isa Real && !(v isa Bool) && isfinite(v)) || throw(
        ArgumentError(
            "providers_from_document: window $which must be a DateTime (UTC) or a " *
                "finite number of Unix seconds, got $(repr(v))::$(typeof(v))"
        )
    )
    return Float64(v)
end

# The `domain` reduced to the one origin field a loader honours: a
# `reference_time`, else a `start`, that is present and not empty (§2.2.7: the
# loaders skip an empty one). `nothing` when neither applies.
function _origin_domain(raw)
    domain = get(raw, "domain", nothing)
    domain isa AbstractDict || return nothing
    temporal = get(domain, "temporal", nothing)
    temporal isa AbstractDict || return nothing
    for key in ("reference_time", "start")
        v = get(temporal, key, nothing)
        (v === nothing || v == "") && continue
        return Dict{String, Any}("temporal" => Dict{String, Any}(key => v))
    end
    return nothing
end

# The UTC instant of model time 0, in Unix seconds, and the run window (Unix
# seconds, or `nothing` for an unbounded provider). The origin is, first match
# wins, the document's `domain.temporal.reference_time`, its `start`, the start
# of the run `window`, the POSIX epoch. With no `window`, the document's
# `solver.time_span` (counted from that origin) supplies one.
function _model_clock(raw, window)
    win = _window_seconds(window)
    odomain = _origin_domain(raw)
    # `time_origin` reads the field exactly as the clock accessors do, so an
    # unreadable one raises their `time_origin_invalid`.
    origin = odomain !== nothing ? time_origin(odomain) :
        win !== nothing ? win[1] : 0.0
    win === nothing || return origin, win
    solver = get(raw, "solver", nothing)
    span = solver isa AbstractDict ? get(solver, "time_span", nothing) : nothing
    span isa AbstractDict || return origin, nothing
    r = EarthSciAST._time_span_interval(get(span, "start", nothing), get(span, "end", nothing), odomain)
    r isa EarthSciAST._TimeSpanFault && throw(EarthSciAST._solver_time_span_invalid_error(r))
    return origin, (origin + r[1], origin + r[2])
end

# A `records_per_sample` value as read from the raw document or the run-time
# option (esm-spec §8.5.1): a JSON number whose value is the integer 1 or 2.
# `2.0` is 2; `1.5`, `3`, `"2"` and `true` are refused, never rounded.
function _strict_records_per_sample(key::AbstractString, where::AbstractString, v)::Int
    v isa Real && !(v isa Bool) && (v == 1 || v == 2) && return v == 1 ? 1 : 2
    throw(
        RefreshError(
            "parameter '$key': records_per_sample from $where is $(repr(v)); it must " *
                "be the number 1 or 2",
            EarthSciAST.ERROR_CODES.RECORDS_PER_SAMPLE_INVALID
        )
    )
end

# Whether a raw `data_sources` entry is time-varying: its `temporal` declares a
# non-empty `start` (EarthSciIO reads anything else as time-invariant).
function _has_temporal_start(ld)
    t = get(ld, "temporal", nothing)
    t isa AbstractDict || return false
    st = get(t, "start", nothing)
    return st !== nothing && st != ""
end

# The declared `shape` of the variable a scoped name `Model[.Sub…].var` (or the
# reaction-system parameter `System[.Sub…].param`) names in the raw document
# (`[]` when it declares none), or `nothing` when it cannot be reached (not
# found, or behind a `ref` not yet mounted).
function _raw_declared_shape(raw, scoped::AbstractString)
    parts = split(scoped, '.')
    length(parts) < 2 && return nothing
    models = get(raw, "models", nothing)
    in_models = models isa AbstractDict && haskey(models, String(parts[1]))
    section = in_models ? models : get(raw, "reaction_systems", nothing)
    section isa AbstractDict || return nothing
    node = get(section, String(parts[1]), nothing)
    for seg in parts[2:(end - 1)]
        node isa AbstractDict || return nothing
        subs = get(node, "subsystems", nothing)
        subs isa AbstractDict || return nothing
        node = get(subs, String(seg), nothing)
    end
    node isa AbstractDict || return nothing
    vars = get(node, in_models ? "variables" : "parameters", nothing)
    vars isa AbstractDict || return nothing
    vd = get(vars, String(parts[end]), nothing)
    vd isa AbstractDict || return nothing
    shape = get(vd, "shape", nothing)
    return shape isa AbstractVector ? String[String(x) for x in shape] : String[]
end

# How many records the consuming parameter `key` (declaration `decl`) receives,
# from its record shape on the raw document (esm-spec §8.5.1): its own `shape`,
# else the declared shapes of its `param_to_var` targets in the raw `coupling`,
# each first entry looked up in the raw `index_sets` for `"records": true`.
# `nothing` when the raw document cannot show the record shape: every target is
# unreachable, or the parameter is shapeless, mapped by no inline entry, and a
# `coupling_import` (which only `flatten` expands) could still bring one. A
# misplaced record axis is refused (`record_axis_misplaced`).
function _raw_records_received(raw, key::AbstractString, decl)
    isets = get(raw, "index_sets", nothing)
    function is_record_axis(n)
        isets isa AbstractDict || return false
        d = get(isets, n, nothing)
        return d isa AbstractDict && get(d, "kind", nothing) == "interval" &&
            get(d, "records", false) === true
    end
    coupling = get(raw, "coupling", nothing)
    coupling isa AbstractVector || (coupling = Any[])
    targets = (
        String(e["to"]) for e in coupling
            if e isa AbstractDict && get(e, "type", nothing) == "variable_map" &&
            get(e, "from", nothing) == key && get(e, "transform", nothing) == "param_to_var" &&
            get(e, "to", nothing) isa AbstractString
    )
    own = decl isa AbstractDict ? get(decl, "shape", nothing) : nothing
    shapes, mapped = _record_shapes(
        own isa AbstractVector ? own : nothing, targets, t -> _raw_declared_shape(raw, t)
    )
    if !mapped
        any(e -> e isa AbstractDict && get(e, "type", nothing) == "coupling_import", coupling) &&
            return nothing
        shapes = Vector{String}[String[]]
    end
    isempty(shapes) && return nothing
    misplaced, records = _record_axis_verdict(shapes, is_record_axis)
    misplaced && throw(
        RefreshError(
            "parameter '$key': record_axis_misplaced: a record axis may only be the " *
                "first entry of a data-fed parameter's record shape, and every record " *
                "shape must agree on whether it begins with one; its record shapes " *
                "are $(shapes) (esm-spec §8.5.1)",
            EarthSciAST.ERROR_CODES.RECORD_AXIS_MISPLACED
        )
    )
    return records
end

# ---- `providers_from_document`, by stage ------------------------------------
#
# It works on the RAW document on purpose: `esm_problem` builds providers before
# the document is flattened, because a provider that discovers its own extent
# closes a metaparameter flatten needs (`_discover_loader_extents`,
# src/simulate.jl).

# The data-fed parameters of the raw document grouped by the source they name,
# so one source's Cache and RecordTable are built once and shared. A data-fed
# parameter may be declared on a model or on a reaction system
# (src/reactions.jl).
function _consumers_by_source(raw)
    consumers = Dict{String, Vector{NamedTuple}}()
    collect_consumer = (key, local_name, vd) -> begin
        rule = _data_update_rule(vd)
        rule === nothing && return
        sname = get(rule, "source", nothing)
        sname isa AbstractString || return
        from = get(rule, "from", nothing)
        from isa AbstractDict || return
        push!(
            get!(() -> NamedTuple[], consumers, String(sname)),
            (key = key, local_name = local_name, from = from, decl = vd)
        )
    end
    _walk_model_variables(get(raw, "models", nothing), "", collect_consumer)
    _walk_model_variables(
        get(raw, "reaction_systems", nothing), "", collect_consumer;
        vars_key = "parameters"
    )
    for binds in values(consumers)
        sort!(binds; by = b -> b.key)
    end
    return consumers
end

# One source's declared ingest (esm-spec §8.9), read once.
struct _SourceIngest
    name::String
    decl::AbstractDict
    cache::EarthSciIO.Cache
    url_override::Union{Nothing, String}
    substitutions::Dict{String, String}
    select::Union{Nothing, Vector{_AxisSelect}}
    extent_mp::Union{Nothing, String}
    require_finite::Vector{String}
    time_varying::Bool
    time_dim::String
end

# EarthSciIO reads a blob and its manifest separately. Keep the store selected
# by the lookup on the calling task, and pin it during a fill or revalidation
# so the lock, staging file, blob and manifest all use the same root.
struct _DeclaredCacheStore <: EarthSciIO.Store
    shared::EarthSciIO.LocalStore
    loader::EarthSciIO.LocalStore
end

const _DECLARED_CACHE_LOOKUP = gensym(:declared_cache_lookup)
const _DECLARED_CACHE_LOCK = gensym(:declared_cache_lock)

function _find_cached_blob(s::_DeclaredCacheStore, key)
    path = EarthSciIO.get_blob(s.shared, key)
    path === nothing || return path, s.shared
    path = EarthSciIO.get_blob(s.loader, key)
    return path, path === nothing ? s.shared : s.loader
end

function _selected_cache_store(slot, s::_DeclaredCacheStore, key)
    found = get(task_local_storage(), slot, nothing)
    found === nothing && return nothing
    return found.owner === s && found.key == key ? found.store : nothing
end

function _entry_store(s::_DeclaredCacheStore, key)
    store = _selected_cache_store(_DECLARED_CACHE_LOCK, s, key)
    store === nothing || return store
    store = _selected_cache_store(_DECLARED_CACHE_LOOKUP, s, key)
    return store === nothing ? last(_find_cached_blob(s, key)) : store
end

function EarthSciIO.get_blob(s::_DeclaredCacheStore, key::AbstractString)
    locked = _selected_cache_store(_DECLARED_CACHE_LOCK, s, key)
    locked === nothing || return EarthSciIO.get_blob(locked, key)
    path, store = _find_cached_blob(s, key)
    task_local_storage(_DECLARED_CACHE_LOOKUP, (; owner = s, key, store))
    return path
end

EarthSciIO.store_name(::_DeclaredCacheStore) = "local"
EarthSciIO.blob_exists(s::_DeclaredCacheStore, key::AbstractString) =
    EarthSciIO.get_blob(s, key) !== nothing
EarthSciIO.get_meta(s::_DeclaredCacheStore, key::AbstractString) =
    EarthSciIO.get_meta(_entry_store(s, key), key)
EarthSciIO.put_meta!(s::_DeclaredCacheStore, key::AbstractString, manifest) =
    EarthSciIO.put_meta!(_entry_store(s, key), key, manifest)
function EarthSciIO.put_blob!(
        s::_DeclaredCacheStore, key::AbstractString, staged::AbstractString;
        ext::AbstractString = ""
    )
    return EarthSciIO.put_blob!(_entry_store(s, key), key, staged; ext)
end

function EarthSciIO.staging_path(s::_DeclaredCacheStore)
    locked = get(task_local_storage(), _DECLARED_CACHE_LOCK, nothing)
    store = locked !== nothing && locked.owner === s ? locked.store : s.shared
    return EarthSciIO.staging_path(store)
end

function EarthSciIO.lock_key(f::Function, s::_DeclaredCacheStore, key::AbstractString)
    store = _entry_store(s, key)
    return EarthSciIO.lock_key(store, key) do
        task_local_storage(f, _DECLARED_CACHE_LOCK, (; owner = s, key, store))
    end
end

function _declared_cache(root, loader_name)
    loader_root = joinpath(root, loader_name)
    version = EarthSciIO.CACHE_VERSION
    isdir(joinpath(root, version, "blobs")) || return EarthSciIO.Cache(; root = loader_root)
    shared = EarthSciIO.LocalStore(root)
    isdir(joinpath(loader_root, version, "blobs")) || return EarthSciIO.Cache(shared)
    return EarthSciIO.Cache(_DeclaredCacheStore(shared, EarthSciIO.LocalStore(loader_root)))
end

# A source being built must have a reader, declared or inferred from its
# location (`EarthSciAST.reader_format`). It is refused, never skipped (esm-spec
# §8.1.1): a skipped source leaves its consumers on their `default`. Returns the
# entry EarthSciIO reads, which names an inferred reader in `esio_format`.
function _with_reader(lname::String, ld::AbstractDict)
    md = get(ld, "metadata", nothing)
    src = get(ld, "source", nothing)
    url = src isa AbstractDict ? get(src, "url_template", nothing) : nothing
    fmt = EarthSciAST.reader_format(md, url)
    fmt === nothing && throw(
        RefreshError(
            "data_source_reader_unresolved: data_sources.$lname declares no " *
                "metadata.esio_format and its url_template has no extension that " *
                "names a reader (.nc, .tif, .tiff, .csv), so no reader can be built " *
                "for it. Declare its format, or name the sources to build in " *
                "`loaders` to leave this one unread (esm-spec §8.1.1)",
            EarthSciAST.ERROR_CODES.DATA_SOURCE_READER_UNRESOLVED
        )
    )
    md isa AbstractDict && get(md, "esio_format", nothing) == fmt && return ld
    inferred = merge(md isa AbstractDict ? md : Dict{String, Any}(), Dict{String, Any}("esio_format" => fmt))
    return merge(ld, Dict{String, Any}("metadata" => inferred))
end

function _declared_extent(ld::AbstractDict)
    ext = get(ld, "extent", nothing)
    mp = ext isa AbstractDict ? get(ext, "metaparameter", nothing) : nothing
    return mp isa AbstractString ? String(mp) : nothing
end

# The ingest of source `lname`, whose reader `_with_reader` has settled.
function _source_ingest(
        raw, lname::String, ld::AbstractDict;
        cache_root, url_overrides, substitutions
    )
    # An override is honoured whatever its value, so an empty one is refused
    # here rather than silently falling back to the document's URL. A source
    # with neither is EarthSciIO's to refuse (`esm_source_url`).
    url_override = nothing
    if haskey(url_overrides, lname)
        url_override = url_overrides[lname]
        (url_override isa AbstractString && !isempty(url_override)) || throw(
            RefreshError(
                "providers_from_document: url_overrides[$(repr(lname))] is " *
                    (url_override isa AbstractString ? "empty" : "not a string: $(repr(url_override))"),
                EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
            )
        )
        url_override = String(url_override)
    end
    rf = get(ld, "record_filter", nothing)
    require_finite = String[]
    if rf isa AbstractDict && get(rf, "require_finite", nothing) isa AbstractVector
        require_finite = String[String(v) for v in rf["require_finite"]]
    end
    time_varying = _has_temporal_start(ld)
    tv = time_varying ? get(ld["temporal"], "time_variable", nothing) : nothing
    return _SourceIngest(
        lname, ld, _declared_cache(cache_root, lname),
        url_override,
        Dict{String, String}(
            String(k) => string(v) for (k, v) in get(substitutions, lname, Dict{String, String}())
        ),
        _parse_declared_select(raw, "data_sources.$lname", ld),
        _declared_extent(ld), require_finite, time_varying,
        (tv isa AbstractString && !isempty(tv)) ? String(tv) : "time"
    )
end

# An EarthSciIO provider of the source for `vars`. The source's location and
# cadence are read by EarthSciIO itself (EarthSciIO spec/esm-sources.md §3):
# `url_template` and `mirrors` are esm templates expanded at each file anchor
# (`substitutions` binds the custom placeholders a mount left), and `temporal`
# is a calendar cadence, so a time-varying source refreshes on its anchors
# (Unix seconds, UTC) over the run window. `reader_options` reach the reader
# here, which refuses an unrecognised key at construction (EarthSciIO
# spec/registries.md §2.1).
_esio_provider(src::_SourceIngest, vars, run_window; records = nothing) =
    EarthSciIO.provider_from_esm(
    src.name, src.decl, src.cache;
    variables = vars, substitutions = src.substitutions,
    url_override = src.url_override,
    records_per_sample = records, window = run_window
)

# How many records each consuming parameter receives (esm-spec §8.5.1), settled
# for every parameter of the source before EarthSciIO is asked for any
# provider, so a refusal names the parameter rather than surfacing as a reader
# error for another one.
function _records_per_sample_of(raw, src::_SourceIngest, binds, is_table::Bool, asked_rps)
    lname = src.name
    rps_of = Dict{String, Int}()
    for b in binds
        key = b.key
        # A table column is a 1-D record; a bracket of two of them is not
        # defined, so a two-record sample of one is refused up front.
        is_table && get(asked_rps, key, 1) == 2 && throw(
            RefreshError(
                "providers_from_document: records_per_sample[$(repr(key))] = 2, " *
                    "but data_sources.$lname is a record table (it declares a " *
                    "record_filter or codes), whose columns are 1-D records; a " *
                    "two-record bracket of them is not defined",
                EarthSciAST.ERROR_CODES.RECORDS_PER_SAMPLE_INVALID
            )
        )
        # From the record shape. The deprecated written value is read strictly
        # and must agree. Where the document as given cannot show the record
        # shape (a target behind a coupling_import, which only `flatten`
        # expands, or behind an unmounted ref), a written value stands in, since
        # `flatten` checks it against the shape; with none written the count is
        # unknown and the parameter is refused rather than guessed.
        written = _written_records_per_sample(b.from, src.decl) do v, origin
            _strict_records_per_sample(
                key, origin === :from ? "update.from" : "data_sources.$lname.temporal", v
            )
        end
        shaped = _raw_records_received(raw, key, b.decl)
        shaped === nothing && written === nothing && throw(
            RefreshError(
                "parameter '$key': its record shape (esm-spec §8.5.1) comes from a " *
                    "param_to_var target this document does not show yet (it arrives " *
                    "through a coupling_import, or sits in a model behind an unmounted " *
                    "ref), so providers_from_document cannot tell whether it receives " *
                    "one record or two. Pass a document whose coupling_import entries " *
                    "are expanded and refs mounted, or declare the parameter's shape.",
                EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
            )
        )
        rps = shaped === nothing ? written : shaped
        written === nothing || written == rps || throw(
            RefreshError(
                "parameter '$key': records_per_sample_invalid: records_per_sample " *
                    "$written is written for it, but its record shape gives it " *
                    "$rps (two only when the first axis is an interval index set " *
                    "with \"records\": true, esm-spec §8.5.1)",
                EarthSciAST.ERROR_CODES.RECORDS_PER_SAMPLE_INVALID
            )
        )
        # A run-time entry may only restate it: any other value changes the
        # rank of the delivered array away from the shape validation approved.
        if haskey(asked_rps, key)
            asked = _strict_records_per_sample(
                key, "the run-time records_per_sample option", asked_rps[key]
            )
            asked == rps || throw(
                RefreshError(
                    "parameter '$key': the run-time records_per_sample option asks for " *
                        "$asked but the document gives $rps; the parameter's record " *
                        "shape says how many records it receives (two when its first " *
                        "axis is an interval index set with \"records\": true, " *
                        "esm-spec §8.5.1), so change the shape in the document instead",
                    EarthSciAST.ERROR_CODES.RECORDS_PER_SAMPLE_INVALID
                )
            )
        end
        if rps == 2
            is_table && throw(
                RefreshError(
                    "parameter '$key' asks for two records per sample from " *
                        "data_sources.$lname, which is served as one filtered or " *
                        "coded record table; two records per sample is not " *
                        "supported on a filtered or coded source",
                    EarthSciAST.ERROR_CODES.RECORDS_PER_SAMPLE_INVALID
                )
            )
            src.time_varying || throw(
                RefreshError(
                    "parameter '$key' asks for two records per sample from " *
                        "data_sources.$lname, which declares no temporal start and " *
                        "so is time-invariant",
                    EarthSciAST.ERROR_CODES.RECORD_AXIS_TIME_INVARIANT_SOURCE
                )
            )
        end
        rps_of[key] = rps
    end
    return rps_of
end

# One `DeclaredProvider` per consuming parameter of the source, into `out`.
function _source_providers!(
        out::Dict{String, Any}, raw, src::_SourceIngest, binds, asked_rps,
        origin::Float64, run_window, skip_consumer; extent_only = false
    )
    columns = ColumnSpec[
        ColumnSpec(
            b.key, String(get(b.from, "file_variable", b.local_name)),
            _parse_codes("$(b.key).update.from", b.from),
            parse_unit_conversion(
                get(b.from, "unit_conversion", nothing); variable_name = b.key
            )
        ) for b in binds
    ]
    # A record filter or a code map makes the source a TABLE: one decode, one
    # keep mask, columns that stay aligned.
    is_table = !isempty(src.require_finite) || any(c.codes !== nothing for c in columns)
    active_binds = skip_consumer === nothing ? binds : filter(b -> !skip_consumer(b.key), binds)
    rps_of = _records_per_sample_of(raw, src, active_binds, is_table, asked_rps)

    table = nothing
    if is_table
        table_columns = columns
        if skip_consumer !== nothing
            table_columns = filter(
                c -> haskey(rps_of, c.name) || (c.codes !== nothing && c.codes.unmapped === :drop),
                columns
            )
            # Keep a pinned decoder when the finite filter would otherwise
            # see raw text. A decoder already in the table takes precedence.
            for name in src.require_finite
                any(c -> c.file_variable == name, table_columns) && continue
                decoder = findfirst(c -> c.file_variable == name && c.codes !== nothing, columns)
                decoder === nothing || push!(table_columns, columns[decoder])
            end
        end
        file_vars = sort!(unique(vcat(String[c.file_variable for c in table_columns], src.require_finite)))
        table = RecordTable(
            src.name, _esio_provider(src, file_vars, run_window), table_columns, src.require_finite;
            extent_only
        )
    end

    for (b, spec) in zip(binds, columns)
        key = b.key
        rps = get(rps_of, key, 0)
        rps == 0 && continue
        sel = _parse_declared_select(raw, "$(key).update.from", b.from)
        sel === nothing && (sel = src.select)
        inner = _esio_provider(src, [spec.file_variable], run_window; records = rps)
        # A declared select names the source's native per-record axes (§8.9.2),
        # never the bracket: a two-record sample carries an extra LEADING record
        # axis, which it takes whole.
        sel !== nothing && rps == 2 && (sel = _AxisSelect[_AllAxis(); sel])
        # A declared select goes to the reader when it can fetch pre-sliced, no
        # rows are filtered in front of it, and the source is constant: on a
        # time-varying source the select covers the dims OTHER than time, while
        # the reader's is positional over all of them, so it is applied
        # engine-side. Where it is applied is an optimization, never a semantic.
        push_down = sel !== nothing && table === nothing && !src.time_varying &&
            EarthSciIO.is_const(inner) && EarthSciIO.supports_selection(inner) &&
            !_has_gated_axis(sel)
        # `varname` is the LOCAL name — it is what the gate's `applies_to`
        # names, i.e. the model array. `column` is the flattened name, which is
        # how the shared decode indexes this parameter's column.
        out[key] = DeclaredProvider(
            key, b.local_name, inner, table, spec.name,
            sel, push_down, src.extent_mp,
            extent_only ? nothing : spec.unit_conversion, origin, src.time_varying, src.time_dim, rps
        )
    end
    return out
end

function providers_from_document(
        doc;
        cache_root::AbstractString,
        loaders = nothing,
        url_overrides::AbstractDict = Dict{String, String}(),
        substitutions::AbstractDict = Dict{String, Any}(),
        window = nothing,
        records_per_sample::AbstractDict = Dict{String, Int}(),
        _skip_consumer = nothing,
        _pin_supplies_extent = nothing,
        _extent_providers = nothing
    )
    raw = _doc_raw(doc)
    dss = get(raw, "data_sources", nothing)
    dss isa AbstractDict || throw(
        RefreshError(
            "providers_from_document: the document declares no data_sources",
            EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
        )
    )
    want = loaders === nothing ? nothing : Set(String(l) for l in loaders)
    origin, run_window = _model_clock(raw, window)
    consumers = _consumers_by_source(raw)

    out = Dict{String, Any}()
    # A nothing entry marks an extent supplied by a pin, so a later source
    # sharing that metaparameter cannot queue an extent read for it.
    pending_extents = _extent_providers === nothing ? nothing :
        Dict{String, Union{Nothing, Tuple{String, AbstractDict}}}()
    for lname in sort!(String[String(k) for k in keys(dss)])
        want !== nothing && !(lname in want) && continue
        ld = dss[lname]
        ld isa AbstractDict || continue
        binds = get(consumers, lname, NamedTuple[])
        # A sweep builds the sources a parameter reads; a named source is
        # built (and checked) whether or not one does.
        want === nothing && isempty(binds) && continue
        ld = _with_reader(lname, ld)
        isempty(binds) && continue
        if _skip_consumer !== nothing && all(b -> _skip_consumer(b.key), binds)
            pending_extents === nothing && continue
            mp = _declared_extent(ld)
            mp === nothing && continue
            if _pin_supplies_extent !== nothing && any(
                    b -> _pin_supplies_extent(b.key, get(b.decl, "shape", nothing), mp), binds
                )
                pending_extents[mp] = nothing
            else
                get!(pending_extents, mp, (lname, ld))
            end
            continue
        end
        src = _source_ingest(raw, lname, ld; cache_root, url_overrides, substitutions)
        _source_providers!(out, raw, src, binds, records_per_sample, origin, run_window, _skip_consumer)
    end
    if pending_extents !== nothing && !isempty(pending_extents)
        # Active providers already discover their extents. Only read an
        # all-pinned source when its extent still needs a sample.
        for p in values(out)
            delete!(pending_extents, p.extent_mp)
        end
        for pending in values(pending_extents)
            pending === nothing && continue
            lname, ld = pending
            binds = consumers[lname]
            src = _source_ingest(raw, lname, ld; cache_root, url_overrides, substitutions)
            _source_providers!(
                _extent_providers, raw, src, binds, records_per_sample, origin, run_window, nothing;
                extent_only = true
            )
        end
    end
    return out
end

# --------------------------------------------------------------------------- #
# ZarrSink — the concrete streaming output sink (RFC §5, §16). Binds the
# EarthSciAST Sink protocol to EarthSciIO's Zarr v3 `ZarrWriter`: it derives a
# gridded `OutputSchema` from the flat state, scatters each `StateSnapshot` slab
# into gridded arrays (column-major, via `scatter_grid!`), and streams them as
# atomically-committed time-shards. The write-side mirror of the read-side
# `Provider` adapter above.
#
# It writes the state only, gathered on the host, into one store, with the
# index-set dim names, CF dimension coordinates (values + standard_name/units/
# axis) from the document's `coordinates` registry and per-variable CF attrs
# (units, …) — all carried in via the `OutputMeta` an `EsmProblem` derives.
# Observed fields and auxiliary/source coordinates are not written.
# --------------------------------------------------------------------------- #

mutable struct ZarrSink
    base_url::String                 # file:// URL or path of the output store
    gridding::Vector{VarGridding}    # per-base-variable flat→gridded layout (RFC §7)
    coords::Vector{DimCoord}         # CF dimension coordinates (§8.3; may be empty)
    var_attrs::Dict{String, Dict{String, Any}}  # base var => CF variable attrs (units, …)
    output_times::Vector{Float64}    # solver-second write anchors
    profile::Symbol                  # :diagnostic | :checkpoint (codec params)
    records_per_shard::Int           # time records packed per flushed shard object
    time_dim::String                 # growable time axis name
    writer::Any                      # EarthSciIO.ZarrWriter (set at open)
    handle::Any                      # write handle (set at open)
    manifest::Any                    # EarthSciIO.OutputManifest (set at close)
end

"""
    build_zarr_sink(prob::EsmProblem, base_url; output_times, kwargs...) -> ZarrSink
    build_zarr_sink(var_map::AbstractDict, base_url; output_times, meta=nothing, kwargs...) -> ZarrSink

Construct a [`ZarrSink`](@ref) streaming the flat state to the Zarr v3 store at
`base_url`. The gridded layout is derived from the model's `var_map`
([`derive_output_gridding`](@ref), RFC §7). Given an `EsmProblem` (or an
[`OutputMeta`](@ref) via the `meta` keyword), axes are named by their REAL
index-set names and the document's `coordinates` registry is emitted as CF
dimension coordinates (RFC §8); with a bare `var_map` and no `meta`, axes keep
positional names and no coordinates are written. Keyword `output_times` are the
solver-second anchors; `profile` (`:diagnostic`/`:checkpoint`) selects codec
params; `records_per_shard` sets how many time records pack into one shard object;
`time_dim` overrides the growable axis name, which otherwise comes from the
document's `domain.independent_variable` via `meta` (RFC §7), falling back to
`"time"`.

Every variable's on-disk dims are the record axis FIRST, then its spatial axes
(`output_var_dims`), so a scalar variable's dims are exactly `[time_dim]`.
"""
function build_zarr_sink(
        var_map::AbstractDict, base_url::AbstractString;
        output_times, profile::Symbol = :diagnostic,
        records_per_shard::Integer = 8,
        time_dim::Union{Nothing, AbstractString} = nothing,
        meta::Union{Nothing, OutputMeta} = nothing,
        variables::Union{Nothing, AbstractVector} = nothing
    )
    # The record-axis name is the document's `domain.independent_variable`
    # (RFC §7), carried on the OutputMeta; an explicit kwarg still wins.
    tdim = time_dim !== nothing ? String(time_dim) :
        meta !== nothing ? meta.time_dim : DEFAULT_TIME_DIM
    g = meta === nothing ? derive_output_gridding(var_map) :
        derive_output_gridding(var_map, meta)
    # Optional per-grid restriction (RFC §9): keep only the named base variables, so
    # one sink writes exactly one grid's variables to its own store.
    if variables !== nothing
        want = Set(String(v) for v in variables)
        available = String[x.base for x in g]
        g = VarGridding[x for x in g if x.base in want]
        isempty(g) && throw(
            OutputError(
                "build_zarr_sink: `variables` $(collect(want)) selected no variables from " *
                    "$(available)"
            )
        )
    end
    coords = meta === nothing ? DimCoord[] : plan_dimension_coordinates(g, meta)
    vattrs = meta === nothing ? Dict{String, Dict{String, Any}}() : meta.var_attrs
    return ZarrSink(
        String(base_url), g, coords, vattrs, collect(Float64, output_times),
        profile, Int(records_per_shard), tdim, nothing, nothing, nothing
    )
end

build_zarr_sink(prep, base_url::AbstractString; kwargs...) =
    build_zarr_sink(prep.var_map, base_url; meta = prep.output_meta, kwargs...)

sink_output_times(s::ZarrSink) = s.output_times
sink_observed_names(::ZarrSink) = String[]      # state only

function sink_open!(s::ZarrSink)
    # The growable time axis FIRST (length 0 placeholder — it grows one shard per
    # flush), then the distinct spatial dims in first-seen order. Record-axis-first
    # is the one ordering decision, and it is made once in `output_var_dims`.
    dims = Pair{String, Int}[s.time_dim => 0]
    seen = Set{String}()
    for g in s.gridding, d in eachindex(g.dimnames)
        nm = g.dimnames[d]
        if !(nm in seen)
            push!(dims, nm => g.shape[d]); push!(seen, nm)
        end
    end

    # Per-variable CF attrs (units, standard_name, description) from the doc.
    vars = Pair{String, EarthSciIO.OutputVar}[]
    for g in s.gridding
        odims = output_var_dims(g, s.time_dim)                    # time FIRST
        attrs = Dict{String, Any}(get(s.var_attrs, g.base, Dict{String, Any}()))
        push!(vars, g.base => EarthSciIO.OutputVar(odims, Float64; attrs = attrs))
    end

    # CF dimension coordinates (§8.3): name == dim, 1-D values + standard_name/units/axis.
    coords = Pair{String, Tuple{Vector, Dict{String, Any}}}[]
    for c in s.coords
        push!(coords, c.name => (c.values, c.attrs))
    end

    # Default chunk/shard: whole spatial extent per chunk (one map per read); time
    # inner-chunk = 1 record, shard packs `records_per_shard` records per object.
    chunk = Dict{String, Int}(); shard = Dict{String, Int}()
    for (nm, len) in dims
        if nm == s.time_dim
            chunk[nm] = 1
            shard[nm] = max(1, s.records_per_shard)
        else
            chunk[nm] = len
            shard[nm] = len
        end
    end

    schema = EarthSciIO.OutputSchema(;
        dims = dims, time_dim = s.time_dim, vars = vars,
        coords = coords,
        chunk_shape = chunk, shard_shape = shard,
        profile = s.profile
    )
    # The registry is the discovery seam (WRITER_REGISTRY["zarr"] is :active); the
    # binding knows it wants zarr, so it constructs the writer directly.
    s.writer = EarthSciIO.ZarrWriter()
    s.handle = EarthSciIO.write_open!(s.writer, nothing, s.base_url, schema)
    return s
end

function sink_write!(s::ZarrSink, snap::StateSnapshot; selection = nothing)
    selection === nothing || throw(
        OutputError(
            "ZarrSink: `selection`/partial writes are inert in v1 (host-gather delivers " *
                "the whole state as a single offset-0 slab)"
        )
    )
    s.handle === nothing && throw(
        OutputError(
            "ZarrSink.sink_write! before sink_open!; open the sink first"
        )
    )
    isempty(snap.state) && throw(OutputError("ZarrSink: empty StateSnapshot.state"))
    u = snap.state[1][1]::AbstractArray            # v1: the whole flat state, offset 0
    arrays = Dict{String, Any}()
    for g in s.gridding
        # A scalar's shape is `[]`, so this is a 0-d `Array{Float64,0}` — the
        # gridded array of a variable whose only on-disk axis is the record axis.
        grid = Array{Float64}(undef, Tuple(g.shape))
        scatter_grid!(grid, g, u)
        arrays[g.base] = grid
    end
    EarthSciIO.write_record!(s.writer, s.handle, snap.t, arrays)
    return nothing
end

# The checkpoint durable barrier (RFC §10, §16.7): force any buffered records out
# as a durable partial shard + refresh the output manifest, so a restart reading the
# manifest sees everything written so far as committed. A no-op before open or with
# an empty buffer (already durable, e.g. records_per_shard = 1).
function sink_flush!(s::ZarrSink)
    s.handle === nothing && return nothing
    EarthSciIO.write_flush!(s.writer, s.handle)
    return nothing
end

function sink_close!(s::ZarrSink)
    s.handle === nothing && return nothing
    s.manifest = EarthSciIO.write_close!(s.writer, s.handle)
    return s.manifest
end

# --------------------------------------------------------------------------- #
# zarr_restart_state — the manifest-driven restart read (RFC §10, §16.7). The
# inverse direction of the sink: read the last committed checkpoint slab back into
# a flat `u0`. Uses the SAME `derive_output_gridding(var_map, meta)` the sink wrote
# with, so the flat↔gridded scatter/gather are exact inverses.
# --------------------------------------------------------------------------- #

function zarr_restart_state(prep, base_url::AbstractString; cache_dir = nothing)
    meta = prep.output_meta
    gridding = derive_output_gridding(prep.var_map, meta)
    base = EarthSciIO._output_base(String(base_url))

    man = EarthSciIO.read_output_manifest(joinpath(base, "output_manifest.json"))
    man === nothing && throw(
        OutputError(
            "no output manifest under $base; nothing to restart from (was the store " *
                "opened by a ZarrSink and at least one shard committed?)"
        )
    )
    man.last_t === nothing && throw(
        OutputError(
            "output manifest at $base has no committed record (last_t is null); a shard " *
                "must commit — via a full shard, sink_flush!, or sink_close! — before restart"
        )
    )
    nrec = man.n_records
    nrec >= 1 || throw(OutputError("output manifest reports 0 committed records"))

    cd = cache_dir === nothing ? joinpath(base, "_restart_cache") : String(cache_dir)
    cache = EarthSciIO.Cache(EarthSciIO.LocalStore(cd); offline = false)
    varnames = String[g.base for g in gridding]
    nds = EarthSciIO.read_store(
        EarthSciIO.ZarrReader(), cache, base_url;
        variables = varnames
    )

    u0 = zeros(Float64, length(prep.var_map))
    tname = meta.time_dim
    for g in gridding
        v = nds.variables[g.base]
        tdim = findfirst(==(tname), v.dims)
        tdim === nothing && throw(
            OutputError(
                "restart: variable '$(g.base)' has no '$tname' axis (dims $(v.dims))"
            )
        )
        # last COMMITTED time index (1-based); the array may be longer only if a
        # crash left an uncommitted shape bump, so clamp to the manifest count.
        ti = min(nrec, size(v.data, tdim))
        # Slice with a length-1 RANGE and drop the axis, so a scalar variable
        # (dims == [time_dim], rank 1) yields a 0-d array rather than a bare
        # Float64 that `gather_flat!` could not accept.
        slab = dropdims(
            v.data[
                ntuple(
                    d -> d == tdim ? (ti:ti) : Colon(),
                    ndims(v.data)
                )...,
            ]; dims = tdim
        )
        # reorder the sliced spatial slab into the gridding's dim order if the reader
        # returned the axes in a different order (robust to dim reordering).
        spatial = String[d for d in v.dims if d != tname]
        if spatial != g.dimnames
            perm = Int[findfirst(==(dn), spatial) for dn in g.dimnames]
            any(isnothing, perm) && throw(
                OutputError(
                    "restart: variable '$(g.base)' on-disk dims $(spatial) do not match " *
                        "the model gridding dims $(g.dimnames)"
                )
            )
            slab = permutedims(slab, perm)
        end
        gather_flat!(u0, g, slab)
    end
    return (Float64(man.last_t), u0)
end

end # module
