# Whole-array contraction nest.
#
# An array-producing aggregate `out[i…] = ⊕_{k…} body(i…, k…)` is compiled to ONE
# term node plus one flat slot vector, and emitted as a loop NEST: the output
# indices iterate in the generated section, the contracted ones in the fold the
# emitter writes around the term (`_ACFold`).
#
# WHY THE TIER EXISTS. The tiers it sits below both scale the BUILD with an
# extent of the equation: the affine tier unrolls the reduction into ∏|k…| terms
# per structural group before it can model anything, and the per-cell contraction
# loop compiles one node per output cell. A dense source-receptor contraction —
# `conc[rcv] = Σ_s SR[s,rcv]·E[s]` over tens of thousands of cells each way — is
# unaffordable on both: the unroll is the product of the two extents, the
# per-cell loop the output extent. Here the build sees each extent only as a loop
# bound and an integer slot table, so it is O(1) in the contracted extent and
# O(cells) MACHINE WORDS (not AST nodes) in the output extent.
#
# WHY IT IS A SECTION over `du` rather than a node kind, the reason scan.jl gives
# for its prefix folds: the access-kernel / affine / codegen / oop-merge passes
# all model per-cell scalar terms, and a section is invisible to every one of
# them.
#
# THE NEST IS CODE, not a tree. The output odometer, the contracted loops and the
# ⊕-fold are emitted as Julia and compiled once through
# RuntimeGeneratedFunctions, exactly as the access-kernel tier
# (codegen_kernel.jl) compiles its loop nests. There is no interpreted form of
# this tier: `native` admits it and emits it, `interpreter` turns it off and the
# equation takes the per-cell path, and an equation the emitter cannot model is
# refused by name at build. The emission is itself O(1) in BOTH extents, so the
# grid-flat build the tier exists for is not spent to buy the compiled call.
#
# BIT-IDENTITY with the per-cell path is what the tier is tested on, and is
# structural: every arm below is `_eval_node`'s arm rewritten as an expression,
# in the same child order, with the same seeds and the same short-circuits. In
# particular the ⊕-fold is the per-cell expansion's (`_eval_contraction`): one
# accumulator seeded from the `Float64` 0̄, the terms in `Iterators.product`
# order (the first contracted index fastest), so this tier and the interpreter
# fold in one association; and the output odometer is a division rather than a
# nested loop, so a chunk can start at any cell. That order is this binding's,
# not the spec's: esm-spec §4.3.1 reduces over the contracted indices as a SET
# and pins an order only for a single-index scan, and CONFORMANCE_SPEC §5.2
# holds any other contraction across bindings to the §5.9 simulation
# tolerance, not to the bit (Rust's interpreter varies the last contracted
# index fastest).
#
# What the emitter models is the SCALAR `_Node` spine — the kinds `_eval_node`
# dispatches on. `_cg_emit`'s other method models the ACCESS-KERNEL spine
# (`_NK_ACCESS` / `_NK_AREDUCE`), a disjoint set of kinds over the
# same `_Node` type, so the two are methods of one generic function on two
# context types and the op ladder (`_cg_emit_op` / `_cg_emit_fn`, the registry
# rows) is shared rather than written twice.

# One contraction of a build: its generated function, the by-type tab containers
# it reads, and its threading verdict. Concretely parameterized so the callers
# hold it in a tuple and every call site is statically dispatched — an abstractly
# typed field here would box `t` on every right-hand-side call, which the tier's
# zero-allocation property does not allow.
struct _ArrayContraction{F, TB, M}
    f::F
    tabs::TB
    tcache::_SecTCache
    mask::M                     # `nothing`, or the TABLE fold's `_ACMask`
    # The build's way back to this emission: `(outs, emit)`, `emit(consumer)`
    # re-emitting the same nest with a state consumer (`_ac_take_consumers`);
    # `nothing` once a consumer is in, when the builder kept none, and on every
    # contraction a section holds (`_ac_drop_remit`). The closure captures the
    # nest's whole fold, per-entry columns included, so a contraction that
    # outlived the build with it would keep a second copy of its table.
    remit::Union{Nothing, Tuple{Vector{Int}, Function}}
end
_ArrayContraction(f, tabs, tcache::_SecTCache, mask = nothing) =
    _ArrayContraction(f, tabs, tcache, mask, nothing)
_with_remit(g::_ArrayContraction, outs::Vector{Int}, emit) =
    _ArrayContraction(g.f, g.tabs, g.tcache, g.mask, (outs, emit))
_ac_drop_remit(g::_ArrayContraction) = g.remit === nothing ? g :
    _ArrayContraction(g.f, g.tabs, g.tcache, g.mask, nothing)

# A TABLE fold whose term is `ifelse(gate, term, 0)` under `+`, with a gate
# that reads only build constants and parameters (the regrid's `A_ij > atol`
# filter), has a gate that is fixed while `p` is. The call then folds only the
# entries whose gate holds, over compacted copies of the per-entry columns its
# term reads, and `f` here refills those copies (and the compacted segments)
# whenever the primal of `p` moved since the last fill (`stamp`, `_pprimal`):
# the gate is tested against zero, which a dual number answers from its value,
# so a dual-valued `p` with the primal of the last fill keeps it, and one copy
# serves both value types. `fills` counts the refills. Bit-identical to
# folding every entry: a closed gate adds the `Float64` 0 to an accumulator
# seeded with +0.0, which leaves it unchanged (a sum seeded with +0.0 is never
# -0.0, and a dual number's partials pass through `+ 0.0` untouched).
mutable struct _ACMask{F}
    f::F
    stamp::Any
    fills::Int
end

# Interning tables for the structural numbers that find a repeated sub-tree
# ("A repeated sub-tree computed once", below): a key tuple (by the value
# numbering `_vn!` of access_kernel.jl), an object by identity, a payload by its
# contents, and each node's number under each environment of loop binders it
# was keyed in.
# Content numbers of constant-array buffers: equal contents, equal numbers.
# A build gives each const array one `_ConstGatherArray` (`_const_gather_payload`),
# but a gather made outside a build, or under another registry name, holds its
# own `vec` of the source array aliasing the same buffer, so a buffer is looked
# up by its address and length first and its contents hashed once, not once per
# payload.
# The table holds each buffer it has seen, so no address is reused under it.
struct _FlatContentIds
    bufs::Dict{Tuple{UInt, Int}, Tuple{Vector{Float64}, Int}}
    ids::Dict{_VNKey, Int}
end
_FlatContentIds() = _FlatContentIds(
    Dict{Tuple{UInt, Int}, Tuple{Vector{Float64}, Int}}(), Dict{_VNKey, Int}()
)

function _flat_content_id!(t::_FlatContentIds, flat::Vector{Float64})
    at = (UInt(pointer(flat)), length(flat))
    got = get(t.bufs, at, nothing)
    got === nothing || return got[2]
    id = _vn!(t.ids, reinterpret(UInt64, flat))
    t.bufs[at] = (flat, id)
    return id
end

struct _CGShareKeys
    ids::Dict{_VNKey, Int}
    objs::IdDict{Any, Int}
    pays::IdDict{Any, Int}
    memo::Dict{Tuple, _NodeMap{Int}}
    flats::_FlatContentIds
end
_CGShareKeys() = _CGShareKeys(
    Dict{_VNKey, Int}(), IdDict{Any, Int}(), IdDict{Any, Int}(), Dict{Tuple, _NodeMap{Int}}(),
    _FlatContentIds()
)

# Emission context for a scalar spine. `loops` maps a loop counter `Ref` — the
# object an `_NK_LOOPVAR` leaf carries and the nest's odometer or fold drives —
# to the generated local holding that counter's current value. Keyed by identity,
# because that is how the walker resolves it: the leaf and its loop share one
# `Ref`, and two loops over the same index name in different equations are
# different objects.
# `spans` holds, for the counters whose values the build knows, the least and
# greatest value they take, so a gather the counter subscripts directly can
# drop a range test that cannot fail.
# `nest`, inside the whole-array nest, is its output geometry and the cell
# ordinal's local, `(refs, los, steps, lens, cv)`: what a ragged loop in the term
# needs to lay its rows out per cell (`_ac_ragged_entries`). Its `percell` is
# set while a fold is emitted by rows (`_cg_row_fold`).
struct _CGScalarCtx
    loops::IdDict{Any, Symbol}
    entry::Any      # `nothing`, or the TABLE fold's `_ACEntries` while its term is emitted
    spans::IdDict{Any, Tuple{Int, Int}}
    nest::Any
    share::_CGShareKeys   # structural numbers of the emission's nodes ("A repeated sub-tree")
end
_CGScalarCtx(loops, entry, spans, nest) = _CGScalarCtx(loops, entry, spans, nest, _CGShareKeys())
_CGScalarCtx(loops, entry, spans) = _CGScalarCtx(loops, entry, spans, nothing)
_CGScalarCtx(loops, entry) = _CGScalarCtx(loops, entry, IdDict{Any, Tuple{Int, Int}}())
_CGScalarCtx() = _CGScalarCtx(IdDict{Any, Symbol}(), nothing)

# A gather subscript that is a loop counter itself: the counter's local, an
# `Int` already (the walker's `round(Int, T(counter))` is that integer), and
# its span when the build knows it; `nothing` for any other subscript.
function _cg_counter_subscript(kc, c::_Node)
    (kc isa _CGScalarCtx && c.kind === _NK_LOOPVAR) || return nothing
    s = get(kc.loops, c.payload, nothing)
    s === nothing && return nothing
    return (s, get(kc.spans, c.payload, nothing))
end

# Whether a slot table is one ascending run (`tbl[k] == tbl[1] + k - 1`): a
# state array laid out as one column-major block, whose slot is then its first
# slot plus the offset, with no table load.
_cg_slot_run(tbl::AbstractVector{Int}) =
    !isempty(tbl) && all(k -> @inbounds(tbl[k]) == @inbounds(tbl[1]) + k - 1, eachindex(tbl))

# ---- Scalar spine node → expression (mirrors `_eval_node`) ------------------
function _cg_emit(ctx::_CGFunction, kc::_CGScalarCtx, nd::_Node)
    _cg_budget!(ctx)
    # A subtree a ragged loop computed once ahead of its row (`_cg_ragged_loop`).
    hoisted = get(kc.loops, nd, nothing)
    hoisted === nothing || return hoisted
    k = nd.kind
    if k === _NK_LITERAL
        return nd.literal
    elseif k === _NK_STATE
        return _cg_uread(
            _cg_slot_side(ctx.space.nst, nd.idx, nd.idx),
            _cg_geo!(ctx, nd.idx, (nd, :idx))
        )
    elseif k === _NK_PARAM
        return :(_read_param(p, $(QuoteNode(nd.sym)), $(nd.idx)))
    elseif k === _NK_TIME
        return :t
    elseif k === _NK_PARAM_GATHER
        # The aliased flat buffer at a build-fixed offset, as the walker's arm
        # reads it; the tab container is `Vector{Float64}`, so the element type
        # is concrete without the walker's type assert.
        buf = _cg_tab!(ctx, nd.payload::_GatherBuffer)
        return :($buf[$(_cg_geo!(ctx, nd.idx, (nd, :idx)))])
    elseif k === _NK_CONST_GATHER || k === _NK_LIVE_GATHER
        return _cg_const_gather(ctx, kc, nd)
    elseif k === _NK_STATE_GATHER
        return _cg_state_gather(ctx, kc, nd)
    elseif k === _NK_RECUR_GATHER
        return _cg_recur_gather(ctx, kc, nd)
    elseif k === _NK_LOOPVAR
        s = get(kc.loops, nd.payload, nothing)
        s === nothing && _decline(:loopvar_out_of_scope)
        # A contracted or output index is an integer, read as the `Float64`
        # the per-cell build's literal for it is: under a `Dual` value type a
        # counter converted to the value type would take arithmetic on it
        # through the dual rules (a division by `1 + 0.1i` differentiates as
        # a quotient of duals) and round its partials differently.
        return :(Float64($s))
    elseif k === _NK_CONTRACTION
        # Seeded sequential ⊕-fold in child order, `_eval_contraction` arm for
        # arm (the seed is the node's 0̄, a `Float64` there and here).
        ch = nd.children
        isempty(ch) && return nd.literal
        fnsym = _cg_oplus_fn(nd.op)
        exprs = Any[nd.literal]
        for c in ch
            push!(exprs, _cg_emit(ctx, kc, c))
        end
        return _cg_foldl(ctx, fnsym, exprs)
    elseif k === _NK_RAGGED_LOOP
        return _cg_ragged_loop(ctx, kc, nd)
    elseif k === _NK_CALL
        return _cg_emit_call(ctx, kc, nd)
    elseif k === _NK_CACHED
        # The scalar prelude's CSE scratch. A contraction body is compiled with
        # `memo=nothing` and never goes through `_cse_compile_scalar`, so this
        # cannot appear; declining by name keeps it from being emitted as
        # a silently wrong read if it ever can.
        _decline(:cached_scalar_slot)
    elseif k === _NK_CONTRACTION_LOOP
        return _cg_nest_contraction_loop(ctx, kc, nd)
    elseif k === _NK_OP
        return _cg_emit_op(ctx, kc, nd)
    end
    return _decline(:unknown_kind, string(k))
