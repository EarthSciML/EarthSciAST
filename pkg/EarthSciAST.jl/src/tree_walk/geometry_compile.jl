# ========================================================================
# tree_walk/geometry_compile.jl — part of the tree-walk evaluator.
# Included by src/tree_walk.jl AFTER node.jl (the spec structs below carry
# `_Node` fields, so they need the IR type at include time). Section 2c:
# the COMPILED setup-time geometry path.
#
# `_geo_compile` lowers a setup-time geometry body ONCE per materialization
# sweep into the `_Node` IR the runtime walkers evaluate; the per-cell work is
# one `_eval_node` walk over a small `Vector{Float64}` loop-index frame, and the
# scalar vocabulary evaluates through `_eval_node_op`'s registry-generated arms.
#
# How the language maps onto the IR:
#   * loop indices          → `_NK_STATE` slots in the per-sweep frame `u`
#                             (nested aggregates allocate FRESH slots, so
#                             lexical shadowing is by construction);
#   * env scalars           → `_NK_LITERAL` (the env is fixed for the sweep);
#   * `true`/`false`        → `_NK_LITERAL` 1.0/0.0;
#   * scalar `index` reads  → `:geo_gather` nodes (payload = the SOURCE:
#                             an env array or a ring reference; children =
#                             the index expressions, rounded per cell);
#   * ring-valued operands  → `_GeoRingRef` payloads (partial index →
#                             `view`, no copy);
#   * nested scalar aggregates → `:geo_agg` nodes, evaluated by
#                             `_eval_geo_op` — the cold tail arm of
#                             `_eval_node_op`;
#   * scalar ops            → plain `_NK_OP` nodes, gated at COMPILE time by
#                             `_GEO_SCALAR_OPS`: an op outside the geometry
#                             vocabulary raises E_TREEWALK_GEOMETRY_SETUP.
#
# Evaluation order: `Iterators.product` nesting in range-key order, the join
# gate then the filter, and a sequential fold, so a materialized array is
# bit-identical to the per-tuple reference. `ifelse` evaluates only the arm it
# selects.
# ========================================================================

# The scalar-op vocabulary of the setup-time geometry language: `_GEO_EVAL_OPS`
# (op_registry.jl, flag `:geo_eval`) minus the structurally-compiled ops. An op
# outside it raises E_TREEWALK_GEOMETRY_SETUP at compile time.
const _GEO_STRUCTURAL_OPS = Set{String}(
    [
        "index", "true", "false", "faq",
    ]
)
const _GEO_SCALAR_OPS = setdiff(_GEO_EVAL_OPS, _GEO_STRUCTURAL_OPS)

# ---- Compiled payload specs -------------------------------------------------

# A build-time ring reference: a source array partially indexed by per-cell
# leading subscripts; the tail dims stay whole. Resolved per cell to a `view`
# (no data copy — the const source outlives every walk and is never mutated;
# read-only consumers only).
# `src` is an `AbstractArray` or another `_GeoRingRef`.
struct _GeoRingRef
    src::Any
    idx::Vector{_Node}
end

# One slot-addressed join-key equality — `_resolve_geo_join_gates`'
# name-addressed `_GeoJoinGate` with the loop-var names resolved to frame
# slots at compile time.
struct _GeoSlotGate
    arrA::Any
    slotA::Int
    arrB::Any
    slotB::Int
end

# A nested scalar aggregate (`:geo_agg`): its loop slots (in `ranges`-key
# order) and extents, the pre-resolved join gate, the compiled filter, the
# compiled body, and its fold: `op` (`:+`, `:*`, `:max`, `:min`, from the
# node's `reduce`/`semiring`) seeded with its identity `zero`, left to right
# over the admitted tuples. Seeding with the identity gives the bits of the
# right-hand side's unrolled `op(op(t1, t2), t3)` (`_combine_with_reducer`):
# `max(-Inf, t) = t`, `1.0 * t = t`. A tuple the gate or the filter rejects is
# skipped, which for `:*`/`:max`/`:min` is the same as folding the identity.
struct _GeoAggSpec
    slots::Vector{Int}
    exts::Vector{Int}
    gates::Union{Nothing, Vector{_GeoSlotGate}}
    overlaps::Union{Nothing, Vector{_GeoOverlapGate}}
    pairs::Union{Nothing, Vector{Tuple{Int, Int}}}
    filter::Union{Nothing, _Node}
    body::_Node
    op::Symbol
    zero::Float64
end

# ---- Compile context --------------------------------------------------------

# Per-sweep compile context: the invariant `_GeoCtx` (env / index sets /
# derived extents / declared shapes), the LEXICAL loop-var → frame-slot scope,
# the lexical loop-var → index-set map (join-column resolution), and the
# shared frame-size counter (nested aggregates allocate fresh slots from it,
# so the sweep sizes ONE frame for the whole tree).
struct _GeoCompileCtx
    ctx::_GeoCtx
    scope::Dict{String, Int}
    setof::Dict{String, String}
    nslots::Base.RefValue{Int}
    # Compiled node per (expression, lexical scope): an interned sub-tree
    # reached twice under one scope compiles to one node (`_geo_memoize!`).
    memo::IdDict{Any, _Node}
end
_GeoCompileCtx(ctx, scope, setof, nslots) =
    _GeoCompileCtx(ctx, scope, setof, nslots, IdDict{Any, _Node}())

_geo_newslot!(g::_GeoCompileCtx) = (g.nslots[] += 1)

# ---- The compiler -----------------------------------------------------------

# Lower a setup-time geometry expression to a `_Node` against the lexical
# `g.scope`/`g.setof`. Anything outside the geometry language raises
# E_TREEWALK_GEOMETRY_SETUP here, before the sweep.
function _geo_compile(expr, g::_GeoCompileCtx)::_Node
    expr isa OpExpr || return _geo_compile_uncached(expr, g)
    key = (expr, g.scope)
    got = get(g.memo, key, nothing)
    got === nothing || return got
    return g.memo[key] = _geo_compile_uncached(expr, g)
end

