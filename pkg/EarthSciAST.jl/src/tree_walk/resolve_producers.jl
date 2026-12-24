# tree_walk/resolve_producers.jl — `index(faq, …)` and `index(makearray, …)`
# in expression position: the producer read at a cell.

function _faq_axis(ranges, name)
    spec = get(ranges, name, nothing)
    spec isa AbstractVector && length(spec) in (2, 3) || return (1, 1)
    return spec[1], length(spec) == 3 ? spec[2] : 1
end

_faq_bound(x::Integer) = IntExpr(x)
_faq_bound(x::ASTExpr) = x

# Translate a one-based array position into the loop value that produced it.
# A FAQ range [lo, step, hi] emits its first element at position 1 regardless
# of lo or the sign of step. Keep the common one-based unit-step read intact.
function _faq_coordinate(ranges, name, position::ASTExpr; normalize_stride::Bool = false)
    lo, stride = _faq_axis(ranges, name)
    if normalize_stride && stride != 1 && _subscript_is_runtime(position, _EMPTY_BOUND_SYMS, _EMPTY_CONST_ARRAYS)
        position = _rounded_subscript(position; integer_compatible = true)
    end
    if lo isa Integer && stride isa Integer
        lo == 1 && stride == 1 && return position
        position isa IntExpr && return IntExpr(lo + (position.value - 1) * stride)
        stride == 1 && return _shift_index_position(position, lo - 1)
    end
    offset = _shift_index_position(position, -1)
    scaled = stride == 1 ? offset : OpExpr("*", ASTExpr[offset, _faq_bound(stride)])
    return OpExpr("+", ASTExpr[_faq_bound(lo), scaled])
end

# The inverse used to gather a nested whole-array operand at the current cell.
function _faq_position(ranges, name, coordinate::ASTExpr)
    lo, stride = _faq_axis(ranges, name)
    lo isa Integer && stride == 1 && return _shift_index_position(coordinate, 1 - lo)
    offset = lo isa Integer ? _shift_index_position(coordinate, -lo) :
        OpExpr("-", ASTExpr[coordinate, _faq_bound(lo)])
    quotient = stride == 1 ? offset : OpExpr("/", ASTExpr[offset, _faq_bound(stride)])
    return _shift_index_position(quotient, 1)
end

function _shift_index_position(position::ASTExpr, offset::Integer)
    iszero(offset) && return position
    position isa IntExpr && return IntExpr(position.value + offset)
    if position isa OpExpr && position.op == "+" && length(position.args) == 2 && position.args[2] isa IntExpr
        return _shift_index_position(position.args[1], offset + position.args[2].value)
    end
    return OpExpr("+", ASTExpr[position, IntExpr(offset)])
end

# Rank-preserving reads pass all output slots, while reduced-rank region
# readers pass only the slots that bind symbols.
function _faq_subscript_slots(faq::OpExpr, n::Int)
    outputs = something(faq.output_idx, ())
    return length(outputs) == n ? outputs : _output_idx_strings(faq)
end

function _faq_positions_at_coordinates(faq::OpExpr, coords::Vector{ASTExpr})
    ranges = _ranges_dict(faq)
    return ASTExpr[
        name isa AbstractString ? _faq_position(ranges, name, coord) : coord
            for (name, coord) in zip(_faq_subscript_slots(faq, length(coords)), coords)
    ]
end

function _faq_bound_subscripts(faq::OpExpr, subs::Vector{ASTExpr}, normalize = identity; positions::Bool = true)
    ranges = _ranges_dict(faq)
    return ASTExpr[
        positions ? _faq_coordinate(ranges, name, normalize(sub)) : sub
            for (name, sub) in zip(_faq_subscript_slots(faq, length(subs)), subs) if name isa AbstractString
    ]
end

# FAQ region fills are read at positions relative to their region.
# Only the non-singleton axes are present in a reduced-rank face or strip.
function _region_faq_positions(producer, indices, region, axes)
    positions = length(axes) == length(indices) ? indices : indices[axes]
    (_is_faq_op(producer.op) && region !== nothing) || return positions
    for (k, d) in enumerate(axes)
        lo = first(region[d])
        lo == 1 && continue
        positions === indices && (positions = copy(indices))
        positions[k] = _shift_index_position(indices[d], 1 - Int(lo))
    end
    return positions