end

# `_NK_RAGGED_LOOP`, `_eval_ragged_loop` term for term: the terms folded left
# to right into the `Float64` 0̄ (the node's literal, which is also an empty
# row's value). The seed is a `Float64`, so under a `Dual` value type the first
# term's partials pass through `0̄ ⊕ term` untouched.
#
# Inside the whole-array nest, with bounds that read only the cell (its output
# counters and build constants), the rows are laid out at build as entries, the
# TABLE fold's CSR form (`_ac_ragged_entries`): cell `c` folds entries
# `seg[c]:seg[c+1]-1`, and a gather whose subscripts are fixed per entry reads
# a per-entry column. Elsewhere the bounds are evaluated per call.
#
# A subtree of the body that does not read the row's counter (`u[i]`, a
# parameter, `area[i]`) is computed once per non-empty row, ahead of the loop
# (`_ragged_hoists`): the same value every term would compute.
function _cg_ragged_loop(ctx::_CGFunction, kc::_CGScalarCtx, nd::_Node)
    spec = nd.payload::_RaggedLoop
    ch = nd.children
    haskey(kc.loops, spec.ref) && _decline(:loop_reentered, "a ragged loop")
    fnsym = _cg_oplus_fn(nd.op)
    _is_numeric_reducer(nd.op) || _decline(:unsupported_op, "⊕ = $(nd.op)")
    seed = nd.literal
    kv = _cg_name(ctx, "rk")
    acc = _cg_name(ctx, "racc")
    en = _ac_ragged_entries(ctx, kc, nd)
    # The row's bounds, its emptiness test, its iteration and the counter's
    # binding per term.
    if en !== nothing
        s0 = _cg_name(ctx, "rs0")
        s1 = _cg_name(ctx, "rs1")
        segv = _ac_entry_local(ctx, en.fold.seg)
        kcolv = _ac_entry_local(ctx, en.fold.cols[1])
        cv = kc.nest.cv
        bounds = (:($s0 = $segv[$cv]), :($s1 = $segv[$cv + 1] - 1))
        empty = :($s1 < $s0)
        iter = :($(en.ev) = $s0:$s1)
        bind = :(local $kv = $kcolv[$(en.ev)])
        tkc = _CGScalarCtx(kc.loops, en, kc.spans, kc.nest, kc.share)
    else
        lo = _cg_name(ctx, "rlo")
        hi = _cg_name(ctx, "rhi")
        lox = _cg_emit(ctx, kc, ch[2])
        hix = _cg_emit(ctx, kc, ch[3])
        st = _cg_geo!(ctx, spec.step, (spec, :step), true)
        bounds = (:($lo = round(Int, $lox)), :($hi = round(Int, $hix)))
        empty = :(isempty($lo:$st:$hi))
        iter = :($kv = $lo:$st:$hi)
        bind = nothing
        tkc = kc
    end
    hoists = _ragged_hoists(ch[1], spec.ref)
    pre = Any[]
    for h in hoists
        hv = _cg_name(ctx, "rh")
        push!(pre, :(local $hv = $(_cg_emit(ctx, kc, h))))
        kc.loops[h] = hv
    end
    kc.loops[spec.ref] = kv
    term = try
        _cg_emit_region(ctx, tkc, ch[1])
    finally
        delete!(kc.loops, spec.ref)
        foreach(h -> delete!(kc.loops, h), hoists)
    end
    return quote
        let
            local $(bounds[1])
            local $(bounds[2])
            if $empty
                $(nd.literal)
            else
                $(pre...)
                local $acc = $seed
                $(Expr(:for, iter, Expr(:block, bind, :($acc = $fnsym($acc, $term)))))
                $acc
            end
        end
    end
end

# The subtrees of a ragged loop's body to compute once per row: the largest
# ones that read no counter `ref` and are not a literal or a bare counter,
# reached through operands every term evaluates. An `ifelse` branch and an
# `and` / `or` operand past the first are evaluated lazily, so nothing under
# them is lifted (the row would evaluate what a term might not).
function _ragged_hoists(body::_Node, ref)
    out = _Node[]
    reads = IdDict{_Node, Bool}()
    _ragged_hoists!(out, body, ref, reads)
    return out
end
function _reads_ref(nd::_Node, ref, memo::IdDict{_Node, Bool})
    got = get(memo, nd, nothing)
    got === nothing || return got
    r = (nd.kind === _NK_LOOPVAR && nd.payload === ref) ||
        (nd.kind === _NK_RAGGED_LOOP && (nd.payload::_RaggedLoop).ref === ref) ||
        _anyof(c -> _reads_ref(c, ref, memo), nd.children)
    memo[nd] = r
    return r
end
function _ragged_hoists!(out::Vector{_Node}, nd::_Node, ref, memo::IdDict{_Node, Bool})
    if !_reads_ref(nd, ref, memo)
        (nd.kind === _NK_LITERAL || nd.kind === _NK_LOOPVAR || nd.kind === _NK_TIME) ||
            any(x -> x === nd, out) || push!(out, nd)
        return out
    end
    for (j, c) in enumerate(nd.children)
        nd.kind === _NK_OP && _op_arg_conditional(nd.op, j) && break
        _ragged_hoists!(out, c, ref, memo)
    end
    return out
end

# ---- A repeated sub-tree computed once -----------------------------------------
# An expression can hold one sub-tree several times over: a template has no
# let-binding, so a bracket index `min(max(Σ_k ifelse(a[k] <= x, 1, 0), 1), n-1)`
# is written out at each of its uses, and an observed spliced into its readers
# brings its whole body to each of them. The Julia compiler merges some
# repeated straight-line arithmetic on its own, but not a loop, a call it
# cannot prove pure (`sin`), or a branch: each copy would run. So within one
# REGION — a sub-tree evaluated as one piece, with each LAZY operand (an
# `ifelse` branch, an `and` / `or` operand past the first, a gather subscript
# past the first: `_cg_lazy_operand`) and each loop body a region of its own —
# a sub-tree that is not a leaf and occurs at least twice, at least once
# outside a lazy operand, is computed once at the region's start into a local
# and read at every occurrence, the lazy ones included.
#
# Bit-identical by construction: every node of the spine is pure, so each
# occurrence computes the same value from the same inputs, and the one
# evaluation is one the region performs anyway (an occurrence outside the lazy
# operands is evaluated whenever the region is). Only which copy runs, and how
# often, changes; no arithmetic is reordered. A sub-tree whose occurrences all
# sit under lazy operands is left to the regions those operands open.
#
# Two sub-trees are the same when their structure is: kind, operator and
# literal bits node for node, the same state slots, parameters and build
# constants (a constant array by its contents, a live buffer by identity), and
# loop counters bound at the same depth inside them. What a node of a
# class-emitted scalar unit reads per member is its HOLE (`_CGUnitCtx.holes`),
# so there a literal or a state read is the same only when its hole expression
# is. A node kind with no structural key here (a ragged loop, a recurrence
# read, a cached slot) is never shared, and nothing under it
# is looked at. Plan field `share_subtrees`; off, every occurrence is emitted
# where it stands.

# Emit `nd` as a region of its own. Emission contexts without a scalar spine
# emit it as it stands.
_cg_emit_region(ctx::_CGFunction, kc, nd::_Node) = _cg_emit(ctx, kc, nd)
_cg_emit_region(ctx::_CGFunction, kc::_CGScalarCtx, nd::_Node) = _cg_emit_shared(ctx, kc, nd)

function _cg_emit_shared(ctx::_CGFunction, kc, nd::_Node)
    groups = _compiler_plan_now().share_subtrees ? _cg_share_groups(kc, nd) : nothing
    groups === nothing && return _cg_emit(ctx, kc, nd)
    pre = Any[]
    bound = _Node[]
    body = try
        for grp in groups
            hv = _cg_name(ctx, "sh")
            push!(pre, :(local $hv = $(_cg_emit(ctx, kc, grp[1]))))
            for n in grp
                kc.loops[n] = hv
                push!(bound, n)
            end
            _tally_cascade!(:share_subtrees)
        end
        _cg_emit(ctx, kc, nd)
    finally
        foreach(n -> delete!(kc.loops, n), bound)
    end
    return quote
        let
            $(pre...)
            $body
        end
    end
end

_cg_share_id!(K::_CGShareKeys, key) = _vn!(K.ids, key)
_cg_share_obj!(K::_CGShareKeys, o) = get!(K.objs, o, length(K.objs) + 1)

# A payload whose CONTENTS fix what the node reads, numbered by those contents.
function _cg_share_pay!(K::_CGShareKeys, pl)
    got = get(K.pays, pl, 0)
    got == 0 || return got
    key = if pl isa _ConstGatherArray
        (:cga, _flat_content_id!(K.flats, pl.flat), pl.strides, pl.dims, pl.boundary, pl.name)
    elseif pl isa _StateGather
        (:sg, pl.slot_flat, pl.run_base, pl.strides, pl.lo, pl.hi, pl.len)
    else
        (:obj, _cg_share_obj!(K, pl))
    end
    return K.pays[pl] = _cg_share_id!(K, key)
end

# What a leaf (or the node's own payload) contributes to its key, or `nothing`
# for a node that is never shared. The scalar spine's version; the scalar
# unit's is in scalar_codegen.jl.
function _cg_share_leaf(K::_CGShareKeys, kc::_CGScalarCtx, nd::_Node)
    k = nd.kind
    (k === _NK_LITERAL || k === _NK_STATE || k === _NK_PARAM || k === _NK_TIME) &&
        return 0
    k === _NK_PARAM_GATHER && return _cg_share_obj!(K, nd.payload)
    return _cg_share_inner(K, nd)
end

# The kinds both emitters key the same way.
function _cg_share_inner(K::_CGShareKeys, nd::_Node)
    k = nd.kind
    if k === _NK_CONST_GATHER || k === _NK_STATE_GATHER
        return _cg_share_pay!(K, nd.payload)
    elseif k === _NK_LIVE_GATHER
        return (_cg_share_obj!(K, (nd.payload::_ConstGatherArray).flat), _cg_share_pay!(K, nd.payload))
    elseif k === _NK_OP
        return nd.payload !== nothing ? nothing : 0
    elseif k === _NK_CONTRACTION
        return 0
    elseif k === _NK_CALL
        # A template call: the same target over the same arguments.
        return _cg_share_obj!(K, nd.payload)
    end
    return nothing
end

# The structural number of `nd`. `env` holds the loop counters bound between
# the region and `nd`, innermost last; a counter is keyed by how many binders
# out it is bound, or by identity when it is bound outside the region. So a
# node's number depends on the node and on `env` alone: it is memoized by
# identity per environment (`memo`, `K.memo`) for the whole emission, and a
# sub-tree shared by reference is keyed once per environment it is reached in,
# never once per path.
function _cg_share_key!(
        K::_CGShareKeys, kc, nd::_Node, env::Vector{Any},
        memo::_NodeMap{Int} = _cg_share_memo(K, env)
    )
    got = get(memo, nd, 0)
    got == 0 || return got
    k = nd.kind
    key = if k === _NK_LOOPVAR
        d = findlast(r -> r === nd.payload, env)
        d === nothing ? (k, :free, _cg_share_obj!(K, nd.payload)) : (k, :at, length(env) - d)
    elseif k === _NK_CONTRACTION_LOOP
        spec = nd.payload::_ContractLoop
        push!(env, spec.ref)
        b = try
            _cg_share_key!(K, kc, nd.children[1], env)
        finally
            pop!(env)
        end
        (k, nd.op, reinterpret(UInt64, nd.literal), spec.lo, spec.step, spec.hi, b)
    else
        leaf = _cg_share_leaf(K, kc, nd)
        if leaf === nothing
            (:unique, _cg_share_obj!(K, nd))
        else
            ch = Int[_cg_share_key!(K, kc, c, env, memo) for c in nd.children]
            (k, nd.op, nd.sym, nd.idx, reinterpret(UInt64, nd.literal), leaf, ch)
        end
    end
    return memo[nd] = _cg_share_id!(K, key)