function _geo_compile_uncached(expr, g::_GeoCompileCtx)::_Node
    if expr isa NumExpr
        return _mknode(kind = _NK_LITERAL, literal = expr.value)
    elseif expr isa IntExpr
        return _mknode(kind = _NK_LITERAL, literal = Float64(expr.value))
    elseif expr isa VarExpr
        s = get(g.scope, expr.name, 0)
        s != 0 && return _mknode(kind = _NK_STATE, idx = s)   # loop index (Float64 in u)
        v = get(g.ctx.env, expr.name, nothing)
        # A scalar `env` entry folded to a literal is the setup-time geometry's
        # read of a model parameter (`atol`, `dx`, a projection constant) — the
        # value is baked into the materialized array, so the name is STRUCTURAL.
        # See `_record_param_read` (build_caller_data.jl); the sink is `nothing` outside a
        # build-time evaluation scope.
        if v isa Real
            _record_param_read(expr.name)
            return _mknode(kind = _NK_LITERAL, literal = Float64(v))
        end
        v === nothing && throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                "unbound name '$(expr.name)' in setup-time geometry"
            )
        )
        # Array-valued names are legal only in SOURCE position (an `index`
        # base, a polygon operand) — those are compiled by `_geo_source`.
        throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                "array-valued name '$(expr.name)' used in scalar position in setup-time geometry"
            )
        )
    elseif expr isa OpExpr
        op = expr.op
        if op == "index"
            src = _geo_source(expr.args[1], g)
            nidx = length(expr.args) - 1
            r = _geo_source_rank(src)
            nidx == r || throw(
                TreeWalkError(
                    "E_TREEWALK_GEOMETRY_SETUP",
                    "index of a non-array or partial index ($(nidx) of $(r) dims) " *
                        "in scalar position in setup-time geometry"
                )
            )
            children = _Node[_geo_compile(expr.args[k], g) for k in 2:length(expr.args)]
            # The source's name rides in `sym` for the out-of-range fault.
            return _mknode(
                kind = _NK_OP, op = :geo_gather, children = children, payload = src,
                sym = Symbol(_geo_source_name(expr.args[1]))
            )
        elseif op == "true"
            return _mknode(kind = _NK_LITERAL, literal = 1.0)
        elseif op == "false"
            return _mknode(kind = _NK_LITERAL, literal = 0.0)
        elseif op == "faq"
            return _geo_compile_agg(expr, g)
        elseif _tpl_is_call(expr)
            # A template call (call.jl): arguments compiled here, body apart.
            # An array argument is a geometry source (an env array): passed as
            # the same `_ArrArg` a resolved reference carries.
            expr = _geo_call_arrays(expr, g)
            tg = _call_target(expr)
            return _call_node(
                tg, _Node[_geo_compile(a, g) for a in _call_args(tg, expr)], _call_arrays(tg, expr)
            )
        elseif op in _GEO_SCALAR_OPS
            _check_op_arity(Symbol(op), length(expr.args))
            children = _Node[_geo_compile(a, g) for a in expr.args]
            return _mknode(kind = _NK_OP, op = Symbol(op), children = children)
        end
        throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                "unsupported op '$(op)' in setup-time geometry"
            )
        )
    end
    throw(
        TreeWalkError(
            "E_TREEWALK_GEOMETRY_SETUP",
            "unsupported expression $(typeof(expr)) in setup-time geometry"
        )
    )
end

# `call` with each array argument (frames.jl `_TplCallInfo.arrays`) bound to
# the `__arrarg` marker of its geometry source, read as a const array.
function _geo_call_arrays(call::OpExpr, g::_GeoCompileCtx)
    ct = _call_table()
    # A binding compiled into the instance with its leaves marked
    # (call.jl `_call_mark_inlined`): its arrays are geometry sources.
    ct === nothing || (call = _call_mark_inlined(identity, a -> _geo_arrarg(a, g), (ct::_CallTable).tt, call))
    arrs = ct === nothing ? nothing : _call_array_slots((ct::_CallTable).tt, call)
    (arrs === nothing || isempty(arrs)) && return call
    call = _call_with_implicit(call)
    nb = copy(call.bindings::AbstractDict)
    for (k, v) in nb
        ((startswith(k, _TPL_FREE) ? k : _TPL_ARG * k) in arrs) || continue
        nb[k] = _geo_arrarg(v, g)
    end
    return reconstruct(call; bindings = nb)
end

# The `__arrarg` marker of a geometry source passed as an array argument.
function _geo_arrarg(v::ASTExpr, g::_GeoCompileCtx)
    src = _geo_source(v, g)
    src isa AbstractArray ||
        _decline(:call_array_args, "a template call passing a ring slice in setup geometry")
    name = v isa VarExpr ? v.name : "geometry source"
    return OpExpr("__arrarg", ASTExpr[]; value = _ArrArg(:const, _const_gather_payload(src, name), name))
end

# A ring/array SOURCE: an env array by name or a partial `index` slice of a
# source. Rank is static
# at compile (`_geo_source_rank`), which is what lets scalar `index` compile
# to a full-rank gather and partial `index` stay a view-producing reference.
function _geo_source(expr, g::_GeoCompileCtx)
    if expr isa VarExpr
        v = get(g.ctx.env, expr.name, nothing)
        v isa AbstractArray && return v
        throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                v === nothing ? "unbound name '$(expr.name)' in setup-time geometry" :
                    "index of a non-array in setup-time geometry"
            )
        )
    elseif expr isa OpExpr && expr.op == "index"
        base = _geo_source(expr.args[1], g)
        nidx = length(expr.args) - 1
        nidx < _geo_source_rank(base) || throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                "polygon operand must be an array (a full index yields a scalar) in setup-time geometry"
            )
        )
        return _GeoRingRef(
            base,
            _Node[_geo_compile(expr.args[k], g) for k in 2:length(expr.args)]
        )
    end
    throw(
        TreeWalkError(
            "E_TREEWALK_GEOMETRY_SETUP",
            "operand must be a build-time array (a const/setup array name or an index " *
                "slice of one) in setup-time geometry"
        )
    )
end

# The name a gather's out-of-range fault gives its source: the array's own
# name, through any partial `index` slices of it.
_geo_source_name(expr::VarExpr) = expr.name
_geo_source_name(expr::OpExpr) =
    expr.op == "index" && !isempty(expr.args) ? _geo_source_name(expr.args[1]) : "geometry source"
_geo_source_name(_) = "geometry source"

# Subscript `i` of axis `d` of a gather's source, resolved as every const
# gather resolves it (`_resolve_const_index`): in range it is returned as is;
# out of range the source's boundary policy applies, and without one the read
# fails with `E_TREEWALK_CONSTARRAY_OOB` (esm-spec §4.3.3), not with Julia's own
# `BoundsError`. Each axis is checked against its own extent.
@inline function _geo_sub(arr::AbstractArray, name::Symbol, d::Int, i::Int)
    n = size(arr, d)
    (1 <= i <= n) && return i
    return _resolve_const_index_oob(_const_dim_boundary(arr, d), String(name), d, i, n)
end

_geo_source_rank(a::AbstractArray) = ndims(a)
_geo_source_rank(r::_GeoRingRef) = _geo_source_rank(r.src) - length(r.idx)