end

# Resolve index(faq(...), k1, k2, ...) in expression position by
# substituting the output_idx values and unrolling contracted indices at
# build time. Mirrors the LHS-faq expansion (`_compile_faq_percell!`) but
# produces a scalar ASTExpr instead of writing to rhs_list.
function _resolve_index_of_faq(faq_expr::OpExpr, idx_args::Vector{ASTExpr}, rc::_ResolveCtx)
    const_arrays = rc.const_arrays
    output_idx_strs = _output_idx_strings(faq_expr)
    rank = length(something(faq_expr.output_idx, ()))
    (rank == length(idx_args) || length(output_idx_strs) == length(idx_args)) ||
        throw(
        TreeWalkError(
            "E_TREEWALK_ARRAYOP_INDEX_NDIM",
            "faq output_idx has $rank dims " *
                "but $(length(idx_args)) index args"
        )
    )
    body = faq_expr.expr_body
    body === nothing &&
        throw(
        TreeWalkError(
            "E_TREEWALK_ARRAYOP_NO_BODY",
            "faq requires an expr body"
        )
    )
    ranges_dict = _ranges_dict(faq_expr)
    oplus, zerobar = _aggregate_oplus_identity(faq_expr.semiring, faq_expr.reduce)
    normalize(pos) = _producer_runtime_subscript(pos, rc) ? _rounded_subscript(pos) : pos
    coordinates = _faq_bound_subscripts(faq_expr, idx_args, normalize)

    # Output-index substitution. Each output-index arg is EITHER a bound symbol —
    # kept SYMBOLIC, substituted as its own resolved-in-place expression so the
    # unrolled body reads `A[c, <sym>]` and lowers to a runtime `_ConstGatherRef`
    # — OR a build-time constant, folded to an `IntExpr`. With no bound
    # names every arg is constant.
    nd = length(output_idx_strs)
    symbolic = falses(nd)
    k_vals = Vector{Int}(undef, nd)
    idx_exprs = Dict{String, ASTExpr}()
    for (d, a) in enumerate(coordinates)
        if _subscript_is_runtime(a, const_arrays)
            symbolic[d] = true
            idx_exprs[output_idx_strs[d]] = a           # keep symbolic
        else
            k_vals[d] = _eval_const_int(a, _EMPTY_IDX_ENV, const_arrays)
            idx_exprs[output_idx_strs[d]] = IntExpr(Int64(k_vals[d]))
        end
    end
    any_symbolic = any(symbolic)
    sub_body = _sub_preserving(body, idx_exprs)

    # Contracted indices: all range keys NOT appearing in output_idx. A
    # contracted bound may be *expression-valued* — see `_expand_contract_range`;
    # the parent index of a ragged bound is one of THIS gather's output indices,
    # so a ragged bound is evaluable ONLY when that parent index is CONCRETE. In
    # symbolic mode a ragged bound over a symbolic output index has no concrete
    # value in `_out_idx_env`, so `_expand_int_range_dyn` throws `unbound loop var`
    # and the compile-once fast path falls back — exactly the intended coverage.
    contract_names = _contracted_index_names(ranges_dict, output_idx_strs)
    _out_idx_env = Dict{String, Int}(
        output_idx_strs[d] => k_vals[d]
            for d in 1:nd if !symbolic[d]
    )
    # A ragged bound over a symbolic output index becomes a run-time loop
    # (`_NK_RAGGED_LOOP`), which reads the bound at the cell the call is at.
    if any_symbolic && _is_symbolic(rc) &&
            any(n -> !_is_const_int_range(ranges_dict[n]), contract_names)
        return _resolve_ragged_faq_loop(
            faq_expr, sub_body, ranges_dict, idx_exprs, contract_names, oplus, zerobar, rc
        )
    end
    gates = faq_expr.join_gates
    contract_iters = _contract_iters_at(
        contract_names, [ranges_dict[n] for n in contract_names], _out_idx_env,
        const_arrays; canonical = _has_equality_join(gates)
    )

    filt0 = faq_expr.filter
    # Build-time join gates need CONCRETE output-index bindings (the join
    # binding is seeded from `_out_idx_env`). A symbolic output index has none,
    # so refuse the fast path here — the compile-once wrapper catches this and
    # falls back to the exact per-cell expansion (concrete mode is unaffected).
    # A filter is a run-time guard on each term either way: substituted with
    # the symbolic output index it is the `ifelse(pred, term, 0̄)` the concrete
    # expansion builds, over the same terms in the same order (`_window_iters`
    # judges the order on the unsubstituted filter), so the taken branch of
    # each term is the concrete term.
    any_symbolic && gates !== nothing &&
        throw(
        TreeWalkError(
            "E_TREEWALK_COMPILE_ONCE_UNSUPPORTED",
            "aggregate join_gates are not supported on the symbolic " *
                "compile-once path; falling back to per-cell resolution"
        )
    )
    if isempty(contract_names) && gates === nothing && filt0 === nothing
        return _resolve_indices(sub_body, rc)
    end

    # Join/filter expansion via the shared core; the filter carries the (fixed)
    # output-index substitution already, matching the hoisted `sub_body`. The
    # terms resolve under the same bound names, so the symbolic subscripts
    # survive into `_ConstGatherRef`s.
    filt = filt0 === nothing ? nothing : _sub_preserving(filt0, idx_exprs)
    contract_iters = _window_iters(contract_iters, filt0, contract_names, output_idx_strs)
    terms = ASTExpr[]
    _foreach_aggregate_term(
        sub_body, contract_names, contract_iters,
        gates, filt, zerobar, _out_idx_env
    ) do term
        push!(terms, _resolve_indices(term, rc))
    end
    if isempty(contract_names) && gates !== nothing
        return isempty(terms) ? NumExpr(zerobar) : only(terms)
    end
    return _combine_with_reducer(oplus, zerobar, terms)