end
_cg_share_memo(K::_CGShareKeys, env::Vector{Any}) =
    get!(() -> _NodeMap{Int}(), K.memo, Tuple(env))

# Whether operand `j` of `nd` is evaluated only on some evaluations of `nd`:
# the walker's short circuits (`_cse_arg_conditional`: an `ifelse` branch, an
# `and` / `or` operand past the first), and a gather's subscripts past the
# first — a state gather evaluates none past the first that is out of its axis
# (`_eval_state_gather`, `_cg_state_gather_dim`), a const or live gather none
# past one whose boundary policy throws (`_const_gather_sub`).
@inline function _cg_lazy_operand(nd::_Node, j::Int)
    k = nd.kind
    k === _NK_OP && return _cse_arg_conditional(nd.op, j)
    return j >= 2 && (
        k === _NK_STATE_GATHER || k === _NK_CONST_GATHER || k === _NK_LIVE_GATHER ||
            k === _NK_ARG_GATHER
    )
end

# A node never worth a local of its own.
@inline _cg_share_leafkind(nd::_Node) =
    nd.kind === _NK_LITERAL || nd.kind === _NK_STATE || nd.kind === _NK_PARAM ||
    nd.kind === _NK_TIME || nd.kind === _NK_LOOPVAR || nd.kind === _NK_PARAM_GATHER ||
    nd.kind === _NK_ARG

# The region's nodes the walk does not descend through: a loop body, a node
# with no structural key, and a node an enclosing region already bound.
_cg_share_opaque(kc, nd::_Node) =
    haskey(kc.loops, nd) || nd.kind === _NK_CONTRACTION_LOOP ||
    nd.kind === _NK_RAGGED_LOOP || nd.kind === _NK_RECUR_GATHER ||
    nd.kind === _NK_CACHED

const _CG_NO_KIDS = _Node[]

# The sub-trees of the region rooted at `root` to compute once: groups of
# structurally equal nodes, in dependency order (a group's nodes hold only
# groups listed before it), or `nothing` when there are none. The region's
# unique nodes and their path multiplicities — every occurrence, and those
# outside lazy operands — come from the shared DAG walks (dag.jl).
function _cg_share_groups(kc, root::_Node)
    kids = n -> _cg_share_opaque(kc, n) ? _CG_NO_KIDS : n.children
    order, pos = _dag_postorder(root, kids, _dag_every)
    P = length(order)
    P > 2 || return nothing
    total, strict = _dag_path_counts(order, pos, kids, _dag_every, _cg_lazy_operand)
    K = kc.share
    env = Any[]
    memo = _cg_share_memo(K, env)
    byid = Dict{Int, Vector{Int}}()
    for i in 1:(P - 1)
        n = order[i]
        (_cg_share_leafkind(n) || haskey(kc.loops, n)) && continue
        id = _cg_share_key!(K, kc, n, env, memo)
        push!(get!(() -> Int[], byid, id), i)
    end
    groups = Vector{_Node}[]
    firsts = Int[]
    for (_, is) in byid
        sum(i -> total[i], is) >= 2 && sum(i -> strict[i], is) >= 1 || continue
        push!(groups, _Node[order[i] for i in is])
        push!(firsts, minimum(is))
    end
    isempty(groups) && return nothing
    return groups[sortperm(firsts)]
end

# A ragged loop's rows as TABLE entries over the nest's cells: `_ACEntries`
# whose fold holds the row starts `seg` and the contracted counter's value at
# each entry. `nothing` (the per-call form) outside the nest, inside a TABLE
# fold's term, when a bound reads anything but the cell's output counters and
# build constants, or when a bound does not evaluate at some cell (the call
# then evaluates it, and raises its error, only where it is reached).
function _ac_ragged_entries(ctx::_CGFunction, kc::_CGScalarCtx, nd::_Node)
    (kc.nest === nothing || kc.entry !== nothing) && return nothing
    nest = kc.nest
    spec = nd.payload::_RaggedLoop
    lo_n, hi_n = nd.children[2], nd.children[3]
    (_ac_cell_only(lo_n, nest.refs) && _ac_cell_only(hi_n, nest.refs)) || return nothing
    ncells = _dynamic(l -> prod(l; init = 1), nest.lens)::Int
    seg = Vector{Int}(undef, ncells + 1)
    kcol = Int[]
    seg[1] = 1
    ord = zeros(Int, length(nest.refs))
    saved = Int[r[] for r in nest.refs]
    try
        for c in 1:ncells
            for d in eachindex(nest.refs)
                nest.refs[d][] = nest.los[d] + ord[d] * nest.steps[d]
            end
            lo = round(Int, _eval_node(lo_n, Float64[], NamedTuple(), 0.0, Float64))
            hi = round(Int, _eval_node(hi_n, Float64[], NamedTuple(), 0.0, Float64))
            append!(kcol, lo:spec.step:hi)
            seg[c + 1] = length(kcol) + 1
            for d in eachindex(ord)
                ord[d] += 1
                ord[d] < nest.lens[d] && break
                ord[d] = 0
            end
        end
    catch err
        (err isa EarthSciASTError || err isa InexactError) || rethrow()
        return nothing
    finally
        for d in eachindex(nest.refs)
            nest.refs[d][] = saved[d]
        end
    end
    fold = _ACFold(Base.RefValue{Int}[spec.ref], nd.op, nd.literal, seg, Vector{Int}[kcol])
    return _ACEntries(
        _cg_name(ctx, "rent"), fold, nest.refs, nest.los, nest.steps,
        nest.lens, IdDict{Any, Vector{Int}}()
    )
end

# Whether a node reads only literals, build-constant arrays and the given loop
# counters, so its value at each cell is the build's to know.
_ac_cell_only(nd::_Node, refs) = _node_reads_only(nd; refs = refs)

"""
    _node_reads_only(nd; params = false, refs = nothing) -> Bool

Whether compiled node `nd` reads only build-time values and loop counters:
literals, `const` gathers and plain operators over them, loop counters (only
those whose `Ref` is in `refs`, when it is given), and with `params` the
parameters. Each distinct node is visited once.
"""
function _node_reads_only(nd::_Node; params::Bool = false, refs = nothing)
    seen = _NodeIdMap{Nothing}()
    ok(n::_Node) = begin
        haskey(seen, n) && return true
        k = n.kind
        good = if k === _NK_LOOPVAR
            refs === nothing || any(r -> r === n.payload, refs)
        elseif k === _NK_LITERAL || k === _NK_CONST_GATHER || k === _NK_OP ||
                (params && k === _NK_PARAM)
            _allof(ok, n.children)
        else
            false
        end
        good && (seen[n] = nothing)
        good
    end
    return ok(nd)
end

_cg_oplus_fn(op::Symbol) = _reducer_fnsym(op)

# `_NK_CONTRACTION_LOOP` as a counted loop, `_eval_contraction_loop` step for
# step, for every emitter that writes one (the nest's term below, the scalar
# codegen tier's units). The accumulator starts at the node's `Float64` seed as
# it is, not converted to the value type, and each step is `acc = acc ⊕ term`
# with the counter bound for the term's loop-var leaves. The seed is 0̄, as the
# unroll's is (`_combine_with_reducer`, esm-spec §4.3.1), and under a `Dual`
# value type the first term's partials pass through `0̄ ⊕ term` untouched, as
# they do through the unroll's leading `Float64` 0̄. `lo`, `st` and `hi` are
# the range's bounds as the caller emits them; `span`, when given, is the
# counter's least and greatest value, which lets a gather the counter
# subscripts drop its range test.
function _cg_contraction_loop(ctx::_CGFunction, kc, nd::_Node, lo, st, hi; span = nothing)
    spec = nd.payload::_ContractLoop
    haskey(kc.loops, spec.ref) && _decline(:loop_reentered, "a contraction loop")
    if _compiler_plan_now().count_fold
        cnt = _cg_count_loop(ctx, kc, nd, lo, st, hi, span)
        cnt === nothing || (_pass_fired!("count_fold"); return cnt)
    end
    fnsym = _cg_oplus_fn(nd.op)
    kv = _cg_name(ctx, "lk")
    acc = _cg_name(ctx, "lacc")
    kc.loops[spec.ref] = kv
    span === nothing || (kc.spans[spec.ref] = span)
    term = try
        _cg_emit_region(ctx, kc, nd.children[1])
    finally
        delete!(kc.loops, spec.ref)
        span === nothing || delete!(kc.spans, spec.ref)
    end
    return quote
        let
            local $acc = $(nd.literal)
            for $kv in $lo:$st:$hi
                $acc = $fnsym($acc, $term)
            end
            $acc
        end
    end
end

# ---- The indicator sum as a count ---------------------------------------------
# A `+` loop seeded from +0.0 over ONE contracted index whose body is exactly
#
#     ifelse(a(k) REL x, 1, 0)      or its mirror      ifelse(x REL' a(k), 1, 0)
#
# with REL one of `<= < >= >`, `a` the side that reads the counter and `x` the
# side that does not, is the number of `k` with `a(k) REL x`: the bracket of a
# table interpolation written in the format's own operators. With the branch
# values swapped, `ifelse(a(k) REL x, 0, 1)`, it is the number of `k` where the
# comparison fails (a NaN on either side fails it): the range's length less
# that count, the search form of `searchsorted`. Every term is
# exactly 0.0 or 1.0 and every partial sum an integer far below 2^53, so the
# fold is exact and ANY algorithm computing that count has its bits, for any
# content of `a` (unsorted, NaN, ±0.0) and any `x` (a NaN matches nothing). It
# is emitted as an integer count, `x` evaluated once (it is pure, and the range
# is non-empty, so the fold evaluates it too). When `a` is a 1-D constant array
# read at the counter itself, its entries over the range are copied at build,
# NaNs set aside (a NaN entry satisfies no comparison) and the rest sorted
# unless they already ascend. Over ascending entries those satisfying `a <= x`
# or `a < x` are a prefix and those satisfying `a >= x` or `a > x` a suffix,
# whatever `x` is (-0.0 and +0.0 compare equal, so their order among themselves
# does not matter), and the count is a binary search with the comparison itself
# for that prefix's or suffix's length; the swapped-branch count is the range's
# length less it. Otherwise each entry is compared, as the fold does.
#
# The match is on this one algebraic shape, never on where it came from. Any
# other seed, ⊕, body, branch literals or comparison is the ordinary fold.
# `nothing` declines to it.
const _COUNT_MIRROR = Dict{Symbol, Symbol}(:<= => :>=, :< => :>, :>= => :<=, :> => :<)