# Nested scalar aggregate → `:geo_agg`. Loop vars come from `ranges` in key
# order (`collect(keys(...))`, which fixes the product nesting and therefore the
# accumulation order); each gets a fresh
# frame slot in an EXTENDED lexical scope, under which the gate/filter/body
# compile.
function _geo_compile_agg(expr::OpExpr, g::_GeoCompileCtx)::_Node
    loopvars = collect(keys(expr.ranges))
    _has_on_clause(expr) && sort!(loopvars)
    exts = Int[
        _geo_index_extent(expr.ranges[v], g.ctx.index_sets, g.ctx.derived_extents)
            for v in loopvars
    ]
    scope = copy(g.scope)
    setof = copy(g.setof)
    slots = Vector{Int}(undef, length(loopvars))
    for (k, lv) in enumerate(loopvars)
        slots[k] = _geo_newslot!(g)
        scope[lv] = slots[k]
        r = expr.ranges[lv]
        r isa IndexSetRef && (setof[lv] = r.from)
    end
    inner = _GeoCompileCtx(g.ctx, scope, setof, g.nslots, g.memo)
    gates = _geo_slot_gates(expr, inner)
    overlaps = _geo_overlap_gates(expr, g.ctx, scope, nothing)
    pairs = _geo_nested_overlap_pairs(overlaps, slots, gates !== nothing && !isempty(gates))
    filt = expr.filter === nothing ? nothing : _geo_compile(expr.filter, inner)
    body = _geo_compile(expr.expr_body, inner)
    oplus, zero = _aggregate_oplus_identity(expr.semiring, expr.reduce)
    _is_numeric_reducer(oplus) || throw(
        TreeWalkError(
            "E_TREEWALK_GEOMETRY_SETUP",
            "a nested `faq` reducing with '$(oplus)' has no setup-time geometry form"
        )
    )
    if oplus == "+" && zero === 0.0 && length(slots) == 1 &&
            gates === nothing && overlaps === nothing && filt === nothing
        cnt = _geo_count_node(body, slots[1], exts[1])
        cnt === nothing || (_pass_fired!("count_fold"); return cnt)
    end
    return _mknode(
        kind = _NK_OP, op = :geo_agg,
        payload = _GeoAggSpec(slots, exts, gates, overlaps, pairs, filt, body, Symbol(oplus), zero)
    )
end

# ---- The indicator sum as a count, at setup ----
# The setup sweep's form of `_cg_count_loop` (array_contraction.jl): a `+` fold
# from +0.0 over one slot, no gate or filter, whose body is
# `ifelse(a[k] REL x, 1, 0)` (or with the branch values swapped, or the
# comparison mirrored) with `a` a 1-D constant array read at the slot itself
# and `x` not reading it. Every term is 0.0 or 1.0 and every partial sum an
# integer below 2^53, so the fold is the count of entries satisfying (or, with
# the branches swapped, failing) the comparison, exactly, whatever the entries.
# The entries over the range are copied once, NaNs set aside (a NaN satisfies
# no comparison) and the rest sorted; ascending, the entries satisfying
# `a <= x` / `a < x` are a prefix and those satisfying `a >= x` / `a > x` a
# suffix (-0.0 and +0.0 compare equal, so their order among themselves does not
# matter), and the count is a binary search with the comparison itself. A NaN
# `x` satisfies nothing. `nothing` keeps the fold: another shape, an empty
# range, or a range past the array's end (the fold raises there).
struct _GeoCountSpec
    sorted::Vector{Float64}   # the non-NaN entries over the range, ascending
    n::Int                    # the range's length
    rel::Symbol               # the comparison with the entry on the left
    neg::Bool                 # count the entries where it fails
end

function _geo_count_node(body::_Node, slot::Int, ext::Int)
    _compiler_plan_now().count_fold || return nothing
    ext >= 1 || return nothing
    (body.kind == _NK_OP && body.op === :ifelse && length(body.children) == 3) || return nothing
    cond, yes, no = body.children
    (yes.kind == _NK_LITERAL && no.kind == _NK_LITERAL) || return nothing
    neg = if yes.literal === 1.0 && no.literal === 0.0
        false
    elseif yes.literal === 0.0 && no.literal === 1.0
        true
    else
        return nothing
    end
    (cond.kind == _NK_OP && haskey(_COUNT_MIRROR, cond.op) && length(cond.children) == 2) ||
        return nothing
    l, r = cond.children
    lk, rk = _geo_reads_slot(l, slot), _geo_reads_slot(r, slot)
    lk == rk && return nothing
    a, x, rel = lk ? (l, r, cond.op) : (r, l, _COUNT_MIRROR[cond.op])
    (a.kind == _NK_OP && a.op === :geo_gather && length(a.children) == 1) || return nothing
    k = a.children[1]
    (k.kind == _NK_STATE && k.idx == slot) || return nothing
    src = a.payload
    (src isa Array{Float64, 1} && ext <= length(src)) || return nothing
    sorted = Float64[src[i] for i in 1:ext if !isnan(src[i])]
    sort!(sorted)
    _tally_cascade!(:count_fold_setup)
    return _mknode(
        kind = _NK_OP, op = :geo_count, children = _Node[x],
        payload = _GeoCountSpec(sorted, ext, rel, neg)
    )
end

function _geo_reads_slot(n::_Node, slot::Int)
    n.kind == _NK_STATE && return n.idx == slot
    kids = n.kind == _NK_OP && n.op === :geo_agg ? _geo_cg_kids(n) : n.children
    return _anyof(c -> _geo_reads_slot(c, slot), kids)
end

# The count, as the fold computes it.
function _geo_count_value(sp::_GeoCountSpec, x::Float64)::Float64
    t = sp.sorted
    rel = sp.rel
    lo, hi = 0, length(t)
    if rel === :<= || rel === :<
        # The largest m with t[m] rel x (0 when none): the prefix's length.
        while lo < hi
            m = (lo + hi + 1) >>> 1
            (rel === :<= ? t[m] <= x : t[m] < x) ? (lo = m) : (hi = m - 1)
        end
        c = lo
    else
        # The smallest m with t[m] rel x (n + 1 when none): the suffix starts there.
        lo, hi = 1, length(t) + 1
        while lo < hi
            m = (lo + hi) >>> 1
            (rel === :>= ? t[m] >= x : t[m] > x) ? (hi = m) : (lo = m + 1)
        end
        c = length(t) + 1 - lo
    end
    return Float64(sp.neg ? sp.n - c : c)
end

# Resolve a node's `join` to slot-addressed gates: `_resolve_geo_join_gates`
# does the name-level work (a pair it cannot resolve gates nothing), then the
# loop-var names map through the lexical scope. `nothing` ⇒ the node has no
# join arm.
function _geo_slot_gates(expr, g::_GeoCompileCtx)
    rg = _resolve_geo_join_gates(expr, g.ctx, g.setof)
    (rg === nothing || isempty(rg)) && return nothing
    gates = _GeoSlotGate[]
    for jg in rg
        sA = get(g.scope, jg.lvA, 0)
        sB = get(g.scope, jg.lvB, 0)
        # `_geo_loopvar_for` only returns vars present in `setof`, which is
        # built from in-scope loop vars — so this cannot fire; fail closed
        # anyway rather than emit a gate that reads slot 0.
        (sA == 0 || sB == 0) && throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                "join-gate loop var out of scope in setup-time geometry"
            )
        )
        push!(gates, _GeoSlotGate(jg.arrA, sA, jg.arrB, sB))
    end
    return gates