end

# The symbolic form of a gather of a ragged contraction, `index(faq, i)` with
# `i` a loop counter of the whole-array contraction tier and the contracted range
# `[lo, hi]` an expression in `i` (a ragged set's `[1, index(offsets, i)]`):
# one `__ragged_loop` marker whose bounds are resolved like any other subscript,
# so the offsets read is a run-time const gather at the call's cell, and whose
# body is resolved once with the contracted index a loop counter. Each call then
# folds the cell's own row, `hi - lo + 1` terms, the CSR shape.
#
# The terms, their order and their fold are those of the per-cell expansion
# below (`_foreach_aggregate_term` then `_combine_with_reducer`), which is what
# the interpreter builds at a concrete cell. Taken only for one contracted
# index with no join and no filter; anything else declines with
# `E_TREEWALK_COMPILE_ONCE_UNSUPPORTED`, as the symbolic path always has.
function _resolve_ragged_faq_loop(
        faq_expr::OpExpr, sub_body::ASTExpr, ranges_dict,
        idx_exprs::Dict{String, ASTExpr}, contract_names::Vector{String},
        oplus::String, zerobar::Float64, rc::_ResolveCtx
    )
    decline(why) = throw(
        TreeWalkError(
            "E_TREEWALK_COMPILE_ONCE_UNSUPPORTED",
            "ragged contraction on the symbolic compile-once path: " * why
        )
    )
    length(contract_names) == 1 || decline("more than one contracted index")
    (faq_expr.join_gates === nothing && faq_expr.filter === nothing) ||
        decline("a join or a filter")
    _is_numeric_reducer(oplus) || decline("⊕ = $(oplus)")
    rspec = ranges_dict[contract_names[1]]
    rspec isa AbstractVector && length(rspec) in (2, 3) || decline("range arity")
    step = 1
    if length(rspec) == 3
        rspec[2] isa Integer || decline("a step that is not a constant integer")
        step = Int(rspec[2])
        step == 0 && decline("a zero step")
    end
    own = _derive(rc; memo = nothing)
    bound(x) = x isa Integer ? IntExpr(Int64(x)) :
        x isa ASTExpr ? _resolve_indices(_sub_preserving(x, idx_exprs), own) :
        decline("a bound that is not an integer or an expression")
    lo = bound(rspec[1])
    hi = bound(rspec[end])
    kname = _fresh_loopvar_name()
    kref = Ref(0)
    body = _sub_preserving(
        sub_body,
        Dict{String, ASTExpr}(contract_names[1] => VarExpr(kname))
    )
    resolved = _resolve_indices(body, _derive(own; bound = union(rc.bound, Set{String}((kname,)))))
    _register_loopvar!(kname, kref)
    return OpExpr(
        "__ragged_loop", ASTExpr[resolved, lo, hi];
        value = _Lowered(
            _NK_RAGGED_LOOP, Symbol(oplus), zerobar,
            _RaggedLoop(kref, step, _ragged_reach(rspec, rc.const_arrays))
        )
    )