function _cg_count_loop(ctx::_CGFunction, kc, nd::_Node, lo, st, hi, span)
    spec = nd.payload::_ContractLoop
    (nd.op === :+ && nd.literal === 0.0 && length(nd.children) == 1) || return nothing
    isempty(spec.lo:spec.step:spec.hi) && return nothing
    body = nd.children[1]
    (body.kind === _NK_OP && body.op === :ifelse && length(body.children) == 3) ||
        return nothing
    cond, yes, no = body.children
    (yes.kind === _NK_LITERAL && no.kind === _NK_LITERAL) || return nothing
    (cond.kind === _NK_OP && length(cond.children) == 2) || return nothing
    haskey(_COUNT_MIRROR, cond.op) || return nothing
    l, r = cond.children
    lk, rk = _reads_counter(l, spec.ref), _reads_counter(r, spec.ref)
    lk == rk && return nothing
    # `rel` is the relation with the counted side on the left: `a rel x`.
    a, x, rel = lk ? (l, r, cond.op) : (r, l, _COUNT_MIRROR[cond.op])
    # The branch values as the fold would emit them: under the scalar tier a
    # literal is a hole, baked only when every member of the class agrees.
    yv, nv = _cg_emit(ctx, kc, yes), _cg_emit(ctx, kc, no)
    # `neg`: the count of `k` where the comparison fails.
    neg = if yv === 1.0 && nv === 0.0
        false
    elseif yv === 0.0 && nv === 1.0
        true
    else
        return nothing
    end
    cmp = _op_fnsym(_OP_SYM_INDEX[cond.op])
    xv = _cg_name(ctx, "cx")
    cv = _cg_name(ctx, "cn")
    xe = _cg_emit(ctx, kc, x)
    # The comparison with the operands in the order the document wrote them.
    test(av) = lk ? Expr(:call, cmp, av, xv) : Expr(:call, cmp, xv, av)
    # The per-entry count, `x` already in `xv`.
    function linear_count()
        kv = _cg_name(ctx, "lk")
        kc.loops[spec.ref] = kv
        span === nothing || (kc.spans[spec.ref] = span)
        ae = try
            _cg_emit(ctx, kc, a)
        finally
            delete!(kc.loops, spec.ref)
            span === nothing || delete!(kc.spans, spec.ref)
        end
        return quote
            let
                local $cv = 0
                for $kv in $lo:$st:$hi
                    $cv += $(test(:(_value($ae)))) ? $(neg ? 0 : 1) : $(neg ? 1 : 0)
                end
                Float64($cv)
            end
        end
    end
    if kc isa _CGCallCtx
        r = _cg_count_runtime(ctx, kc, a, spec, test, neg, rel, xv, xe, linear_count)
        r === nothing || return r
    end
    found = _cg_count_axis(ctx, kc, a, spec)
    if found !== nothing
        tab, ascending = found
        nrng = length(spec.lo:spec.step:spec.hi)
        tv = _cg_name(ctx, "ct")
        hv = _cg_name(ctx, "ch")
        mv = _cg_name(ctx, "cm")
        search = if rel === :<= || rel === :<
            # The largest `m` with `axis[m] rel x`: the predicate holds on a
            # prefix of an ascending axis, so the search keeps `axis[cn] rel x`
            # (or `cn == 0`) and `!(axis[ch + 1] rel x)` (or `ch == n`).
            quote
                local $cv = 0
                local $hv = length($tv)
                while $cv < $hv
                    local $mv = ($cv + $hv + 1) >>> 1
                    if $(test(:($tv[$mv])))
                        $cv = $mv
                    else
                        $hv = $mv - 1
                    end
                end
                Float64($(neg ? :($nrng - $cv) : cv))
            end
        else
            # The smallest `m` with `axis[m] rel x`: the predicate holds on a
            # suffix, so the search keeps `axis[ch] rel x` (or `ch == n + 1`)
            # and `!(axis[cn - 1] rel x)` (or `cn == 1`); the count is the
            # suffix's length.
            quote
                local $cv = 1
                local $hv = length($tv) + 1
                while $cv < $hv
                    local $mv = ($cv + $hv) >>> 1
                    if $(test(:($tv[$mv])))
                        $hv = $mv
                    else
                        $cv = $mv + 1
                    end
                end
                Float64($(neg ? :($nrng - (length($tv) + 1 - $cv)) : :(length($tv) + 1 - $cv)))
            end
        end
        _tally_cascade!(ascending ? :count_fold_search : :count_fold_sorted)
        return quote
            let
                local $xv = _value($xe)
                local $tv = $tab
                $search
            end
        end
    end
    _tally_cascade!(:count_fold_linear)
    return quote
        let
            local $xv = _value($xe)
            $(linear_count())
        end
    end
end

# The counted axis as an emitted table read, and whether it ascends, or
# `nothing` (`_count_const_axis`). The scalar tier's class emission has its
# own method, for an array that differs between members.
function _cg_count_axis(ctx::_CGFunction, kc, a::_Node, spec::_ContractLoop)
    f = _count_const_axis(a, spec)
    f === nothing && return nothing
    return (_cg_tab!(ctx, f[1]), f[2])
end

# A constant gather's array as the emitted code reads it.
_cg_cga(ctx::_CGFunction, kc, cg) = _cg_tab!(ctx, cg)

# Whether a subtree reads the loop counter `ref`.
_reads_counter(n::_Node, ref) =
    (n.kind === _NK_LOOPVAR && n.payload === ref) ||
    _anyof(c -> _reads_counter(c, ref), n.children)

# The entries a counted loop's body reads from `a` over the whole range, when
# `a` is a 1-D constant array read at the counter itself, as `(table,
# ascending)`: the entries as they are when they ascend (`a[k] <= a[k+1]`,
# which no NaN satisfies; `ascending` true), else their non-NaN entries sorted;
# `nothing` for any other `a`. Each entry is the one the run-time gather
# reads, through the same boundary policy; a subscript that policy refuses
# keeps the loop, which raises it at run time as the fold does.
function _count_const_axis(a::_Node, spec::_ContractLoop, cg = a.payload)
    (a.kind === _NK_CONST_GATHER && length(a.children) == 1) || return nothing
    s = a.children[1]
    (s.kind === _NK_LOOPVAR && s.payload === spec.ref) || return nothing
    return _count_const_axis_of(cg::_ConstGatherArray, spec.lo:spec.step:spec.hi)
end
function _count_const_axis_of(cg::_ConstGatherArray, rng)
    length(cg.dims) == 1 || return nothing
    vals = Vector{Float64}(undef, length(rng))
    for (i, k) in enumerate(rng)
        (1 <= k <= cg.dims[1]) ||
            (cg.dims[1] >= 1 && (cg.boundary[1] === :periodic || cg.boundary[1] === :clamp)) ||
            return nothing
        vals[i] = cg.flat[_const_gather_sub(cg, 1, k)]
    end
    for i in 1:(length(vals) - 1)
        vals[i] <= vals[i + 1] && continue
        return (sort!(filter!(!isnan, vals)), false)
    end
    return (vals, true)
end

# A scalar reduction nested in a nest's term (`_ResolveCtx.nest_loops`). Its bounds
# are build-time integers read through the geometry tables, and its counter's
# span is known.
function _cg_nest_contraction_loop(ctx::_CGFunction, kc::_CGScalarCtx, nd::_Node)
    spec = nd.payload::_ContractLoop
    rng = spec.lo:spec.step:spec.hi
    isempty(rng) && return nd.literal
    lo = _cg_geo!(ctx, spec.lo, (spec, :lo))
    st = _cg_geo!(ctx, spec.step, (spec, :step), true)
    hi = _cg_geo!(ctx, spec.hi, (spec, :hi))
    return _cg_contraction_loop(
        ctx, kc, nd, lo, st, hi;
        span = extrema((first(rng), last(rng)))
    )
end

# The constant array `cg` and its flat buffer, as the emitted read of it names
# them. A nest reads both into locals once ahead of its loops: an element of a
# container is a reference the compiler checks at every read, and a read that
# can throw inside the loop over the cells keeps that loop scalar. A unit whose
# members have different arrays reads the member's own where it stands.
_cg_const_array(ctx::_CGFunction, kc, cg) = nothing
function _cg_const_array(ctx::_CGFunction, ::_CGScalarCtx, cg)
    A = _cg_tabh!(ctx, cg)
    key = (:flat, cg)
    flat = get(ctx.nest.memo, key, nothing)
    if flat === nothing
        flat = _cg_name(ctx, "fl")
        push!(ctx.nest.sink, :(local $flat = $A.flat))
        ctx.nest.memo[key] = flat
    end
    return A, flat
end

# `_NK_CONST_GATHER`: evaluate the subscripts in dimension order, resolve each on
# its own axis through the SAME `_const_gather_sub` the walker calls (so an
# out-of-range subscript takes the array's declared boundary policy, including
# its throw), linearize with the build-time strides, read the flat buffer. The
# `let` bindings are sequential, which is the walker's subscript order.
# `_NK_LIVE_GATHER` is the same read of a live buffer; under a TABLE fold its
# per-entry column holds the OFFSETS (fixed per entry), never the values, which
# the buffer supplies at each call.
function _cg_const_gather(ctx::_CGFunction, kc, nd::_Node)
    cg = nd.payload::_ConstGatherArray
    children = nd.children
    if kc isa _CGScalarCtx
        if nd.kind === _NK_LIVE_GATHER
            offs = _ac_live_gather_entries(kc, cg, children)
            offs === nothing || return :(
                $(_cg_tab!(ctx, cg.shadow === nothing ? cg.flat : cg.shadow))[$(_ac_entry_local(ctx, offs, kc.entry))[$((kc.entry::_ACEntries).ev)]]
            )
        else
            pre = _ac_const_gather_entries(kc, cg, children)
            pre === nothing ||
                return :($(_ac_entry_local(ctx, pre, kc.entry))[$((kc.entry::_ACEntries).ev)])
        end
    end
    held = _cg_const_array(ctx, kc, cg)
    cgv, flat = held === nothing ? (s = _cg_name(ctx, "cga"); (s, :($s.flat))) : held
    binds = held === nothing ? Any[:($cgv = $(_cg_cga(ctx, kc, cg)))] : Any[]
    off = Any[1]
    for d in eachindex(children)
        sd = _cg_name(ctx, "cgs")
        cs = _cg_counter_subscript(kc, children[d])
        # A subscript whose every value is an integer on the axis
        # (`_cg_int_span`) reads its element directly: `round` and the
        # boundary policy both return such a value unchanged.
        span = cs === nothing ? _cg_int_span(kc, children[d]) : cs[2]
        inside = span !== nothing && 1 <= span[1] && span[2] <= cg.dims[d]
        inside && _tally_cascade!(:gather_in_range)
        # A subscript past the first is evaluated only when the ones before it
        # did not throw: a region of its own (`_cg_lazy_operand`).
        sub = if cs === nothing
            se = d == 1 ? _cg_emit(ctx, kc, children[d]) : _cg_emit_region(ctx, kc, children[d])
            span !== nothing ? :(unsafe_trunc(Int, $se)) : :(_runtime_sub($se))
        else
            cs[1]
        end
        inside || (sub = _cg_percell_sub!(ctx, kc, nd, children[d], :(_const_gather_sub($cgv, $d, $sub))))
        push!(binds, :($sd = $sub))
        push!(off, :(($sd - 1) * $(_cg_geo!(ctx, cg.strides[d], (cg.strides, d), true))))
    end
    return Expr(
        :let, Expr(:block, binds...),
        Expr(:block, :($flat[$(_cg_foldl(ctx, :+, off))]))
    )
end

# The least and greatest value of a subscript that is an integer at every
# evaluation, or `nothing`. The grammar is closed over exact integers: integer
# literals, loop counters of known span, `+ - neg max min` and the branches of
# an `ifelse` over them, and a `+` fold seeded from an integer (unrolled, or a
# loop over a constant range, the comparison count among them) whose terms are
# such integers. Bounds are held to `_CG_SPAN_MAX`, far below 2^53, so every
# partial sum is exact and no NaN can arise.
# A literal counts only where the emission bakes it (`_cg_span_literal`): in
# the nest's scalar spine always, under the scalar tier's class emission only
# when every member of the class agrees on it.
const _CG_SPAN_MAX = 1 << 40
const _CG_CALL_SPAN_LIMIT = 256
const _CGCallSpanMemo = Dict{Tuple{_CallTarget, Tuple}, Union{Nothing, Tuple{Int, Int}}}

_cg_span_literal(kc, nd::_Node) = nothing
_cg_span_literal(kc::_CGScalarCtx, nd::_Node) = nd.literal
_cg_span_counter(kc, ref) = nothing
_cg_span_literal(kc::_CGCallCtx, nd::_Node) = nd.literal
_cg_span_counter(kc::_CGCallCtx, ref) =
    haskey(kc.loops, ref) ? get(kc.spans, ref, nothing) : nothing
_cg_span_counter(kc::_CGScalarCtx, ref) =
    haskey(kc.loops, ref) ? get(kc.spans, ref, nothing) : nothing
# A kernel's per-cell value that is a subscript: a constant whose table
# holds only integers (`_AK_CONST_BOX`), or the cell's own index on an axis
# of its box (`_AK_LOOP_IDX`). Both are the kernel's own unless tiles share
# code, where they are data of the tile.
_cg_span_access(kc, nd::_Node) = nothing
function _cg_span_access(kc::_CGKernCtx, nd::_Node)
    sb = kc.subst
    (sb !== nothing && haskey(sb, nd.idx)) && return nothing
    a = kc.K.acc[nd.idx]
    _range_shared_code(_range_spec_now()) && return nothing
    a.kind === _AK_CONST_BOX && return _cg_table_int_span(a.arr)
    if a.kind === _AK_LOOP_IDX
        # The box's own index along `dim` (`_cg_mi`): its range, or the 1 a
        # dimension past the box's rank reads.
        cs = kc.K.cells
        (_is_outs(cs) || _is_cellless(cs)) && return nothing
        d = a.dim
        d > length(cs.strides) && return (1, 1)
        r = cs.ranges[d]
        return isempty(r) ? nothing : (first(r), last(r))
    end
    return nothing
end
function _cg_table_int_span(arr)
    arr isa AbstractVector{Float64} || return nothing
    lo, hi = typemax(Int), typemin(Int)
    for v in arr
        (isinteger(v) && abs(v) <= _CG_SPAN_MAX) || return nothing
        lo = min(lo, Int(v)); hi = max(hi, Int(v))
    end
    return lo <= hi ? (lo, hi) : nothing
end

# A call's argument, when the range of the call's result is worked out at a
# site (`_NK_CALL` below): the integers that site passes there.
_cg_span_arg(kc, nd::_Node) = nothing
_cg_span_arg(kc::_CGCallCtx, nd::_Node) =
    1 <= nd.idx <= length(kc.argspans) ? kc.argspans[nd.idx] : nothing