end

# ---- The evaluator arms (`_eval_node_op`'s cold tail) -----------------------

# Round an index expression to an integer subscript.
@inline _geo_ix_value(nd::_Node, u, p, t, ::Type{T}) where {T} =
    _runtime_sub(_eval_node(nd, u, p, t, T)::Float64)

# Resolve a compiled ring/array source at the current frame. A partial index
# resolves to a `view` for the ranks the geometry FAQ uses; the general fallback
# materializes a dense slice.
_geo_ring_value(a::AbstractArray, u, p, t, ::Type{T}) where {T} = a
function _geo_ring_value(r::_GeoRingRef, u, p, t, ::Type{T}) where {T}
    # `r.src` is typed `Any` (an array or another `_GeoRingRef`), so resolving and slicing it IN THIS FRAME would leave `base`
    # — and every `ndims`/`view`/`getindex` of the slice — inferred as `Any`: a
    # dynamic dispatch per subscript, per cell, for the whole sweep. The slice
    # moves to a barrier method (`_geo_ring_slice`) taking the base as an
    # ARGUMENT, so it compiles against a known type. Same slices, same values.
    #
    # Two `isa` ladders keep even the barrier call static: the first for a source
    # that already IS the dense ring stack (where `_geo_ring_value` is the
    # identity, so the match skips a dispatch and a call), the second for one that
    # had to be resolved. Anything else takes the generic call.
    src = r.src
    ix = r.idx
    if src isa Array{Float64, 3}
        return _geo_ring_slice(src, ix, u, p, t, T)
    elseif src isa Array{Float64, 2}
        return _geo_ring_slice(src, ix, u, p, t, T)
    end
    base = _geo_ring_value(src, u, p, t, T)
    if base isa Array{Float64, 3}
        return _geo_ring_slice(base, ix, u, p, t, T)
    elseif base isa Array{Float64, 2}
        return _geo_ring_slice(base, ix, u, p, t, T)
    end
    return _geo_ring_slice(base, ix, u, p, t, T)
end

function _geo_ring_slice(base, ix::Vector{_Node}, u, p, t, ::Type{T}) where {T}
    nd = ndims(base)
    k = length(ix)
    if k == 1
        i1 = _geo_ix_value(ix[1], u, p, t, T)
        nd == 2 && return view(base, i1, :)
        nd == 3 && return view(base, i1, :, :)
    elseif k == 2 && nd == 3
        i1 = _geo_ix_value(ix[1], u, p, t, T)
        i2 = _geo_ix_value(ix[2], u, p, t, T)
        return view(base, i1, i2, :)
    end
    idxs = Int[_geo_ix_value(ix[j], u, p, t, T) for j in eachindex(ix)]
    colons = ntuple(_ -> Colon(), nd - k)
    return Array(base[idxs..., colons...])   # general fallback (unusual ranks)
end

# Full-rank scalar gather (`:geo_gather`): resolve the source, round each
# subscript, resolve it against its axis (`_geo_sub`), read. Ranks 1–3 are
# unrolled (no splat).
function _geo_gather_value(n::_Node, u, p, t, ::Type{T})::Float64 where {T}
    # `_Node.payload` is `Any` (one struct serves every node kind), so reading the
    # source array THROUGH IT costs two dynamic dispatches per gather — one to
    # `_geo_ring_value`, one to the `getindex` on its `Any`-typed result — plus a
    # boxed `Float64` conversion, paid once per subscripted read per cell. Passing
    # the payload as an ARGUMENT to a barrier method lands the one remaining
    # dispatch on a specialization where the source type, and hence `arr`'s, is
    # known, so the reads in `_geo_gather_from` are ordinary typed array indexing.
    # Bounds stay checked.
    #
    # A concrete `isa` then narrows `pl` to the shapes a geometry sweep actually
    # reads — a dense `Array{Float64,1..3}`, which is what every const/materialized
    # `env` entry is — making the barrier call static. Anything else (a
    # bounded-const wrapper, a `_GeoRingRef`, a non-Float64 or
    # higher-rank array) takes the generic call.
    pl = n.payload
    if pl isa Array{Float64, 1}
        return _geo_gather_from(pl, n.sym, n.children, u, p, t, T)
    elseif pl isa Array{Float64, 2}
        return _geo_gather_from(pl, n.sym, n.children, u, p, t, T)
    elseif pl isa Array{Float64, 3}
        return _geo_gather_from(pl, n.sym, n.children, u, p, t, T)
    end
    return _geo_gather_from(pl, n.sym, n.children, u, p, t, T)
end

function _geo_gather_from(
        src, name::Symbol, c::Vector{_Node}, u, p, t, ::Type{T}
    )::Float64 where {T}
    arr = _geo_ring_value(src, u, p, t, T)
    sub(d) = _geo_sub(arr, name, d, _geo_ix_value(c[d], u, p, t, T))
    k = length(c)
    if k == 1
        return Float64(arr[sub(1)])
    elseif k == 2
        return Float64(arr[sub(1), sub(2)])
    elseif k == 3
        return Float64(arr[sub(1), sub(2), sub(3)])
    end
    idxs = Int[sub(d) for d in eachindex(c)]
    return Float64(arr[idxs...])
end

# Return pairs in slot order and in the same visiting order as the dense fold.
function _geo_nested_overlap_pairs(overlaps, slots, canonical)
    (overlaps === nothing || length(slots) != 2 || _geom_overlap_drive_disabled()) &&
        return nothing
    driver = findfirst(g -> g.slot_l != g.slot_r, overlaps)
    driver === nothing && return nothing
    gate = overlaps[driver]
    pairs = _overlap_sorted_pairs(gate.gate.candidates::_OverlapIndex)
    source_first = gate.slot_l == slots[1]
    source_first == canonical || (pairs = sort(pairs; by = reverse))
    return source_first ? pairs : map(reverse, pairs)
end