end

# Whether a contracted range has a bound known only at the call: one that reads
# a loop counter or a live buffer.
_range_is_runtime(rspec, rc::_ResolveCtx) = !_is_const_int_range(rspec) &&
    any(b -> b isa ASTExpr && _subscript_is_runtime(b, rc.const_arrays), rspec)

# The mean row length of a ragged range `[1, index(offsets, …)]` over a const
# offsets array, for the threading verdict's work estimate; 1 when the bound is
# any other expression.
function _ragged_reach(rspec, const_arrays::AbstractDict)
    hi = rspec[end]
    (
        rspec[1] == 1 && hi isa OpExpr && (hi::OpExpr).op == "index" &&
            !isempty((hi::OpExpr).args) && (hi::OpExpr).args[1] isa VarExpr
    ) || return 1
    arr = get(const_arrays, ((hi::OpExpr).args[1]::VarExpr).name, nothing)
    (arr isa AbstractArray{<:Real} && !isempty(arr)) || return 1
    m = _dynamic(a -> sum(Float64, a) / length(a), arr)::Float64
    return isfinite(m) ? max(1, round(Int, m)) : 1
end

# Resolve index(makearray(regions=[...], values=[...]), k1, k2, ...) by
# selecting the value expression whose region covers (k1, k2, ...).
# Later regions overwrite earlier ones, matching the Python reference
# semantics (`_eval_makearray` in numpy_interpreter.py).
function _resolve_index_of_makearray(makearray_expr::OpExpr, idx_args::Vector{ASTExpr}, rc::_ResolveCtx)
    regions = makearray_expr.regions === nothing ?
        Vector{Vector{Vector{Any}}}() : makearray_expr.regions
    values = makearray_expr.values === nothing ? ASTExpr[] : makearray_expr.values
    length(regions) == length(values) ||
        throw(
        TreeWalkError(
            "E_TREEWALK_MAKEARRAY_MISMATCH",
            "makearray regions/values length mismatch " *
                "($(length(regions)) vs $(length(values)))"
        )
    )
    # A subscript that reads a symbol bound on the symbolic path, or a value
    # known only at run time (a state, a parameter, an observed): the region
    # is chosen at run time. A run-time subscript names the integer every
    # run-time gather reads it as (`_runtime_sub`: nearest, halves away from
    # zero), so the regions are tested on that integer and the region values
    # are bound to it.
    runtime = Bool[_producer_runtime_subscript(a, rc) for a in idx_args]
    if any(runtime) || (!isempty(rc.bound) && any(a -> _reads_bound_sym(a, rc.bound), idx_args))
        sel_args = ASTExpr[runtime[d] ? _rounded_subscript(idx_args[d]) : idx_args[d] for d in eachindex(idx_args)]
        return _resolve_index_of_makearray_symbolic(
            regions, _bind_makearray_loops(makearray_expr, values, sel_args), sel_args, rc;
            rounded = runtime, raw_args = idx_args
        )
    end
    k_vals = [_eval_const_int(a, _EMPTY_IDX_ENV, rc.const_arrays) for a in idx_args]
    ndim = length(k_vals)
    result_expr::ASTExpr = NumExpr(0.0)  # default: 0 if no region covers the point
    result_region = nothing
    for (region, val_expr) in zip(regions, values)
        length(region) == ndim ||
            throw(
            TreeWalkError(
                "E_TREEWALK_MAKEARRAY_NDIM",
                "makearray region has $(length(region)) dims but $(ndim) indices"
            )
        )
        in_region = all(
            k_vals[d] >= region[d][1] && k_vals[d] <= region[d][2]
                for d in 1:ndim
        )
        in_region && ((result_expr, result_region) = (val_expr, region))  # overwrite; last match wins
    end
    result_expr = _bind_makearray_loop(makearray_expr, result_expr, idx_args)
    # esm-spec §9.6.8: a region value MAY be a self-contained ARRAY-VALUED
    # aggregate (the spec's worked example authors the interior stencil and the
    # boundary faces this way, each with its own `output_idx`/`ranges`). The
    # aggregate is indexed relative to its region's origin. A value of lower rank
    # than the makearray covers the region's NON-SINGLETON axes — a face region
    # pins the other axes to a single line (e.g. the [[1,1],[1,NLAT]] west face
    # holds an aggregate over `j` alone).
    if _is_array_producer(result_expr)
        re = result_expr::OpExpr
        rank = _producer_rank(re)
        axes = _region_value_axes(
            rank, ndim,
            d -> result_region !== nothing && result_region[d][1] == result_region[d][2]
        )
        rank == length(axes) ||
            throw(
            TreeWalkError(
                "E_TREEWALK_MAKEARRAY_VALUE_RANK",
                _region_value_misfit(rank, ndim, axes)
            )
        )
        sel_exprs = _region_faq_positions(re, ASTExpr[IntExpr(v) for v in k_vals], result_region, axes)
        return re.op == "makearray" ?
            _resolve_index_of_makearray(re, sel_exprs, rc) :
            _resolve_index_of_faq(re, sel_exprs, rc)
    end
    return _resolve_indices(result_expr, rc)