function _cg_int_span(kc, nd::_Node, inner = nothing, calls = Ref{Union{Nothing, _CGCallSpanMemo}}(nothing))
    k = nd.kind
    sp = if k === _NK_LITERAL
        v = _cg_span_literal(kc, nd)
        v === nothing && return _cg_span_hole(kc, nd)
        (v isa Float64 && isinteger(v) && abs(v) <= _CG_SPAN_MAX) || return nothing
        (Int(v), Int(v))
    elseif k === _NK_LOOPVAR
        s = inner === nothing ? nothing : get(inner, nd.payload, nothing)
        s === nothing ? _cg_span_counter(kc, nd.payload) : s
    elseif k === _NK_ARG
        _cg_span_arg(kc, nd)
    elseif k === _NK_ACCESS
        _cg_span_access(kc, nd)
    elseif k === _NK_CALL
        # A call returning a subscript (a clamped neighbour index): its body's
        # range at the ranges of the arguments this site passes.
        site = nd.payload::_CallSite
        # A target's proof depends only on its argument spans. Share it
        # across call sites in this query, including unsuccessful proofs.
        memo = calls[]
        memo === nothing && (calls[] = memo = _CGCallSpanMemo())
        spans = Any[_cg_int_span(kc, c, inner, calls) for c in nd.children]
        all(isnothing, spans) && return nothing
        key = (site.target, Tuple(spans))
        cached = get(memo, key, missing)
        cached === missing || return cached
        # Reserve the entry before descending so active proofs also count.
        # A query past the limit leaves the gather's runtime checks in place.
        length(memo) < _CG_CALL_SPAN_LIMIT || return nothing
        memo[key] = nothing
        _count!(:cg_call_span)
        memo[key] = _cg_int_span(_CGCallCtx(Symbol[], Symbol[], spans), site.target.body, nothing, calls)
    elseif k === _NK_CONTRACTION
        sd = (isinteger(nd.literal) && abs(nd.literal) <= _CG_SPAN_MAX) ?
            (Int(nd.literal), Int(nd.literal)) : nothing
        (nd.op === :+ && sd !== nothing) ? _cg_span_sum(kc, sd, nd.children, inner, calls) : nothing
    elseif k === _NK_CONTRACTION_LOOP
        spec = nd.payload::_ContractLoop
        rng = spec.lo:spec.step:spec.hi
        (nd.op === :+ && nd.literal === 0.0 && length(nd.children) == 1) || return nothing
        isempty(rng) && return (0, 0)
        env = inner === nothing ? IdDict{Any, Tuple{Int, Int}}() : copy(inner)
        env[spec.ref] = extrema((first(rng), last(rng)))
        b = _cg_int_span(kc, nd.children[1], env, calls)
        b === nothing && return nothing
        n = length(rng)
        max(abs(b[1]), abs(b[2])) <= div(_CG_SPAN_MAX, n) || return nothing
        (n * b[1], n * b[2])
    elseif k === _NK_OP
        op, ch = nd.op, nd.children
        if op === :ifelse && length(ch) == 3
            y = _cg_int_span(kc, ch[2], inner, calls)
            y === nothing && return nothing
            z = _cg_int_span(kc, ch[3], inner, calls)
            z === nothing ? nothing : (min(y[1], z[1]), max(y[2], z[2]))
        elseif op === :+ && !isempty(ch)
            _cg_span_sum(kc, (0, 0), ch, inner, calls)
        elseif (op === :- && length(ch) == 1) || (op === :neg && length(ch) == 1)
            a = _cg_int_span(kc, ch[1], inner, calls)
            a === nothing ? nothing : (-a[2], -a[1])
        elseif op === :- && length(ch) >= 2
            acc = _cg_int_span(kc, ch[1], inner, calls)
            for c in @view ch[2:end]
                acc === nothing && break
                b = _cg_int_span(kc, c, inner, calls)
                acc = b === nothing ? nothing : (acc[1] - b[2], acc[2] - b[1])
            end
            acc
        elseif (op === :max || op === :min) && !isempty(ch)
            acc = nothing
            for c in ch
                a = _cg_int_span(kc, c, inner, calls)
                a === nothing && return nothing
                acc = acc === nothing ? a : op === :max ?
                    (max(acc[1], a[1]), max(acc[2], a[2])) :
                    (min(acc[1], a[1]), min(acc[2], a[2]))
            end
            acc
        else
            nothing
        end
    else
        nothing
    end
    (sp === nothing || max(abs(sp[1]), abs(sp[2])) > _CG_SPAN_MAX) && return nothing
    return sp
end

function _cg_span_sum(kc, acc::Tuple{Int, Int}, ch, inner, calls)
    for c in ch
        a = _cg_int_span(kc, c, inner, calls)
        a === nothing && return nothing
        acc = (acc[1] + a[1], acc[2] + a[2])
        max(abs(acc[1]), abs(acc[2])) <= _CG_SPAN_MAX || return nothing
    end
    return acc
end

# The element a const gather reads at each TABLE entry, by `_const_gather_sub`
# as the call would resolve it; `nothing` when the gather is not resolvable per
# entry or some entry's subscript would throw, which stays the call's error.
function _ac_const_gather_entries(kc::_CGScalarCtx, cg::_ConstGatherArray, children)
    cols = _ac_entry_cols(kc, children)
    cols === nothing && return nothing
    nent = length(cols[1])
    for d in eachindex(cols), e in 1:nent
        x = cols[d][e]
        n = cg.dims[d]
        (
            1 <= x <= n || (
                n >= 1 && (
                    cg.boundary[d] === :periodic ||
                        cg.boundary[d] === :clamp
                )
            )
        ) || return nothing
    end
    vals = Vector{Float64}(undef, nent)
    for e in 1:nent
        lin = 1
        for d in eachindex(cols)
            lin += (_const_gather_sub(cg, d, cols[d][e]) - 1) * cg.strides[d]
        end
        vals[e] = cg.flat[lin]
    end
    return vals
end

# The linear offset a live gather reads at each TABLE entry; `nothing` when the
# gather is not resolvable per entry or some entry's subscript is out of range,
# which stays the call's error (raised only if that entry's term is evaluated).
function _ac_live_gather_entries(kc::_CGScalarCtx, cg::_ConstGatherArray, children)
    cols = _ac_entry_cols(kc, children)
    cols === nothing && return nothing
    nent = length(cols[1])
    offs = Vector{Int}(undef, nent)
    for e in 1:nent
        lin = 1
        for d in eachindex(cols)
            x = cols[d][e]
            1 <= x <= cg.dims[d] || return nothing
            lin += (x - 1) * cg.strides[d]
        end
        offs[e] = lin
    end
    return offs
end

# The slot a state gather reads at each TABLE entry, 0 where a subscript is out
# of its axis (the zero ghost); `nothing` when it is not resolvable per entry.
function _ac_state_gather_entries(kc::_CGScalarCtx, sg::_StateGather, children)
    cols = _ac_entry_cols(kc, children)
    cols === nothing && return nothing
    nent = length(cols[1])
    slots = Vector{Int}(undef, nent)
    for e in 1:nent
        off = 0
        for d in eachindex(cols)
            x = cols[d][e]
            if !(sg.lo[d] <= x <= sg.hi[d])
                off = -1
                break
            end
            off += (x - sg.lo[d]) * sg.strides[d]
        end
        slots[e] = off < 0 ? 0 : _sg_slot(sg, off)
    end
    return slots
end

# `_NK_STATE_GATHER`: the walker checks each subscript against its axis and
# returns 0̄ at the FIRST out-of-range one, so the later subscripts are not
# evaluated. Nested conditionals reproduce that exactly — a flat guard chain
# would evaluate every subscript first, which a subscript that throws out of
# range would turn into a different program.
function _cg_state_gather(ctx::_CGFunction, kc, nd::_Node)
    sg = nd.payload::_StateGather
    children = nd.children
    if kc isa _CGScalarCtx
        pre = _ac_state_gather_entries(kc, sg, children)
        if pre !== nothing
            col = _ac_entry_local(ctx, pre, kc.entry)
            ev = (kc.entry::_ACEntries).ev
            side = _cg_slot_side(ctx.space.nst, _cg_table_extent(ctx, pre)...)
            all(!=(0), pre) && return _cg_uread(side, :($col[$ev]))
            sv = _cg_name(ctx, "esl")
            return :(
                let $sv = $col[$ev]
                    $sv == 0 ? zero(eltype(u)) : $(_cg_uread(side, sv))
                end
            )
        end
    end
    # Slots that are one ascending run are computed: the array is not read. In a
    # nest the slot table is read ahead of the loops, as a constant array is.
    held = sg.run_base != 0 || kc isa _CGScalarCtx
    sgv = sg.run_base != 0 ? :nothing : held ? _cg_tabh!(ctx, sg) : _cg_name(ctx, "sga")
    inner = _cg_state_gather_dim(ctx, kc, nd, sg, sgv, 1, Any[0])
    held && return inner
    return Expr(
        :let, Expr(:block, :($sgv = $(_cg_tab!(ctx, sg)))),
        Expr(:block, inner)
    )
end

function _cg_state_gather_dim(
        ctx::_CGFunction, kc, nd::_Node,
        sg::_StateGather, sgv::Symbol, d::Int, off::Vector{Any}
    )
    children = nd.children
    if d > length(children)
        if sg.run_base != 0
            side = _cg_slot_side(ctx.space.nst, sg.run_base, sg.run_base + sg.len - 1)
            return _cg_uread(
                side, :(
                    $(_cg_geo!(ctx, sg.run_base, (sg.slot_flat, :run))) +
                        $(_cg_foldl(ctx, :+, off))
                )
            )
        end
        side = _cg_slot_side(ctx.space.nst, _cg_table_extent(ctx, sg.slot_flat)...)
        return _cg_uread(side, :($sgv.slot_flat[$(_cg_foldl(ctx, :+, off)) + 1]))
    end
    sd = _cg_name(ctx, "sgs")
    lo = _cg_geo!(ctx, sg.lo[d], (sg.lo, d))
    hi = _cg_geo!(ctx, sg.hi[d], (sg.hi, d))
    sd_stride = _cg_geo!(ctx, sg.strides[d], (sg.strides, d), true)
    nxt = _cg_state_gather_dim(
        ctx, kc, nd, sg, sgv, d + 1,
        push!(copy(off), :(($sd - $lo) * $sd_stride))
    )
    cs = _cg_counter_subscript(kc, children[d])
    # A subscript past the first is evaluated only when the ones before it are
    # in range: a region of its own (`_cg_lazy_operand`).
    sx = cs !== nothing ? nothing : d == 1 ? _cg_emit(ctx, kc, children[d]) :
        _cg_emit_region(ctx, kc, children[d])
    # A subscript whose every value is an integer on the axis
    # (`_cg_int_span`: a fixed index, a counter's shift) needs neither the
    # rounding nor the test, which both pass it unchanged. Left in, each such
    # read is a branch in the loop over the cells.
    span = cs === nothing ? _cg_int_span(kc, children[d]) : cs[2]
    inside = span !== nothing && sg.lo[d] <= span[1] && span[2] <= sg.hi[d]
    inside && cs === nothing && _tally_cascade!(:state_gather_in_range)
    sub = cs !== nothing ? cs[1] : span !== nothing ? :(unsafe_trunc(Int, $sx)) : :(_runtime_sub($sx))
    return Expr(
        :let, Expr(:block, :($sd = $sub)),
        Expr(:block, inside ? nxt : :(($lo <= $sd <= $hi) ? $nxt : zero(eltype(u))))
    )
end