# Nested scalar aggregate: bind each tuple, test the gates and filter, and fold.
function _geo_eval_agg(spec::_GeoAggSpec, u, p, t, ::Type{T})::Float64 where {T}
    acc = spec.zero
    op = spec.op
    slots = spec.slots
    gates = spec.gates
    filt = spec.filter
    body = spec.body
    if spec.overlaps !== nothing
        visits = spec.pairs === nothing ? prod(spec.exts) : length(spec.pairs)
        _count!(:geom_nested_overlap_visits, visits)
    end
    canonical = gates !== nothing && !isempty(gates)
    tuples = spec.pairs === nothing ? _agg_tuples(map(e -> 1:e, spec.exts), canonical) : spec.pairs
    for tup in tuples
        @inbounds for k in eachindex(slots)
            u[slots[k]] = Float64(tup[k])
        end
        _geo_ov_ok(spec.overlaps, u) || continue
        if gates !== nothing
            ok = true
            for gt in gates
                if gt.arrA[Int(u[gt.slotA])] != gt.arrB[Int(u[gt.slotB])]
                    ok = false
                    break
                end
            end
            ok || continue
        end
        if filt !== nothing
            _eval_node(filt, u, p, t, T) != 0.0 || continue
        end
        v = _eval_node(body, u, p, t, T)
        acc = _oplus_numeric(op, acc, v)
    end
    return acc
end

# ---- Memo of shared sub-trees over the loop frame ----
# With `_geo_compile`'s memo a body is a DAG: a node with several parents (an
# edge or half-plane quantity the overlap-area templates write out at each of
# its uses) is walked once per parent. `_geo_memoize!` wraps each such node in a
# `:geomemo` node keyed by the frame slots its sub-tree reads, evaluated before
# the sub-tree runs: while those slots hold the values it last saw, the walk
# returns the value it computed then. The sub-tree's value is a function of
# those slots alone (the env is fixed for the sweep), so the result is the
# walk's own, bit for bit. A sub-tree holding a ring reference is left alone.
mutable struct _GeoMemo
    slots::Vector{Int}
    last::Vector{Float64}
    val::Float64
    valid::Bool
end

function _geo_memoize!(roots::Vector{_Node})
    refs = _NodeMap{Int}()
    reads = _NodeMap{Union{Nothing, Set{Int}}}()   # `nothing`: not memoizable
    kids(n) = n.op === :geo_agg ? begin
            sp = n.payload::_GeoAggSpec
            sp.filter === nothing ? _Node[sp.body] : _Node[sp.filter, sp.body]
        end : n.children
    function visit(n::_Node)
        c = get(refs, n, 0)
        refs[n] = c + 1
        c == 0 || return reads[n]
        r = if n.kind == _NK_STATE
            Set{Int}(n.idx)
        elseif n.kind == _NK_LITERAL
            Set{Int}()
        elseif n.kind == _NK_OP && n.op !== :geomemo &&
                !(n.op === :geo_agg && (n.payload::_GeoAggSpec).gates !== nothing) &&
                !(n.op === :geo_gather && !(n.payload isa AbstractArray))
            acc = Set{Int}()
            n.op === :geo_agg && union!(acc, (n.payload::_GeoAggSpec).slots)
            for ch in kids(n)
                rc = visit(ch)
                rc === nothing && (acc = nothing; break)
                union!(acc, rc)
            end
            acc
        else
            for ch in kids(n)
                visit(ch)
            end
            nothing
        end
        return reads[n] = r
    end
    foreach(visit, roots)
    wrap = _NodeMap{_Node}()
    for (n, c) in refs
        r = reads[n]
        (c >= 2 && r !== nothing && n.kind == _NK_OP) || continue
        sl = sort!(collect(r))
        wrap[n] = _mknode(
            kind = _NK_OP, op = :geomemo, children = _Node[n],
            payload = _GeoMemo(sl, zeros(Float64, length(sl)), 0.0, false)
        )
    end
    isempty(wrap) && return roots
    seen = _NodeMap{Nothing}()
    function rewire(n::_Node)
        haskey(seen, n) && return
        seen[n] = nothing
        for ch in kids(n)
            rewire(ch)
        end
        for k in eachindex(n.children)
            w = get(wrap, n.children[k], nothing)
            w === nothing || (n.children[k] = w)
        end
        return
    end
    foreach(rewire, roots)
    return _Node[get(wrap, r, r) for r in roots]
end

function _eval_geomemo(n::_Node, u, p, t, ::Type{T})::Float64 where {T}
    m = n.payload::_GeoMemo
    sl = m.slots
    if m.valid
        hit = true
        @inbounds for k in eachindex(sl)
            u[sl[k]] === m.last[k] || (hit = false; break)
        end
        hit && return m.val
    end
    @inbounds for k in eachindex(sl)
        m.last[k] = u[sl[k]]
    end
    v = Float64(_eval_node(n.children[1], u, p, t, T))
    m.val = v
    m.valid = true
    return v
end

# The join-then-filter gate for the TOP-level materialization sweeps:
# slot-addressed array equalities, then the compiled filter predicate against
# the frame.
@inline function _geo_gate_ok(gates, filt, u)
    if gates !== nothing
        @inbounds for gt in gates
            _geo_slot_eq(gt.arrA, gt.arrB, Int(u[gt.slotA]), Int(u[gt.slotB])) || return false
        end
    end
    if filt !== nothing
        _eval_node(filt, u, nothing, 0.0, Float64) != 0.0 || return false
    end
    return true
end

# One equality gate's test, behind a barrier so the two key columns (`Any`
# fields) are compared at their concrete types.
_geo_slot_eq(a, b, i::Int, j::Int) = a[i] == b[j]

# The `:geo_*` dispatch — the cold tail arm of `_eval_node_op` (scalar_walk.jl).
# Only setup-time compiled trees carry these ops, so the RHS hot path never
# reaches here; `::Float64` keeps the ladder's inferred union small.
function _eval_geo_op(n::_Node, u, p, t, ::Type{T})::Float64 where {T}
    op = n.op
    if op === :geo_gather
        return _geo_gather_value(n, u, p, t, T)
    elseif op === :geo_agg
        return _geo_eval_agg(n.payload::_GeoAggSpec, u, p, t, T)
    elseif op === :geo_count
        return _geo_count_value(n.payload::_GeoCountSpec, Float64(_eval_node(n.children[1], u, p, t, T)))
    elseif op === :cellmemo
        return _eval_cellmemo(n, u, p, t, T)
    elseif op === :geomemo
        return _eval_geomemo(n, u, p, t, T)
    end
    throw(_unevaluable_operator(op, "the setup-geometry ladder has no arm for it"))
end

# ---- Native code for a setup body ----
# The sweeps above walk the compiled body once per cell (or candidate pair)
# with `_eval_node`. `_geo_kernel` emits the same body as Julia code instead,
# compiled once through RuntimeGeneratedFunctions, and the sweeps call it in
# place of the walk (`_geo_body_eval`). Every arm mirrors the walker's
# (`_eval_node_op`, `_geo_eval_agg`, `_geo_gather_from`): the same operations
# in the same order, left-nested folds, lazy `ifelse`/`and`/`or`, a nested
# reduction's tuples in `Iterators.product` order with its loop slots written
# to the frame, subscripts rounded to `Int` and resolved against their axes
# (`_geo_sub`). A node with
# several parents is computed once per binding of the frame slots it reads: a
# local memo, reset where the innermost of those slots is set, and filled at
# its first use — so a value only an untaken branch reads is never computed.
# Bit-exactness is the contract, as in codegen_kernel.jl: no `@fastmath`, no
# `muladd`, no reassociation. A body the emitter has no arm for (a ring
# reference, a gated nested reduction) keeps the walker.
struct _GeoKernel{F, S, C}
    f::F
    srcs::S
    fns::C          # the template call functions (`_CGFns` of `_CGSubFn`s), or `nothing`