end

# A `makearray`'s string `output_idx` entries are loop symbols it binds to the
# cell being assembled (esm-spec §4.3, "Shadowing"; the pointwise lift tags its
# operator makearray this way, esm-libraries-spec §4.7.5). Read at `idx_args`,
# each such symbol takes the subscript in its position: the substitution that
# does it, or `nothing` when there is none to make. A makearray read at its own
# symbols (the lift's `index(M, ℓ…)`) needs none, so its values stay the shared
# nodes identity-keyed memos expect.
function _makearray_loop_bindings(makearray_expr::OpExpr, idx_args::Vector{ASTExpr})
    oi = makearray_expr.output_idx
    (oi === nothing || isempty(oi)) && return nothing
    length(oi) == length(idx_args) ||
        throw(
        TreeWalkError(
            "E_TREEWALK_MAKEARRAY_NDIM",
            "makearray output_idx names $(length(oi)) loop symbols but it is " *
                "read with $(length(idx_args)) indices"
        )
    )
    loops = Dict{String, ASTExpr}()
    for (sym, k) in zip(oi, idx_args)
        sym isa AbstractString || continue
        k isa VarExpr && (k::VarExpr).name == sym && continue
        loops[String(sym)] = k
    end
    return isempty(loops) ? nothing : loops
end

# The region values of `makearray_expr` read at `idx_args`, and one of them.
function _bind_makearray_loops(makearray_expr::OpExpr, values, idx_args::Vector{ASTExpr})
    loops = _makearray_loop_bindings(makearray_expr, idx_args)
    loops === nothing && return values
    memo = _SubMemo()
    return ASTExpr[_sub_preserving(v, loops, memo) for v in values]
end
function _bind_makearray_loop(makearray_expr::OpExpr, value::ASTExpr, idx_args::Vector{ASTExpr})
    loops = _makearray_loop_bindings(makearray_expr, idx_args)
    return loops === nothing ? value : _sub_preserving(value, loops)
end