# ---- One contraction → its generated function -------------------------------
# Every extent, bound and fixed slot is run-time geometry (`_cg_geo!`,
# codegen_kernel.jl), read into locals ahead of the cell loop, so the function is
# the same for every size of the arrays it contracts.
#
# The output odometer decomposes cell `c` by division, dimension 1 varying
# fastest — the order `Iterators.product(range_iters...)` walked when `outs` was
# filled — so the loop is correct from any starting cell and a chunk needs no
# carried state. `outs[c]` is the cell's flat `du` slot.
#
# Returns an `_ArrayContraction`, or the emitter's `_Decline` — which the
# caller files against the rule, there being no other form of this tier to fall
# back to.
#
# THE FOLD AS DATA (`fold`, an `_ACFold`). `body` is then the bare TERM, with
# no contraction loops in it, and the emitter writes the fold around it: ONE
# accumulator, seeded from the 0̄, `acc = acc ⊕ term` over the contracted
# tuples in the order the per-cell expansion enumerates them. Two forms:
#
#   * STATIC — constant ranges, walked as nested loops, the first contracted
#     index innermost (the expansion's `Iterators.product` order). One
#     accumulator across the whole nest: a fold per contracted index would
#     start each from its own 0̄ and add up the partial folds, a different
#     association once there are two contracted indices.
#   * TABLE — a contraction whose admitted tuples differ per output cell (a join
#     gate drops some, a ragged bound gives each cell its own length) cannot be
#     a static loop, so the tuples are data: cell `c`'s are entries
#     `seg[c]:seg[c+1]-1` of the per-dim value columns. With a ROW map, cells
#     share lists: cell `c`'s are entries `seg[k]:seg[k+1]-1` for
#     `k = row[c]`, so a list several cells fold (an equality scatter's pinned
#     cell, the same at every free coordinate) is stored once.
struct _ACFold
    refs::Vector{Base.RefValue{Int}}   # the contracted indices' loop counters
    op::Symbol                         # ⊕
    zerobar::Float64                   # its 0̄
    ranges::Vector{StepRange{Int, Int}} # STATIC: each counter's range (empty for TABLE)
    seg::Vector{Int}                   # TABLE: length nrows + 1 (ncells + 1 with no row map)
    cols::Vector{Vector{Int}}          # TABLE: per contracted dim, its value at each entry
    row::Vector{Int}                   # TABLE: each cell's list, or empty for the cell's own
end
_ACFold(refs, op::Symbol, zerobar::Float64, ranges::Vector{StepRange{Int, Int}}) =
    _ACFold(refs, op, zerobar, ranges, Int[], Vector{Int}[], Int[])
_ACFold(
    refs, op::Symbol, zerobar::Float64, seg::Vector{Int}, cols::Vector{Vector{Int}},
    row::Vector{Int} = Int[]
) = _ACFold(refs, op, zerobar, StepRange{Int, Int}[], seg, cols, row)
_acfold_is_table(f::_ACFold) = !isempty(f.seg)

# A TABLE fold fixes every loop counter its term can read at each entry: the
# contracted ones are the entry's table columns, the output ones follow from the
# entry's cell. So a gather whose subscripts are all bare counters reads the same
# element at entry `e` on every call, and the emitter resolves it at build into a
# per-entry column (`_ac_entry_cols`): a const gather becomes the gathered values,
# a state gather the slots it reads (0 where it reads the zero ghost). The call
# then loads `col[ent]` where it would decode subscripts, apply the boundary
# policy and look the slot up per term; the value read is the same element.
struct _ACEntries
    ev::Symbol                         # the generated entry counter
    fold::_ACFold
    out_refs::Vector{Base.RefValue{Int}}
    los::Vector{Int}
    steps::Vector{Int}
    lens::Vector{Int}
    vals::IdDict{Any, Vector{Int}}      # counter → its value at each entry (filled lazily)
    # While `compact[]`, a per-entry column bound for the term is a compacted
    # copy (`_ACMask`): `pairs` holds each (original, copy) local pair.
    compact::Base.RefValue{Bool}
    pairs::Vector{Tuple{Symbol, Symbol}}
end
# `_ACEntries.vals`'s mark for a counter the entries do not fix.
const _AC_NOT_FIXED = Int[]

_ACEntries(ev, fold, out_refs, los, steps, lens, vals) =
    _ACEntries(
    ev, fold, out_refs, los, steps, lens, vals, Ref(false),
    Tuple{Symbol, Symbol}[]
)

function _ac_entry_vals!(en::_ACEntries, ref)
    got = get(en.vals, ref, nothing)
    got === nothing || return got === _AC_NOT_FIXED ? nothing : got
    f = en.fold
    r = findfirst(x -> x === ref, f.refs)
    if r !== nothing
        return en.vals[ref] = f.cols[r]
    end
    d = findfirst(x -> x === ref, en.out_refs)
    d === nothing && return nothing
    v = zeros(Int, f.seg[end] - 1)
    div_d = prod(@view en.lens[1:(d - 1)]; init = 1)
    if isempty(f.row)
        for c in 1:(length(f.seg) - 1)
            x = en.los[d] + (div((c - 1), div_d) % en.lens[d]) * en.steps[d]
            for e in f.seg[c]:(f.seg[c + 1] - 1)
                v[e] = x
            end
        end
    else
        # A list several cells share fixes the counter only when every one of
        # them has the same value of it.
        at = fill(typemin(Int), length(f.seg) - 1)
        for c in eachindex(f.row)
            x = en.los[d] + (div((c - 1), div_d) % en.lens[d]) * en.steps[d]
            k = f.row[c]
            if at[k] == typemin(Int)
                at[k] = x
            elseif at[k] != x
                en.vals[ref] = _AC_NOT_FIXED
                return nothing
            end
        end
        for k in eachindex(at)
            at[k] == typemin(Int) && continue
            for e in f.seg[k]:(f.seg[k + 1] - 1)
                v[e] = at[k]
            end
        end
    end
    return en.vals[ref] = v
end

# The per-entry value of each subscript in `children`, or `nothing` unless every
# one is fixed per entry: a bare counter the TABLE fold fixes, or a const gather
# of such subscripts (a connectivity read, `F[eoc[i, k]]`), taken as the
# integer `_runtime_sub` the call would take of it.
function _ac_entry_cols(kc::_CGScalarCtx, children)
    en = kc.entry
    en === nothing && return nothing
    cols = Vector{Vector{Int}}(undef, length(children))
    for d in eachindex(children)
        ch = children[d]
        if ch.kind === _NK_LOOPVAR
            v = _ac_entry_vals!(en::_ACEntries, ch.payload)
            v === nothing && return nothing
            cols[d] = v
        elseif ch.kind === _NK_CONST_GATHER
            vals = _ac_const_gather_entries(kc, ch.payload::_ConstGatherArray, ch.children)
            vals === nothing && return nothing
            all(x -> isfinite(x) && abs(x) < 2.0^62, vals) ||
                return nothing
            cols[d] = Int[_runtime_sub(x) for x in vals]
        else
            return nothing
        end
    end
    return cols
end

# A per-entry column bound to a local ahead of the cell loop; under a
# compacting entry context, its compacted copy (paired with the original).
function _ac_entry_local(ctx::_CGFunction, col, en = nothing)
    s = _cg_name(ctx, "ecol")
    if en isa _ACEntries && en.compact[]
        so = _cg_name(ctx, "ecol")
        push!(ctx.nest.sink, :(local $so = $(_cg_tab!(ctx, col))))
        push!(ctx.nest.sink, :(local $s = $(_cg_tab!(ctx, _ws_scratch!(copy(col))))))
        push!(en.pairs, (so, s))
        return s
    end
    push!(ctx.nest.sink, :(local $s = $(_cg_tab!(ctx, col))))
    return s
end

# Box addressing is a kernel-only concern; a scalar spine declines it rather
# than letting a `MethodError` escape the emitter's decline protocol.
_cg_boxaddr(::_CGFunction, ::_CGScalarCtx, ::Int, ::Int, ::Int, ::Int, ::Vector{Int}, key) =
    _decline(:lane_spec_on_scalar_spine)

function _try_codegen_array_contraction(
        refs::Vector{Base.RefValue{Int}},
        los::Vector{Int}, steps::Vector{Int}, lens::Vector{Int},
        outs::Vector{Int}, body::_Node; fold::Union{Nothing, _ACFold} = nothing,
        nst::Int = 0, consumer = nothing
    )
    _codegen_disabled() && return _Decline(:tier_off, "code generation")
    ctx = _CGFunction(_codegen_node_budget(); nst = nst)
    cons = _cg_consumer(ctx, consumer)
    entries = fold !== nothing && _acfold_is_table(fold) ?
        _ACEntries(
            _cg_name(ctx, "ent"), fold, refs, los, steps, lens,
            IdDict{Any, Vector{Int}}()
        ) : nothing
    cv = _cg_name(ctx, "c")
    kc = _CGScalarCtx(
        IdDict{Any, Symbol}(), entries, IdDict{Any, Tuple{Int, Int}}(),
        (refs = refs, los = los, steps = steps, lens = lens, cv = cv, percell = Ref{Any}(nothing))
    )
    rv = _cg_name(ctx, "r")
    seek = Any[:(local $rv = $cv - 1)]
    # The same odometer stepped instead of divided: `start` decomposes the
    # chunk's first cell once, `step` advances it after each cell, carrying
    # into the next dimension when one wraps. The counters take the values the
    # division gives, cell for cell. Every cell loop but the gated TABLE fold's
    # walks it: an integer division per output dimension per cell can cost more
    # than a short cell's whole term.
    start = Any[:(local $rv = $cv - 1)]
    stepper = Any[]
    qs = Symbol[]
    for d in eachindex(refs)
        iv = _cg_name(ctx, "oi")
        kc.loops[refs[d]] = iv
        lo = _cg_geo!(ctx, los[d], (los, d))
        len = _cg_geo!(ctx, lens[d], (lens, d))
        st = _cg_geo!(ctx, steps[d], (steps, d), true)
        _cg_decode_digit!(seek, rv, len) do q
            Any[:(local $iv = $(_cg_axis_index(lo, q, st)))]
        end
        qv = _cg_name(ctx, "q")
        push!(qs, qv)
        _cg_decode_digit!(start, rv, len; qv = qv) do q
            Any[:(local $iv = $(_cg_axis_index(lo, q, st)))]
        end
        push!(stepper, (qv, iv, lo, len, st))
        lens[d] >= 1 && (
            kc.spans[refs[d]] =
                extrema((los[d], los[d] + (lens[d] - 1) * steps[d]))
        )
    end
    advance = nothing
    for (qv, iv, lo, len, st) in reverse(stepper[2:end])
        inner = advance === nothing ? Any[] : Any[advance]
        advance = quote
            $qv += 1
            $iv += $st
            if $qv == $len
                $qv = 0
                $iv = $lo
                $(inner...)
            end
        end
    end
    # The chunk walked a row of the first output dimension at a time: the
    # cells of a row are one counted loop, the odometer carries between rows.
    # In a lane build whose rows are the lanes (`lanecap`, below), a row's
    # loop stops at the call's active lanes; the odometer still steps whole
    # rows, so every cell keeps its ordinal.
    lanecap = nothing
    function rowloop(store, rowfold = nothing)
        isempty(stepper) && return quote
            $store
        end
        q1, iv1, lo1, len1, st1 = stepper[1]
        nr = _cg_name(ctx, "nrow"); is = _cg_name(ctx, "ivs")
        cs = _cg_name(ctx, "cs"); kk = _cg_name(ctx, "kk")
        nrun = lanecap === nothing ? nr : :(min($nr, $lanecap - $q1))
        # The row's cells `ks`, each with its counter and its ordinal bound.
        cells(ks, stmt) = :(
            for $kk in $ks
                local $iv1 = $is + $kk * $st1
                local $cv = $cs + $kk
                $stmt
            end
        )
        row = cells(:(0:($nrun - 1)), store)
        if rowfold !== nothing
            nv, k0, k1 = _cg_name(ctx, "nrun"), _cg_name(ctx, "k0"), _cg_name(ctx, "k1")
            ks = :($k0:$k1)
            row = quote
                local $nv = $nrun
                if eltype(du) === Float64 && $nv >= $_CG_ROW_FOLD_MIN
                    for $k0 in 0:$_CG_ROW_FOLD_BLOCK:($nv - 1)
                        local $k1 = min($k0 + $_CG_ROW_FOLD_BLOCK, $nv) - 1
                        $(cells(ks, Expr(:block, rowfold.percell..., :(du[$outref] = $(rowfold.seed)))))
                        $(rowfold.wrap(Expr(:block, rowfold.perrow..., cells(ks, :(du[$outref] = $(rowfold.fnsym)(du[$outref], $(rowfold.term)))))))
                    end
                else
                    $row
                end
            end
        end
        return quote
            while true
                local $nr = min($len1 - $q1, $bv - $cv + 1)
                local $is = $iv1
                local $cs = $cv
                $row
                $cv = $cs + $nr - 1
                $cv == $bv && break
                $cv += 1
                $q1 = 0
                $iv1 = $lo1
                $(advance === nothing ? nothing : advance)
            end
        end
    end
    kvs = Symbol[]
    if fold !== nothing
        for (j, r) in enumerate(fold.refs)
            kv = _cg_name(ctx, "kk")
            kc.loops[r] = kv
            push!(kvs, kv)
            if !_acfold_is_table(fold)
                rg = fold.ranges[j]
                isempty(rg) || (kc.spans[r] = extrema((first(rg), last(rg))))
            end
        end
    end
    gated = entries === nothing ? nothing : _ac_param_gate(body, fold)
    maskloop = nothing
    cell = try
        if gated === nothing
            term = _cg_emit_region(ctx, kc, body)
            fold === nothing ? term : _cg_fold(
                    ctx, fold, cv, kvs, term,
                    entries === nothing ? nothing : entries.ev
                )
        else
            cell, maskloop = _ac_emit_gated(
                ctx, kc, entries, gated..., cv, kvs, seek,
                length(outs)
            )
            cell
        end
    catch err
        err isa _Decline || rethrow()
        return err
    end
    outsv = _cg_tab!(ctx, outs)
    ln = LineNumberNode(0, Symbol("ess-array-contraction"))
    ov = _cg_name(ctx, "outs")
    # Output slots that are one ascending run are their first slot plus the
    # cell's ordinal, with no table load.
    outref = (!isempty(outs) && _cg_slot_run(outs)) ?
        :($(_cg_geo!(ctx, outs[1], (outs, :run))) + $cv - 1) : :($ov[$cv])
    av = _cg_name(ctx, "a")
    bv = _cg_name(ctx, "b")
    tv = _cg_name(ctx, "ab")
    # In a lane build, a call runs the cells of its active lanes when the
    # first cells are those lanes' (`_cg_lane_entry`); a gated fold's mask,
    # refilled only when `p` moves, keeps every cell.
    # When instead the lanes run fastest and the first output dimension's
    # rows are exactly the lanes, each row stops at the active lanes.
    spec = _range_spec_now()
    q = maskloop === nothing ? _range_lane_prefix(spec, outs) : 0
    ncells = _cg_geo!(
        ctx, length(outs), (outs, :n); lane = q > 0 ? (_CG_LANE_COUNT, q) : nothing
    )
    if q == 0 && maskloop === nothing && !isempty(stepper) &&
            lens[1] == _range_lane_count(spec) && _range_lane_inner(spec, outs)
        lanecap = _cg_geo!(ctx, lens[1], (outs, :lanes); lane = (_CG_LANE_LEN, 0))
    end
    # On a two-buffer slot space, `du` as the buffer every output cell is in.
    oside = isempty(outs) ? :x : _cg_slot_side(nst, extrema(outs)...)
    rowfold = gated === nothing && cons === nothing && !isempty(stepper) && _cg_slot_run(outs) ?
        _cg_row_fold(ctx, kc, body, fold, kvs, outs, oside) : nothing
    dstore = oside === :x ? :du : :(_cg_dview(du, Val($(QuoteNode(oside)))))
    loop = if cons === nothing
        quote
            $(ctx.nest.sink...)
            local $ov = $outsv
            local $tv = _chunk_ordinals($ncells, _cgci, _cgnc)
            local $av = $tv[1]
            local $bv = $tv[2]
            let du = $dstore
                if $av < $bv
                    local $cv = $av + 1
                    $(start...)
                    $(rowloop(:(du[$outref] = $cell), rowfold))
                end
            end
        end
    else
        # With a state consumer (`_ac_take_consumers`): the cell's value as the
        # observed store converts it, stored, then the consumer's cell computed
        # from it, as the consumer would read it back from the buffer.
        dv = _cg_name(ctx, "dobs")
        olv = _cg_name(ctx, "oln")
        xv = _cg_name(ctx, "x")
        cstmts = try
            _cg_scan_consumer_cell(ctx, cons, olv, xv)
        catch err
            err isa _Decline || rethrow()
            return err
        end
        quote
            $(ctx.nest.sink...)
            $(ctx.prologue.stmts...)
            local $ov = $outsv
            local $tv = _chunk_ordinals($ncells, _cgci, _cgnc)
            local $av = $tv[1]
            local $bv = $tv[2]
            local $dv = $dstore
            if $av < $bv
                local $cv = $av + 1
                $(start...)
                $(
                    rowloop(
                        quote
                            local $olv = $ov[$cv]
                            local $xv = convert(eltype($dv), $cell)
                            $dv[$olv] = $xv
                            $(cstmts...)
                        end
                    )
                )
            end
        end
    end
    f, fns = _cg_finish(ctx, _CG_SECTION_ARGS, Expr(:macrocall, Symbol("@inbounds"), ln, loop))
    mask = nothing
    if maskloop !== nothing
        # The mask runs on the same `tabs`, so its helpers take the same
        # transport as the main function's.
        mf, _ = _cg_finish(
            ctx, _CG_SECTION_ARGS,
            Expr(
                :macrocall, Symbol("@inbounds"), ln,
                quote
                    $(ctx.nest.sink...)
                    $maskloop
                end
            );
            by_value = fns !== nothing
        )
        mask = _ACMask(mf, _CSE_INVALID, 0)
    end
    tabpack = _cg_tabpack(ctx, fns)
    # Rows cut to the active lanes (`lanecap`) evaluate no padding lane.
    q == 0 && lanecap === nothing && _range_lane_padding!(_range_spec_now(), outs)
    _cg_lane_done!(ctx)
    # Output slots are globally unique — each was claimed in `covered` at build,
    # which throws on a second claim — so the cell axis chunks like the kernel
    # section's, and for the same reason: every ⊕-fold is inside one cell.
    return _ArrayContraction(
        f, tabpack,
        _SecTCache(length(outs), true, _ac_work(length(outs), fold, body)),
        mask
    )