end
@inline _geo_body_eval(n::_Node, u) = _eval_node(n, u, nothing, 0.0, Float64)
@inline _geo_body_eval(k::_GeoKernel, u) = k.f(u, k.srcs, k.fns)

const _GEO_CG_UNARY = Dict{Symbol, Function}(
    r.sym => getfield(@__MODULE__, _ieee_fnsym(nameof(r.fn))) for r in _UNARY_ELEMENTWISE_OPS
)
const _GEO_CG_BINARY = Dict{Symbol, Symbol}(r.sym => _ieee_fnsym(r.fnsym) for r in _BINARY_ELEMENTWISE_OPS)
const _GEO_CG_CMP = Dict{Symbol, Symbol}(r.sym => r.fnsym for r in _COMPARISON_ELEMENTWISE_OPS)
const _GEO_CG_MINMAX = Dict{Symbol, Symbol}(r.sym => r.fnsym for r in _NARY_MINMAX_OPS)


mutable struct _GeoCG
    refs::_NodeMap{Int}
    level::_NodeMap{Int}               # the agg nest level that owns the node's innermost slot
    levels::_NodeMap{UInt64}           # bit k: the node's sub-tree reads a slot of level k
    slot_level::Dict{Int, Int}
    memo::_NodeMap{Symbol}             # shared node => its memo local
    resets::Dict{Int, Vector{Symbol}}  # level => memo locals reset at its iteration
    srcs::Vector{Any}
    src_ix::IdDict{Any, Int}
    nvar::Int
    # What the emitter knows about each memo local where the next emitted code
    # runs (it emits in evaluation order). A local in `def` is certainly set:
    # its use reads it. A local of the innermost loop's level (`cur`) that no
    # code since that loop's iteration start may have set (`maybe`) is
    # certainly unset, as the iteration start resets it: its use computes it
    # unguarded. Any other use carries the guarded computation. So a shared
    # sub-tree's code is emitted about once per loop iteration that can reach
    # it, not once per use, and a heavily shared body (a library template) does
    # not grow with its use count.
    mlevel::Dict{Symbol, Int}          # memo local => the level that resets it
    def::Set{Symbol}
    maybe::Set{Symbol}
    cur::Int
    # Template call targets (call.jl) emitted as local functions, through the
    # kernel emitter's `_cg_call_fn!`; created on the first call.
    calls::Any
end

_geo_cg_var!(g::_GeoCG, p::String) = Symbol("_gk_", p, g.nvar += 1)

_geo_cg_kids(n::_Node) = n.op === :geo_agg ? begin
        sp = n.payload::_GeoAggSpec
        sp.filter === nothing ? _Node[sp.body] : _Node[sp.filter, sp.body]
    end : n.children

# Reference counts, and each node's level: the deepest nest level among the
# slots its sub-tree reads (0: only the sweep's own slots). The scan returns
# the set of levels read, as bits.
function _geo_cg_scan!(g::_GeoCG, n::_Node, depth::Int)
    c = get(g.refs, n, 0)
    g.refs[n] = c + 1
    c == 0 || return g.levels[n]
    bits = UInt64(0)
    if n.kind == _NK_STATE
        bits = UInt64(1) << get(g.slot_level, n.idx, 0)
    elseif n.kind == _NK_OP && n.op === :geo_agg
        sp = n.payload::_GeoAggSpec
        sp.gates === nothing || _decline(:gated_reduction, "a nested geometry reduction")
        depth + 1 < 64 || _decline(:budget, "geometry reductions nested 64 deep")
        for s in sp.slots
            g.slot_level[s] = depth + 1
        end
        for ch in _geo_cg_kids(n)
            bits |= _geo_cg_scan!(g, ch, depth + 1)
        end
        # The reduction's value does not depend on its own slots or deeper
        # ones; a body reading an enclosing nest's slot ties it to that nest.
        bits &= (UInt64(1) << (depth + 1)) - 1
    else
        for ch in n.children
            bits |= _geo_cg_scan!(g, ch, depth)
        end
    end
    g.level[n] = bits == 0 ? 0 : 63 - leading_zeros(bits)
    return g.levels[n] = bits
end

function _geo_cg(g::_GeoCG, n::_Node)
    if get(g.refs, n, 0) >= 2 && n.kind == _NK_OP
        m = get(g.memo, n, nothing)
        if m === nothing
            m = _geo_cg_var!(g, "m")
            g.memo[n] = m
            push!(get!(() -> Symbol[], g.resets, g.level[n]), m)
        end
        m in g.def && return m
        lv = g.mlevel[m] = g.level[n]
        f = Symbol(m, :_set)
        if lv == g.cur && !(m in g.maybe)
            raw = _geo_cg_raw(g, n)
            push!(g.def, m)
            push!(g.maybe, m)
            return :(
                begin
                    $m = $raw::Float64
                    $f = true
                    $m
                end
            )
        end
        # The computation runs only when the guard is unset, so the locals it
        # sets are not certain afterwards; only `m` is.
        before = copy(g.def)
        raw = _geo_cg_raw(g, n)
        g.def = push!(before, m)
        push!(g.maybe, m)
        return :(
            $f ? $m : begin
                    $m = $raw::Float64
                    $f = true
                    $m
                end
        )
    end
    return _geo_cg_raw(g, n)
end

# Emit `x` in a branch that may not run: the locals it sets stay uncertain.
function _geo_cg_branch(g::_GeoCG, x::_Node)
    before = copy(g.def)
    e = _geo_cg(g, x)
    g.def = before
    return e
end