# `index(makearray, k…)` with a subscript that reads a symbol bound on the
# symbolic path (an output index of the compile-once form, a loop counter of
# the whole-array contraction tier): the region is chosen at run time. The
# selection is a chain of `ifelse`s, one per region in document order with the
# last region outermost, so the last region covering the point wins and a
# point no region covers reads 0, as the concrete selection above does. Each
# branch is the value the concrete selection picks for a point in that region,
# read at the same subscripts, so the taken branch computes what the per-cell
# expansion computes. A region that a constant subscript misses is dropped.
#
# A subscript that reads only bound symbols must be in exact integer
# arithmetic (`_is_exact_int_subscript`), and region bounds must be integers;
# anything else declines as the symbolic path always has. A subscript computed
# at run time from a state, a parameter or an observed (`rounded[d]`) names
# the integer `_runtime_sub` reads it as, whatever the arithmetic that
# computed it, so it needs no such proof: a region `[lo, hi]` holds it when
# the unrounded value `raw_args[d]` lies in `[lo - 1/2, hi + 1/2)` (a region
# starts at 1 or later, so a half at its lower edge rounds up, into it), and
# within the region `idx_args[d]` is that integer (`_rounded_subscript`). One
# outside the array, or not finite, lies in no region and reads 0, as the
# selection at a constant subscript reads it and as the other bindings read a
# cell outside a reference's `makearray`.
function _resolve_index_of_makearray_symbolic(
        regions, values, idx_args::Vector{ASTExpr}, rc::_ResolveCtx;
        rounded::AbstractVector{Bool} = falses(length(idx_args)),
        raw_args::Vector{ASTExpr} = idx_args
    )
    decline(why) = throw(
        TreeWalkError(
            "E_TREEWALK_COMPILE_ONCE_UNSUPPORTED",
            "makearray read at a symbolic subscript: " * why
        )
    )
    for (d, a) in enumerate(idx_args)
        rounded[d] || _is_exact_int_subscript(a) || decline(
            "a subscript that does not resolve to an integer expression"
        )
    end
    ndim = length(idx_args)
    k_const = Union{Nothing, Int}[
        (rounded[d] || _reads_bound_sym(idx_args[d], rc.bound)) ? nothing :
            _eval_const_int(idx_args[d], _EMPTY_IDX_ENV, rc.const_arrays) for d in 1:ndim
    ]
    acc::ASTExpr = NumExpr(0.0)
    for (region, val_expr) in zip(regions, values)
        length(region) == ndim ||
            throw(
            TreeWalkError(
                "E_TREEWALK_MAKEARRAY_NDIM",
                "makearray region has $(length(region)) dims but $(ndim) indices"
            )
        )
        # An empty region holds no cell, so its value is never read (esm-spec
        # §4.3.2); it would otherwise sit in an eagerly evaluated `ifelse`.
        _makearray_region_empty(region) && continue
        conds = ASTExpr[]
        covers = true
        for d in 1:ndim
            lo, hi = region[d][1], region[d][2]
            (lo isa Integer && hi isa Integer) || decline("a region bound that is not an integer")
            if k_const[d] === nothing
                if rounded[d]
                    push!(conds, OpExpr(">=", ASTExpr[raw_args[d], NumExpr(lo - 0.5)]))
                    push!(conds, OpExpr("<", ASTExpr[raw_args[d], NumExpr(hi + 0.5)]))
                else
                    push!(conds, OpExpr(">=", ASTExpr[idx_args[d], IntExpr(Int64(lo))]))
                    push!(conds, OpExpr("<=", ASTExpr[idx_args[d], IntExpr(Int64(hi))]))
                end
            elseif !(lo <= k_const[d] <= hi)
                covers = false
                break
            end
        end
        covers || continue
        branch = val_expr
        if _is_array_producer(val_expr)
            re = val_expr::OpExpr
            rank = _producer_rank(re)
            sel = _region_value_axes(rank, ndim, d -> region[d][1] == region[d][2])
            rank == length(sel) ||
                throw(
                TreeWalkError(
                    "E_TREEWALK_MAKEARRAY_VALUE_RANK",
                    _region_value_misfit(rank, ndim, sel)
                )
            )
            branch = OpExpr("index", ASTExpr[re; _region_faq_positions(re, idx_args, region, sel)])
        end
        acc = isempty(conds) ? branch :
            OpExpr(
                "ifelse", ASTExpr[
                    length(conds) == 1 ? conds[1] : OpExpr("and", conds), branch, acc,
                ]
            )
    end
    return _resolve_indices(acc, rc)