end

# `(gate, term)` when `body` is `ifelse(gate, term, 0.0)` folded under `+` from
# +0.0 over a TABLE, and the gate reads nothing that can change while `p`
# stands still: literals, parameters, the loop counters (fixed per entry) and
# build-constant arrays. `nothing` otherwise.
function _ac_param_gate(body::_Node, fold::Union{Nothing, _ACFold})
    (
        fold !== nothing && _acfold_is_table(fold) && !isempty(fold.refs) && isempty(fold.row) &&
            fold.op === :+ && fold.zerobar === 0.0
    ) || return nothing
    (body.kind === _NK_OP && body.op === :ifelse && length(body.children) == 3) ||
        return nothing
    gate, term, other = body.children
    (other.kind === _NK_LITERAL && other.literal === 0.0) || return nothing
    _node_reads_only(gate; params = true) || return nothing
    return (gate, term)
end

# The gated TABLE fold: the cell folds its compacted entries `segc[c]:segc[c+1]-1`
# with the term alone, and the returned mask loop refills `segc` and every
# compacted column from the gate, entry by entry in table order.
function _ac_emit_gated(
        ctx::_CGFunction, kc::_CGScalarCtx, entries::_ACEntries,
        gate::_Node, term::_Node, cv::Symbol, kvs::Vector{Symbol},
        seek::Vector{Any}, ncells::Int
    )
    fold = entries.fold
    ev = entries.ev
    gx = _cg_emit(ctx, kc, gate)
    sego = _ac_entry_local(ctx, fold.seg)
    obinds = Any[
        :(local $(kvs[r]) = $(_ac_entry_local(ctx, fold.cols[r]))[$ev])
            for r in eachindex(kvs)
    ]
    entries.compact[] = true
    tx = _cg_emit(ctx, kc, term)
    cbinds = Any[
        :(local $(kvs[r]) = $(_ac_entry_local(ctx, fold.cols[r], entries))[$ev])
            for r in eachindex(kvs)
    ]
    entries.compact[] = false
    segc = _ac_entry_local(ctx, _ws_scratch!(copy(fold.seg)))
    acc = _cg_name(ctx, "acc")
    kv = _cg_name(ctx, "k")
    nc = _cg_geo!(ctx, ncells)
    cell = quote
        local $acc = $(fold.zerobar)
        for $ev in $segc[$cv]:($segc[$cv + 1] - 1)
            $(cbinds...)
            $acc = $acc + $tx
        end
        $acc
    end
    copies = Any[:($c[$kv] = $o[$ev]) for (o, c) in entries.pairs]
    maskloop = quote
        local $kv = 0
        $segc[1] = 1
        for $cv in 1:$nc
            $(seek...)
            for $ev in $sego[$cv]:($sego[$cv + 1] - 1)
                $(obinds...)
                if _value($gx) != 0
                    $kv += 1
                    $(copies...)
                end
            end
            $segc[$cv + 1] = $kv + 1
        end
    end
    return cell, maskloop
end

# Refill a gated fold's compacted entries when the primal of `p` moved since
# the last fill. On the calling thread, before any chunk runs.
@inline function _ac_mask_refresh!(m::_ACMask, tabs, du, u, p, t)
    _pprimal_same(m.stamp, p) && return nothing
    m.f(du, u, p, t, tabs, 1, 1)
    m.stamp = _pprimal_restamp(m.stamp, p)
    m.fills += 1
    return nothing
end

# The work the threading verdict weighs, in node evaluations: each output
# cell's store, plus the term's nodes once per fold term (once per cell with no
# fold), so a contraction whose cells each fold many terms (a dense
# contraction, a TABLE fold's admitted pairs) is chunked at fewer cells than a
# section whose cells are one expression each.
function _ac_work(ncells::Int, fold::Union{Nothing, _ACFold}, body::_Node)
    tw = _node_work(body)
    fold === nothing && return Base.Checked.checked_mul(ncells, 1 + tw)
    terms = if _acfold_is_table(fold)
        if isempty(fold.row)
            fold.seg[end] - 1
        else
            n = 0
            for k in fold.row
                n = Base.Checked.checked_add(n, fold.seg[k + 1] - fold.seg[k])
            end
            n
        end
    else
        per = 1
        for r in fold.ranges
            per = Base.Checked.checked_mul(per, length(r))
        end
        Base.Checked.checked_mul(ncells, per)
    end
    return Base.Checked.checked_add(ncells, Base.Checked.checked_mul(terms, tw))
end

# The fold around the term for cell `cv`: `acc = acc ⊕ term` innermost, with the
# contracted counters `kvs` bound by the loops (STATIC) or from the cell's table
# entries (TABLE). The seed is the `Float64` 0̄ itself, as the per-cell fold
# (`_eval_contraction`) seeds it: under a `Dual` value type `0̄ ⊕ term` then
# carries the term's partials exactly, where a seed converted to the value type
# would add zero partials to them and turn a `-0.0` partial into `0.0`.
function _cg_fold(
        ctx::_CGFunction, fold::_ACFold, cv::Symbol, kvs::Vector{Symbol}, term,
        ev::Union{Nothing, Symbol} = nothing
    )
    if _acfold_is_table(fold) && isempty(fold.refs)
        # A pointwise join has one term or none. Return the admitted value
        # directly, preserving its signed zero and skipping rejected reads.
        seg = _ac_entry_local(ctx, fold.seg)
        ev === nothing && (ev = _cg_name(ctx, "ent"))
        return quote
            local $ev = $seg[$cv]
            $ev < $seg[$cv + 1] ? $term : $(fold.zerobar)
        end
    end
    fnsym = _cg_oplus_fn(fold.op)
    acc = _cg_name(ctx, "acc")
    upd = :($acc = $fnsym($acc, $term))
    loop = if _acfold_is_table(fold)
        ev === nothing && (ev = _cg_name(ctx, "ent"))
        segv = _ac_entry_local(ctx, fold.seg)
        binds = Any[
            :(local $(kvs[r]) = $(_ac_entry_local(ctx, fold.cols[r]))[$ev])
                for r in eachindex(kvs)
        ]
        kv = _cg_name(ctx, "row")
        rowx = isempty(fold.row) ? cv : :($(_ac_entry_local(ctx, fold.row))[$cv])
        quote
            local $kv = $rowx
            for $ev in $segv[$kv]:($segv[$kv + 1] - 1)
                $(binds...)
                $upd
            end
        end
    else
        _cg_fold_loops(ctx, fold, kvs, upd)
    end
    return quote
        local $acc = $(fold.zerobar)
        $loop
        $acc
    end
end

# A STATIC fold's loops over its contracted tuples around the statement `l`, the
# first contracted index innermost.
function _cg_fold_loops(ctx::_CGFunction, fold::_ACFold, kvs::Vector{Symbol}, l)
    for r in eachindex(kvs)
        rg = fold.ranges[r]
        lo = _cg_geo!(ctx, first(rg), (fold.ranges, r, :lo))
        st = _cg_geo!(ctx, step(rg), (fold.ranges, r, :step), true)
        hi = _cg_geo!(ctx, last(rg), (fold.ranges, r, :hi))
        l = Expr(:for, :($(kvs[r]) = $lo:$st:$hi), Expr(:block, l))
    end
    return l
end