function _geo_cg_raw(g::_GeoCG, n::_Node)
    n.kind == _NK_LITERAL && return n.literal
    n.kind == _NK_STATE && return :(u[$(n.idx)])
    if n.kind == _NK_CALL
        # A template call: its arguments here, its target a local function
        # emitted once (`_cg_call_fn!`), which reads only its arguments.
        g.calls === nothing && (g.calls = _CGFunction(typemax(Int)))
        args = Any[_geo_cg(g, c) for c in n.children]
        site = n.payload::_CallSite
        # Array arguments are sources, read from `srcs` as `:geo_gather` reads
        # its own; each const array's ascending flag follows them, as
        # `_cg_emit_call` passes it.
        for a in site.arrays
            k = get!(g.src_ix, a.data) do
                push!(g.srcs, a.data)
                length(g.srcs)
            end
            push!(args, :(srcs[$k]))
        end
        f = _cg_call_fn!(g.calls::_CGFunction, site.target)
        for (tab, ok) in _cg_site_count_tables(g.calls::_CGFunction, site, :count_fold_setup)
            k = get!(g.src_ix, tab) do
                push!(g.srcs, tab)
                length(g.srcs)
            end
            push!(args, :(srcs[$k]), ok)
        end
        return Expr(:call, f, nothing, nothing, nothing, args...)
    end
    n.kind == _NK_OP || _decline(:unknown_kind, string(n.kind))
    op = n.op
    c = n.children
    em(x) = _geo_cg(g, x)
    if op === :geomemo
        return em(c[1])
    elseif op === :+ || op === :*
        acc = em(c[1])
        for i in 2:length(c)
            acc = Expr(:call, op, acc, em(c[i]))
        end
        return acc
    elseif op === :- || op === :neg
        length(c) == 1 && return :(-$(em(c[1])))
        op === :- || _decline(:unsupported_op, "$(op) with $(length(c)) operands")
        acc = em(c[1])
        for i in 2:length(c)
            acc = :($acc - $(em(c[i])))
        end
        return acc
    elseif haskey(_GEO_CG_BINARY, op)
        length(c) == 2 || _decline(:unsupported_op, "$(op) with $(length(c)) operands")
        return Expr(:call, _GEO_CG_BINARY[op], em(c[1]), em(c[2]))
    elseif haskey(_GEO_CG_CMP, op)
        length(c) == 2 || _decline(:unsupported_op, "$(op) with $(length(c)) operands")
        return :($(Expr(:call, _GEO_CG_CMP[op], em(c[1]), em(c[2]))) ? 1.0 : 0.0)
    elseif op === :and || op === :or
        # Operands emit in evaluation order: the first always runs, each later
        # one only after every earlier one ran (short circuit).
        es = Any[em(c[1])]
        before = copy(g.def)
        for i in 2:length(c)
            push!(es, em(c[i]))
        end
        g.def = before
        acc = op === :and ? 1.0 : 0.0
        for i in length(c):-1:1
            acc = op === :and ? :($(es[i]) == 0 ? 0.0 : $acc) : :($(es[i]) != 0 ? 1.0 : $acc)
        end
        return acc
    elseif op === :not
        length(c) == 1 || _decline(:unsupported_op, "$(op) with $(length(c)) operands")
        return :($(em(c[1])) == 0 ? 1.0 : 0.0)
    elseif op === :ifelse
        length(c) == 3 || _decline(:unsupported_op, "ifelse with $(length(c)) operands")
        cond = em(c[1])
        return :($cond != 0 ? $(_geo_cg_branch(g, c[2])) : $(_geo_cg_branch(g, c[3])))
    elseif haskey(_GEO_CG_UNARY, op)
        length(c) == 1 || _decline(:unsupported_op, "$(op) with $(length(c)) operands")
        return Expr(:call, _GEO_CG_UNARY[op], em(c[1]))
    elseif haskey(_GEO_CG_MINMAX, op)
        length(c) >= 2 || _decline(:unsupported_op, "$(op) with $(length(c)) operands")
        acc = em(c[1])
        for i in 2:length(c)
            acc = Expr(:call, _GEO_CG_MINMAX[op], acc, em(c[i]))
        end
        return acc
    elseif op === :geo_gather
        src = n.payload
        (src isa Array{Float64} && 1 <= ndims(src) <= 3 && ndims(src) == length(c)) ||
            _decline(:unknown_array, "a geometry source that is not a Float64 array of rank 1 to 3")
        k = get!(g.src_ix, src) do
            push!(g.srcs, src)
            length(g.srcs)
        end
        name = QuoteNode(n.sym)
        ixs = [
            :(_geo_sub(srcs[$k], $name, $d, _runtime_sub($(em(x))::Float64)))
                for (d, x) in enumerate(c)
        ]
        return :(Float64(srcs[$k][$(ixs...)]))
    elseif op === :geo_agg
        return _geo_cg_agg(g, n)
    elseif op === :geo_count
        k = get!(g.src_ix, n.payload) do
            push!(g.srcs, n.payload)
            length(g.srcs)
        end
        return :(_geo_count_value(srcs[$k], $(em(c[1]))::Float64))
    end
    return _decline(:unsupported_op, String(op))
end

function _geo_cg_agg(g::_GeoCG, n::_Node)
    sp = n.payload::_GeoAggSpec
    acc = _geo_cg_var!(g, "acc")
    ks = [_geo_cg_var!(g, "k") for _ in sp.slots]
    lv = maximum(g.slot_level[s] for s in sp.slots)
    # The loop body may run zero times, and every iteration resets the memo
    # locals of this level and deeper: inside it only the shallower locals
    # certain before the loop are certain, and after it nothing new is.
    before, outer_maybe, outer_cur = copy(g.def), g.maybe, g.cur
    filter!(m -> get(g.mlevel, m, 0) < lv, g.def)
    g.maybe, g.cur = Set{Symbol}(), lv
    filt = sp.filter === nothing ? nothing : _geo_cg(g, sp.filter)
    body = _geo_cg(g, sp.body)
    g.def, g.cur = before, outer_cur
    g.maybe = union!(outer_maybe, g.maybe)
    resets = Any[]
    for m in get(g.resets, lv, Symbol[])
        push!(resets, :($(Symbol(m, :_set)) = false))
    end
    sets = Any[:(u[$(sp.slots[i])] = Float64($(ks[i]))) for i in eachindex(ks)]
    _is_numeric_reducer(sp.op) || _decline(:unsupported_op, "⊕ = $(sp.op)")
    fold = :($acc = $(_reducer_fnsym(sp.op))($acc, _v))
    gate = if sp.overlaps === nothing
        nothing
    else
        i = get!(g.src_ix, sp.overlaps) do
            push!(g.srcs, sp.overlaps)
            length(g.srcs)
        end
        :(_geo_ov_ok(srcs[$i], u) || continue)
    end
    inner = quote
        $(sets...)
        $(resets...)
        $gate
        $(filt === nothing ? nothing : :($filt != 0 || continue))
        _v = $body
        $fold
    end
    visits = nothing
    if sp.pairs === nothing
        # `Iterators.product` runs the first slot fastest, as the innermost loop.
        loop = inner
        for i in eachindex(ks)
            loop = Expr(:for, :($(ks[i]) = 1:$(sp.exts[i])), loop)
        end
        if sp.overlaps !== nothing
            visits = :(_count!(:geom_nested_overlap_visits, $(prod(sp.exts))))
        end
    else
        i = get!(g.src_ix, sp.pairs) do
            push!(g.srcs, sp.pairs)
            length(g.srcs)
        end
        loop = Expr(:for, :($(Expr(:tuple, ks...)) = srcs[$i]), inner)
        visits = :(_count!(:geom_nested_overlap_visits, length(srcs[$i])))
    end
    # The memo locals of this nest's level are declared here, outside its loops.
    decls = Any[]
    for m in get(g.resets, lv, Symbol[])
        push!(decls, :(local $m::Float64 = 0.0), :(local $(Symbol(m, :_set))::Bool = false))
    end
    return quote
        let $acc = $(sp.zero)
            $(decls...)
            $visits
            $loop
            $acc
        end
    end