end

# Whether the subscript `e` reads one of `syms` as a free name.
_reads_bound_sym(e::ASTExpr, syms::Set{String})::Bool =
    _args_any(x -> x isa VarExpr && (x::VarExpr).name in syms, e)

# Whether the producer subscript `e` reads a value known only at run time: a
# name that is neither a symbol bound on the symbolic path nor a contraction
# loop counter (both integers the walk supplies), the rule a state read uses
# (`_subscript_is_runtime`, `_resolve_index_of_state`).
function _producer_runtime_subscript(e::ASTExpr, rc::_ResolveCtx)
    local_names = rc.bound
    if _refs_loopvar(e)
        local_names = copy(rc.bound)
        _args_any(e) do x
            x isa VarExpr && startswith((x::VarExpr).name, _LOOPVAR_PREFIX) &&
                push!(local_names, (x::VarExpr).name)
            false
        end
    end
    return _subscript_is_runtime(e, local_names, rc.const_arrays)
end

# The integer an in-range run-time subscript names (`_runtime_sub`), with
# positive half ties rounded up. Early lowering can use the equivalent
# floor((2e + 1) / 2) so a later loop or call can still supply e as a
# build-time integer to the integer evaluator.
function _rounded_subscript(e::ASTExpr; integer_compatible::Bool = false)
    arg = if integer_compatible
        doubled = OpExpr("*", ASTExpr[IntExpr(2), e])
        numerator = OpExpr("+", ASTExpr[doubled, IntExpr(1)])
        OpExpr("/", ASTExpr[numerator, IntExpr(2)])
    else
        OpExpr("+", ASTExpr[e, NumExpr(0.5)])
    end
    return OpExpr("floor", ASTExpr[arg])
end

# The `x` of a subscript `_rounded_subscript(x; integer_compatible = true)`
# wrote, `nothing` for any other expression.
function _rounded_operand(e::ASTExpr)
    _is_op(e, "floor", 1) || return nothing
    q = (e::OpExpr).args[1]
    (_is_op(q, "/", 2) && _is_int_lit(q.args[2], 2)) || return nothing
    n = q.args[1]
    (_is_op(n, "+", 2) && _is_int_lit(n.args[2], 1)) || return nothing
    d = n.args[1]
    (_is_op(d, "*", 2) && _is_int_lit(d.args[1], 2)) || return nothing
    return d.args[2]
end
_is_op(e, op, n) = e isa OpExpr && e.op == op && length(e.args) == n && e.expr_body === nothing && e.ranges === nothing
_is_int_lit(e, v) = e isa IntExpr && e.value == v

# The subscript `e` with each rounding `_rounded_subscript` wrote before the
# loops of the read were known (a strided element read, `_faq_coordinate`)
# dropped where its operand is an exact integer of the loops in scope (`rc`),
# so the read stays affine in them: a state gather keeps its affine descriptor
# rather than a table of slots. Only through `+`, `-`, `*`, `min` and `max`.
function _unround_bound_subscript(e::ASTExpr, rc::_ResolveCtx)
    e isa OpExpr || return e
    memo = _is_symbolic(rc) ? rc.memo : nothing
    memo === nothing && return _unround_bound_subscript_op(e, rc)
    unrounded = memo.unrounded
    unrounded === nothing && (unrounded = memo.unrounded = IdDict{OpExpr, ASTExpr}())
    return get!(unrounded, e) do
        _unround_bound_subscript_op(e, rc)
    end
end