# ---- A fold by rows ------------------------------------------------------------
#
# A fold over a static range, one cell at a time, is a loop over the contracted
# index inside the loop over the cells. The inner one adds into one number, and
# floating-point addition may not be reordered, so neither loop can become
# vector code. The same fold with the cells of a row innermost,
#
#     du[c] = 0̄             for each cell of the row
#     du[c] = du[c] ⊕ term   for each contracted tuple, for each cell of the row
#
# adds the same terms to each cell in the same order, so every value keeps its
# bits, and the inner loop's cells are independent of each other. `du` holds
# the accumulator, so the form needs `Float64` cells: the accumulator starts
# from the `Float64` 0̄, whose sum with a `Dual`'s first term `du` could not
# hold. It also needs a term that reads none of the cells the nest writes. Rows
# shorter than `_CG_ROW_FOLD_MIN` keep the cell-by-cell fold, and long ones run
# in blocks, so the cells a pass comes back to are still in cache.
const _CG_ROW_FOLD_MIN = 4
const _CG_ROW_FOLD_BLOCK = 256

# The fold as its parts, or `nothing` where it stays cell by cell: `seed`,
# `fnsym` and `term`, `wrap` (the loops over the contracted tuples around a
# statement, in the fold's order), `percell`, the statements that work out
# each cell's own subscripts ahead of the fold (`_cg_percell_sub!`), and
# `perrow`, the sums within a term that are the same for every cell of the row
# (`_ac_row_sums`), worked out once per term ahead of its cells.
function _cg_row_fold(
        ctx::_CGFunction, kc::_CGScalarCtx, body::_Node, fold, kvs::Vector{Symbol},
        outs::Vector{Int}, oside::Symbol
    )
    if fold === nothing
        body.kind === _NK_CONTRACTION_LOOP || return nothing
        spec = body.payload::_ContractLoop
        rg = spec.lo:spec.step:spec.hi
        isempty(rg) && return nothing
        term = body.children[1]
        # Left to the count of a comparison (`_cg_count_loop`).
        term.kind === _NK_OP && term.op === :ifelse && return nothing
        inner, fnsym, seed = Any[spec.ref], _cg_oplus_fn(body.op), body.literal
    else
        (_acfold_is_table(fold) || isempty(fold.refs) || any(isempty, fold.ranges)) && return nothing
        term = body
        inner, fnsym, seed = collect(Any, fold.refs), _cg_oplus_fn(fold.op), fold.zerobar
    end
    seed isa Float64 || return nothing
    always = _ac_row_term(ctx, term, outs, oside)
    always === nothing && return nothing
    percell, perrow, sums = Any[], Any[], _ac_row_sums(term, kc.nest.refs[1])
    # The term as the cells read it, with the row's sums already held.
    function rowterm()
        for n in sums
            sv = _cg_name(ctx, "rs")
            push!(perrow, :(local $sv = $(_cg_emit_region(ctx, kc, n))))
            kc.loops[n] = sv
            _tally_cascade!(:row_fold_sum)
        end
        kc.nest.percell[] = (always = always, stmts = percell, n = length(outs))
        return _cg_emit_region(ctx, kc, term)
    end
    tx, wrap = try
        if fold === nothing
            kv = _cg_name(ctx, "lk")
            kc.loops[spec.ref] = kv
            kc.spans[spec.ref] = extrema((first(rg), last(rg)))
            lo = _cg_geo!(ctx, spec.lo, (spec, :lo))
            st = _cg_geo!(ctx, spec.step, (spec, :step), true)
            hi = _cg_geo!(ctx, spec.hi, (spec, :hi))
            (rowterm(), stmt -> Expr(:for, :($kv = $lo:$st:$hi), Expr(:block, stmt)))
        else
            (rowterm(), stmt -> _cg_fold_loops(ctx, fold, kvs, stmt))
        end
    catch err
        err isa _Decline || rethrow()
        return nothing
    finally
        kc.nest.percell[] = nothing
        foreach(n -> delete!(kc.loops, n), sums)
        fold === nothing && (delete!(kc.loops, spec.ref); delete!(kc.spans, spec.ref))
    end
    _tally_cascade!(:row_fold)
    return (seed = seed, fnsym = fnsym, term = tx, wrap = wrap, percell = percell, perrow = perrow)
end

# What a term folded by rows may be: arithmetic over literals, parameters,
# counters, constant and live arrays and state reads outside the slots `outs`
# when the reads and the writes share a buffer. Returns the constant gathers the
# term evaluates at every cell whatever its values are, or `nothing` when the
# term holds anything else.
function _ac_row_term(ctx::_CGFunction, term::_Node, outs::Vector{Int}, oside::Symbol)
    always, seen = _NodeIdMap{Nothing}(), _NodeIdMap{Bool}()
    lo, hi = extrema(outs)
    apart(a, b) = oside === :s || b < lo || a > hi
    function ok(n::_Node, unconditional::Bool)
        got = get(seen, n, nothing)
        got !== nothing && (got || !unconditional) && return true
        seen[n] = unconditional
        k = n.kind
        if k === _NK_STATE_GATHER
            sg = n.payload::_StateGather
            a, b = sg.run_base != 0 ? (sg.run_base, sg.run_base + sg.len - 1) :
                _cg_table_extent(ctx, sg.slot_flat)
            apart(a, b) || return false
        elseif k === _NK_STATE
            apart(n.idx, n.idx) || return false
        elseif k === _NK_CONST_GATHER || k === _NK_LIVE_GATHER
            unconditional && (always[n] = nothing)
        elseif k === _NK_CONTRACTION_LOOP
            spec = n.payload::_ContractLoop
            isempty(spec.lo:spec.step:spec.hi) && (unconditional = false)
        elseif !(
                k === _NK_LITERAL || k === _NK_PARAM || k === _NK_TIME || k === _NK_LOOPVAR ||
                    k === _NK_OP || k === _NK_CONTRACTION || k === _NK_PARAM_GATHER
            )
            return false
        end
        # A state read's later subscripts are evaluated only where the earlier
        # ones are on their axes.
        for (j, c) in enumerate(n.children)
            always_here = unconditional && !(k === _NK_OP && _op_arg_conditional(n.op, j)) &&
                !(k === _NK_STATE_GATHER && j > 1)
            ok(c, always_here) || return false
        end
        return true
    end
    return ok(term, true) ? always : nothing
end

# The outermost loops over a contracted index within `term` that the term runs at
# every cell and that do not read `row`, the counter that runs along a row: each
# gives one number for the whole row. Run inside the loop over the cells, such a
# loop is repeated per cell and keeps that loop scalar.
function _ac_row_sums(term::_Node, row)
    out, seen, memo = _Node[], _NodeIdMap{Nothing}(), IdDict{_Node, Bool}()
    function visit(n::_Node)
        haskey(seen, n) && return nothing
        seen[n] = nothing
        n.kind === _NK_CONTRACTION_LOOP && return _reads_ref(n, row, memo) ? nothing : (push!(out, n); nothing)
        for (j, c) in enumerate(n.children)
            n.kind === _NK_OP && _op_arg_conditional(n.op, j) && continue
            n.kind === _NK_STATE_GATHER && j > 1 && continue
            visit(c)
        end
        return nothing
    end
    visit(term)
    return out
end

# A constant gather's subscript `ex` that needs its range tested, inside a fold
# by rows: when it is the same for every contracted tuple it is worked out once
# per cell, ahead of the fold, and read from a column. The test can throw, and a
# loop that can throw stays scalar. Only a gather the term evaluates at every
# cell takes this, so no fault is raised that the fold would not raise.
_cg_percell_sub!(ctx::_CGFunction, kc, nd::_Node, child::_Node, ex) = ex
function _cg_percell_sub!(ctx::_CGFunction, kc::_CGScalarCtx, nd::_Node, child::_Node, ex)
    pc = kc.nest === nothing ? nothing : kc.nest.percell[]
    (pc === nothing || !haskey(pc.always, nd)) && return ex
    _reads_only_counters(child, kc) || return ex
    col = _cg_name(ctx, "sub")
    push!(ctx.nest.sink, :(local $col = $(_cg_tab!(ctx, _ws_scratch!(zeros(Int, pc.n))))))
    push!(pc.stmts, :($col[$(kc.nest.cv)] = $ex))
    return :($col[$(kc.nest.cv)])
end
# A shared subtree can name a local bound only inside the fold term.
function _reads_only_counters(n::_Node, kc)
    haskey(kc.loops, n) && return false
    n.kind === _NK_LOOPVAR && return any(r -> r === n.payload, kc.nest.refs)
    return n.kind !== _NK_CONTRACTION_LOOP && _allof(c -> _reads_only_counters(c, kc), n.children)
end

@inline function _run_acgen!(g::_ArrayContraction, du, u, p, t, ::Type{T}) where {T}
    g.mask === nothing || _ac_mask_refresh!(g.mask, g.tabs, du, u, p, t)
    _run_cg_maybe_threaded!(g.f, g.tabs, du, u, p, t, g.tcache)
    return nothing
end

# ---- The right-hand side's contraction section ------------------------------
# The emitted contractions ride in a TUPLE, walked by tail recursion so every
# generated function is called at its own concrete type; a `Vector` of them would
# box each call's `t` and cost an allocation per contraction per call. The same
# reasoning `_fill_obs_levels!` states for its levels.
#
# The tail recursion stays static only while the tuple is short: past
# inference's splat limit `Base.tail` of a long tuple is not inferred, so
# every step allocates a fresh tuple and reaches the next generated function by
# dynamic dispatch (a model with a table lookup per photolysis bin builds one
# contraction per lookup, hundreds in all). A long section is therefore stored
# as a tree of tuples no wider than `_SECTION_TUPLE_WIDTH`, walked depth first:
# the same contractions in the same order.
struct _ContractionSection{G}
    gens::G                         # tuple of `_ArrayContraction` (or of such tuples)
end

const _SECTION_TUPLE_WIDTH = 16

# Built from a vector of untyped elements: a step that took the elements'
# tuple would be compiled for the types of all of them, every build anew.
function _tuple_tree(xs::AbstractVector)
    w = _SECTION_TUPLE_WIDTH
    v = collect(Any, xs)
    while length(v) > w
        v = Any[Tuple(v[i:min(i + w - 1, length(v))]) for i in 1:w:length(v)]
    end
    return Tuple(v)
end

# The section is what the right-hand side keeps, so the re-emission closures
# (`remit`), which only the build's consumer pass reads, are dropped here.
_make_contraction_section(acs::AbstractVector) =
    _ContractionSection(_tuple_tree(Any[_ac_drop_remit(a) for a in acs]))

Base.isempty(s::_ContractionSection) = isempty(s.gens)

@inline _run_acgens!(::Tuple{}, du, u, p, t, ::Type{T}) where {T} = nothing
@inline function _run_acgens!(gs::Tuple, du, u, p, t, ::Type{T}) where {T}
    _run_acgen!(gs[1], du, u, p, t, T)
    return _run_acgens!(Base.tail(gs), du, u, p, t, T)
end
@inline _run_acgen!(gs::Tuple, du, u, p, t, ::Type{T}) where {T} =
    _run_acgens!(gs, du, u, p, t, T)

@inline function _apply_array_contractions!(
        du, u, p, t,
        s::_ContractionSection, ::Type{T}
    ) where {T}
    _run_acgens!(s.gens, du, u, p, t, T)
    return nothing
end

# ---- State consumers of an observed's nest -----------------------------------
# An observed filled by a contraction on every call, and read by exactly one
# state kernel through one affine descriptor that maps the kernel's cells onto
# the observed's cells one to one and in order (the regrid's
# `D(F_tgt[j]) = F_rg[j] - F_tgt[j]`), lets the nest compute that kernel's cell
# right after its own, from the value it just stored — the rule a fused scan
# takes its consumer by (`_scan_consumer`, scan_fused.jl). The state kernel
# section then leaves the consumer out, which saves its pass over the observed
# and, threaded, puts it in the nest's dispatch. The observed is still stored,
# for any other reader. A kernel already taken (`consumed`) is not offered
# again; a nest whose re-emission declines keeps its plain form.
function _ac_take_consumers(
        acs::AbstractVector, Ks::AbstractVector{_AccKernel},
        nst::Int, consumed::IdDict{Any, Bool}
    )
    (isempty(acs) || nst <= 0 || _codegen_disabled()) && return acs
    out = similar(acs, 0)
    for g in acs
        r = g.remit
        if r === nothing
            push!(out, g)
            continue
        end
        outs, emit = r
        free = _AccKernel[K for K in Ks if !haskey(consumed, K)]
        c = _scan_consumer(outs, free, nst)
        g2 = c === nothing ? nothing : emit(c)
        if g2 isa _ArrayContraction
            consumed[c.K] = true
            _tally_cascade!(:array_contraction_consumer)
            push!(out, g2)
        else
            push!(out, g)
        end
    end
    return out
end