end

# Kernels of one setup pass, shared by sweeps that differ only in the arrays
# they read (one template call site per ring pair, say). A kernel reads its
# arrays through `srcs`, so `byexpr` maps a kernel expression to its generated
# function, and `byshape` maps a body's `_geo_shape_key` to that function and
# the order of its `srcs` among the key's arrays, or to `nothing` when the
# emitter declined the body.
struct _GeoKernelCache
    byexpr::Dict{Expr, Any}
    byshape::Dict{Vector{Any}, Any}
end
_GeoKernelCache() = _GeoKernelCache(Dict{Expr, Any}(), Dict{Vector{Any}, Any}())

# Everything the memoize pass and the emitter read from a body, as a token list,
# with the arrays it reads in first-visit order: two bodies with equal keys are
# memoized alike and emit the same kernel, over their own arrays. Shared nodes
# are keyed by their first visit, so the sharing (which the memoize pass
# counts) is in the key. An unknown payload is keyed by identity.
function _geo_shape_key(body::_Node)
    key = Any[]
    arrays = Any[]
    aix = IdDict{Any, Int}()
    objs = IdDict{Any, Int}()
    seen = _NodeMap{Int}()
    function visit(n::_Node)
        got = get(seen, n, 0)
        got == 0 || (push!(key, :ref, got); return)
        seen[n] = length(seen) + 1
        push!(key, n.kind, n.op, reinterpret(UInt64, n.literal), n.idx, n.sym, length(n.children))
        pl = n.payload
        if pl === nothing
            push!(key, :none)
        elseif n.op === :geo_gather || n.op === :geo_count
            i = get!(aix, pl) do
                push!(arrays, pl)
                length(arrays)
            end
            push!(key, :src, i, typeof(pl))
        elseif pl isa _CallSite
            # A template call: its target (one object per instance for the
            # build) and its arrays, as sources like a gather's.
            push!(key, :call, objectid(pl.target))
            for a in pl.arrays
                i = get!(aix, a.data) do
                    push!(arrays, a.data)
                    length(arrays)
                end
                push!(key, :src, i)
            end
            # And the count tables its function searches (built from those
            # arrays, the objects the emission passes).
            if any(k -> k === :const, pl.target.arrkinds)
                tmp = _CGFunction(typemax(Int))
                _cg_call_fn!(tmp, pl.target)
                for (tab, ok) in _cg_site_count_tables(tmp, pl, :none)
                    i = get!(aix, tab) do
                        push!(arrays, tab)
                        length(arrays)
                    end
                    push!(key, :src, i, ok)
                end
            end
        elseif n.op === :geo_agg
            sp = pl::_GeoAggSpec
            push!(
                key, :agg, Tuple(sp.slots), Tuple(sp.exts), sp.gates === nothing, sp.overlaps === nothing,
                sp.op, reinterpret(UInt64, sp.zero), sp.filter === nothing
            )
            sp.gates === nothing || push!(key, :obj, get!(objs, sp.gates, length(objs) + 1))
            sp.overlaps === nothing || push!(key, :obj, get!(objs, sp.overlaps, length(objs) + 1))
            sp.filter === nothing || visit(sp.filter)
            visit(sp.body)
        else
            push!(key, :obj, get!(objs, pl, length(objs) + 1))
        end
        foreach(visit, n.children)
        return
    end
    visit(body)
    isempty(objs) || return nothing     # identity-keyed payloads never match another body
    return key, arrays
end

# The native kernel of a setup body, or `nothing` (keep the walker). Only under
# the share_subtrees plan flag, so `compiler = :interpreter`, the oracle, walks.
function _geo_kernel(body::_Node; cache::Union{Nothing, _GeoKernelCache} = nothing)
    _compiler_plan_now().share_subtrees || return nothing
    g = _GeoCG(
        _NodeMap{Int}(), _NodeMap{Int}(), _NodeMap{UInt64}(), Dict{Int, Int}(),
        _NodeMap{Symbol}(),
        Dict{Int, Vector{Symbol}}(), Any[], IdDict{Any, Int}(), 0,
        Dict{Symbol, Int}(), Set{Symbol}(), Set{Symbol}(), 0, nothing
    )
    try
        _geo_cg_scan!(g, body, 0)
        e = _geo_cg(g, body)
        top = Any[]
        # Template call functions travel by value (`_cg_split_transport`): a
        # `_CGSubFn` per target, passed as the third argument.
        fns = nothing
        if g.calls !== nothing
            defs = Any[_cg_inner_def(d) for d in (g.calls::_CGFunction).helpers]
            idx = Dict{Symbol, Int}(d[1] => k for (k, d) in enumerate(defs))
            heights = _cg_call_heights(defs)
            embed = _cg_embed_call_fns(defs, idx, heights)
            left = Ref(0)
            fexs = Expr[
                Expr(:function, Expr(:tuple, d[2]..., _CG_FNS), _cg_calls_by_value(d[3], idx, left, embed))
                    for d in defs
            ]
            e = _cg_calls_by_value(e, idx, left, embed)
            left[] == 0 || error("geometry codegen: a call function referenced other than by a call")
            fns = _CGFns(_cg_subfns(fexs, heights))
        end
        for m in get(g.resets, 0, Symbol[])
            push!(top, :(local $m::Float64 = 0.0), :(local $(Symbol(m, :_set))::Bool = false))
        end
        ex = Expr(:function, Expr(:tuple, :u, :srcs, _CG_FNS), Expr(:block, top..., :(return Float64($e))))
        f = cache === nothing ? nothing : get(cache.byexpr, ex, nothing)
        if f === nothing
            f = RuntimeGeneratedFunctions.RuntimeGeneratedFunction(@__MODULE__, @__MODULE__, ex)
            cache === nothing || (cache.byexpr[ex] = f)
        end
        _tally_cascade!(:geo_kernel)
        return _GeoKernel(f, Tuple(g.srcs), fns)
    catch err
        # A shape the emitter has no form for declines, and so does a body that
        # raises a document-level refusal while it is emitted; the caller walks
        # it instead. Anything else (a programming error, a resource error)
        # propagates.
        err isa EarthSciASTError || rethrow()
        return nothing
    end
end