function _unround_bound_subscript_op(e::OpExpr, rc::_ResolveCtx)
    x = _rounded_operand(e)
    if x !== nothing
        return _is_exact_int_subscript(x) && !_producer_runtime_subscript(x, rc) ? x : e
    end
    (e.op in ("+", "-", "*", "min", "max") && e.expr_body === nothing && e.ranges === nothing) || return e
    args = ASTExpr[_unround_bound_subscript(a, rc) for a in e.args]
    return all(i -> args[i] === e.args[i], eachindex(args)) ? e : reconstruct(e; args)
end

# A subscript whose value is the same in integer and in floating-point
# arithmetic: integers and names under `+`, `-`, `*`, `min` and `max`, an
# `ifelse` between two such subscripts, a sum of one over a reduction, the
# floor or ceiling of an integer divided by a nonzero integer literal, and a
# reference to a scalar template whose body is such a subscript of its
# parameters, bound to such subscripts (`model_level_index(j) = min(j, n)`).
function _is_exact_int_subscript(e::ASTExpr)::Bool
    return _exact_int_value(e, nothing)
end

# `_is_exact_int_subscript`, collecting into `names` (when given) every name
# read as a value (not only in a condition): the parameters of a template body
# whose bindings must be exact too. A node with several parents is visited once
# (`_seen_below`): the walk ends at the first inexact one, so one met before was
# exact, and its names are collected.
function _exact_int_value(e::ASTExpr, names, seen = nothing)::Bool
    e isa IntExpr && return true
    if e isa VarExpr
        names === nothing || push!(names, (e::VarExpr).name)
        return true
    end
    e isa OpExpr || return false
    o = e::OpExpr
    _tpl_is_call(o) && return _is_exact_int_call(o, names, seen)
    # A sum of such subscripts over a reduction. Not a minimum or maximum: over
    # an empty or fully filtered range it is the reduction's identity, an
    # infinity. (A run-time subscript needs no exactness, `rounded` above, so
    # the first level where a condition holds, `min` over `k` filtered, is read
    # there.)
    if _is_faq_op(o.op) && !_is_array_producer(o) && o.expr_body !== nothing && o.join_gates === nothing
        return o.reduce == "+" && o.semiring === nothing && _exact_int_value(o.expr_body, names, seen)
    end
    (o.expr_body === nothing && o.ranges === nothing) || return false
    # `ifelse` picks one of two such subscripts, whatever its condition.
    o.op == "ifelse" && length(o.args) == 3 &&
        return _exact_int_values((o.args[2], o.args[3]), names, seen)
    if o.op in ("floor", "ceil") && length(o.args) == 1
        quotient = only(o.args)
        if quotient isa OpExpr && quotient.op == "/" && length(quotient.args) == 2
            numerator, divisor = quotient.args
            return divisor isa IntExpr && !iszero(divisor.value) && _exact_int_value(numerator, names, seen)
        end
        return _exact_int_value(quotient, names, seen)
    end
    o.op in ("+", "-", "*", "min", "max") || return false
    return _exact_int_values(o.args, names, seen)
end
function _exact_int_values(operands, names, seen)::Bool
    seen = _seen_below(seen, operands)
    for a in operands
        _seen_before!(seen, a) || _exact_int_value(a, names, seen) || return false
    end
    return true
end
function _is_exact_int_call(o::OpExpr, names, seen)::Bool
    _tpl_is_elem(o) && return false
    ct = _call_table()
    ct === nothing && return false
    def = try
        _tpl_def(ct.tt, o.name)
    catch err
        err isa ExpressionTemplateError || rethrow()
        return false
    end
    def.closed === nothing && return false
    params = Set{String}()
    _exact_int_value(def.closed.body, params) || return false
    # A binding read as a value must be exact too; one read only in a
    # condition or a filter need not be.
    b = o.bindings === nothing ? Dict{String, ASTExpr}() : o.bindings
    seen = _seen_below(seen, values(b))
    for (k, v) in b
        s = startswith(k, _TPL_FREE) ? k : _TPL_ARG * k
        s in params || continue
        _seen_before!(seen, v) || _exact_int_value(v, names, seen) || return false
    end
    return true
end
