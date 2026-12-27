# tree_walk/setup_select.jl — which array observeds are build-time constants
# materialized at setup, and in what order: the setup reductions' predicates and
# the selection over the definition graph.

# A join-gated array `faq` whose body is itself a reduction over a nested
# `faq` (`A_ij[i,j] = overlap_area_planar(src, i, 4, tgt, j, 4)` expanded from
# lib/geometry.esm: per candidate pair, a sum over edges of min/max folds over
# the other ring's half-planes) is, over const inputs, a build-once setup
# array: it takes the compiled setup sweep (`_materialize_geom_array`) and its readers gather
# a const array per cell instead of an `index(faq, …)` of a gated reduction the
# right-hand-side tiers cannot fold. The body must speak only the setup
# language (`_GEO_EVAL_OPS`). Without a join the same holds for a body whose
# reductions nest two deep (the templates' sum over edges of min/max folds
# over the other ring's half-planes): unrolled into a right-hand-side kernel
# that body is tens of thousands of nodes per cell, while the setup sweep
# loops over it. A gated faq whose body has no nested reduction (a right-hand
# side's `Σ_i W[i,j]·F[i]`), or an ungated one whose reductions nest only one
# deep, is not matched.
function _is_setup_join_reduction(e)
    (e isa OpExpr && _is_faq_op(e.op) && e.expr_body isa OpExpr) || return false
    (e.output_idx !== nothing && !isempty(e.output_idx)) || return false
    _body_needs_general_eval(e) && return false
    gated = e.join !== nothing || e.join_gates !== nothing
    # Ungated, the nesting is the one left after the nested-reduction hoist
    # (hoist.jl), which lifts a scalar reduction reading a strict subset of the
    # output indices into its own observed; through a template call it is
    # worked out on the call's body (`_faq_nesting_hoisted`).
    depth = gated ? _faq_nesting(e.expr_body::OpExpr, IdDict{OpExpr, Int}()) :
        _faq_nesting_hoisted(e)
    # Ungated, a dense range the setup sweep has no loop for (not starting at
    # 1) leaves the faq to the right-hand-side tiers. Gated, no tier takes it,
    # so it stays a setup var and the sweep refuses it by name.
    gated || _setup_ranges_ok(e, nothing, IdDict{OpExpr, Nothing}()) || return false
    return gated ? depth >= 1 : depth >= 2
end
# How deep `faq` reductions nest inside `e` (0: none).
function _faq_nesting(e::OpExpr, memo::IdDict{OpExpr, Int})
    got = get(memo, e, nothing)
    got === nothing || return got
    d = 0
    for a in _operands(e)
        a isa OpExpr && (d = max(d, _faq_nesting(a, memo)))
    end
    e.expr_body isa OpExpr && (d = max(d, _faq_nesting(e.expr_body::OpExpr, memo)))
    # A template call nests what its body nests (call.jl).
    _tpl_is_call(e) && (d = max(d, _call_body_measure(_faq_nesting, e, :faq_nesting)))
    _is_faq_op(e.op) && (d += 1)
    return memo[e] = d
end
# The nesting of the ungated array faq `f`'s body as the build sees it after
# the nested-reduction hoist (hoist.jl). The hoist has already run on the
# model's own tree, so a reduction left there was not lifted; but it does not
# enter a template call's body, where the expansion would have lifted a scalar
# reduction reached through eager elementwise operators whose reads (through
# the call's bindings, `_call_body_reads`) are a strict subset of `f`'s
# output indices, each over a whole index set, and none of its contracted
# indices: such a reduction is one read of an observed, depth 0. (The
# `argmin` template's searches over a candidate list that reads no output
# index are lifted; a cell area over the cell's own ring is not.) A filtered
# reduction reading an output index is counted in place (the hoist may keep
# a reverse window in place).
function _faq_nesting_hoisted(f::OpExpr)
    memo = IdDict{OpExpr, Int}()
    _array_obs_inline_forced() && return _faq_nesting(f.expr_body::OpExpr, memo)
    f.filter === nothing || return _faq_nesting(f.expr_body::OpExpr, memo)
    out = String[String(x) for x in f.output_idx if x isa AbstractString]
    contracted = Set{String}(String(k) for k in keys(f.ranges) if !(String(k) in out))
    return _hoist_nesting(f.expr_body::OpExpr, f, out, contracted, nothing, memo)
end
# `rd`: `nothing` on the model's tree; inside a call body, the map from a set
# of the body's names to the caller's (`nothing`: not all are the caller's).
function _hoist_nesting(e::OpExpr, f::OpExpr, out, contracted, rd, memo)
    if _hoist_scalar_reduction(e)
        rd === nothing && return _faq_nesting(e, memo)
        lift = e.join === nothing && e.join_gates === nothing && e.expr_body !== nothing &&
            e.ranges !== nothing && !isempty(e.ranges)
        F = lift ? rd(_hoist_free_names!(Set{String}(), e, Set{String}())) : nothing
        if F !== nothing && !any(n -> n in contracted, F)
            S = String[s for s in out if s in F]
            if length(S) < length(out) && (isempty(S) || e.filter === nothing) &&
                    all(s -> (r = get(f.ranges, s, nothing); r isa IndexSetRef && isempty(r.of)), S)
                return 0
            end
        end
        return _faq_nesting(e, memo)
    end
    if _tpl_is_call(e)
        got = _call_body_reads(e)
        got === nothing && return _faq_nesting(e, memo)
        body, brd = got
        inner = rd === nothing ? (ns -> _hoist_reads(brd, ns)) :
            (ns -> (m = _hoist_reads(brd, ns); m === nothing ? nothing : rd(m)))
        return _hoist_nesting(body, f, out, contracted, inner, IdDict{OpExpr, Int}())
    end
    _hoist_plain(e) || return _faq_nesting(e, memo)
    d = 0
    eager = _hoist_eager_args(e)
    for (j, a) in enumerate(e.args)
        a isa OpExpr || continue
        d = max(d, j in eager ? _hoist_nesting(a, f, out, contracted, rd, memo) : _faq_nesting(a, memo))
    end
    return d
end
function _hoist_reads(brd, ns::Set{String})
    out = Set{String}()
    for n in ns
        m = brd(n)
        m === nothing && return nothing
        union!(out, m)
    end
    return out
end
_model_has_setup_join_reduction(equations) =
    _anyof(eq -> eq.lhs isa VarExpr && _is_setup_join_reduction(eq.rhs), equations)

# An ungated array `faq` whose body holds a nested reduction over build
# constants (a `rank_of_set` lookup's count, an `argmin` template's min and
# index search, any reduction the observed's cells cannot change) is a
# build-once table when it reads no state, no time and no scalar parameter,
# directly or through other observeds (the callers' part: `_dynamic_names`,
# `_parameter_readers`): the setup sweep fills it once and its readers gather it
# (an indicator sum in it is a binary search, `_geo_count_node`). Every range of
# it and of its nested reductions must be one the sweep loops over: a dense
# `[1, n]` range or an interval or derived index set (`_setup_range_ok`; without
# the registry, any index set). Under a plan without the construction-time
# compiled forms (the interpreter) it stays an observed.
function _is_setup_const_reduction(e, index_sets)
    (e isa OpExpr && _is_faq_op(e.op) && e.expr_body isa OpExpr) || return false
    (e.join === nothing && e.join_gates === nothing) || return false
    (e.output_idx !== nothing && !isempty(e.output_idx)) || return false
    _setup_compile_once_enabled() || return false
    _body_needs_general_eval(e) && return false
    _faq_nesting(e.expr_body::OpExpr, IdDict{OpExpr, Int}()) >= 1 || return false
    return _setup_ranges_ok(e, index_sets, IdDict{OpExpr, Nothing}())
end
function _setup_ranges_ok(e::OpExpr, index_sets, seen::IdDict{OpExpr, Nothing})
    haskey(seen, e) && return true
    seen[e] = nothing
    if _is_faq_op(e.op) && e.ranges !== nothing
        _allof(r -> _setup_range_ok(r, index_sets), collect(values(e.ranges))) || return false
    end
    _allof(a -> !(a isa OpExpr) || _setup_ranges_ok(a, index_sets, seen), _operands(e)) || return false
    # A template call loops over its body's ranges (call.jl).
    if _tpl_is_call(e)
        b = _call_inst_body(e)
        b isa OpExpr && !_setup_ranges_ok(b, index_sets, seen) && return false
    end
    for c in (e.expr_body, e.filter)
        c isa OpExpr && !_setup_ranges_ok(c, index_sets, seen) && return false
    end
    return true
end
function _setup_range_ok(r, index_sets)
    r isa AbstractVector && return length(r) == 2 && r[1] isa Integer && r[1] == 1 && r[2] isa Integer
    (r isa IndexSetRef && isempty(r.of)) || return false
    index_sets === nothing && return true
    s = get(index_sets, r.from, nothing)
    return s isa IndexSet && (s.kind == "interval" || (s.kind == "derived" && s.from_faq !== nothing))
end

function _model_has_setup_const_reduction(
        g::_DefGraph, index_sets, state_var_names::Set{String}
    )
    # Inspection also publishes parameter-dependent tables. Only the runtime
    # closure in _geometry_setup_vars excludes scalar parameter readers.
    moving = _dynamic_names(g, state_var_names)
    return _anyof(
        n -> !(n in moving) && _is_setup_const_reduction(g.defs[n], index_sets),
        collect(keys(g.defs))
    )
end

# The defined names that read a state or `t`, directly or through other
# definitions: never a build-once table. `t` counts only as a FREE read: a
# definition whose `faq` binds a loop index named `t` does not read time, so the
# direct readers of `t` are found with `free_variables` (which subtracts binders)
# and seeded themselves, rather than seeding `"t"` into the graph, whose reads
# count bound loop symbols. In a lane build, so do the parameters each lane has
# its own value of (`_range_lane_parameters`).
function _dynamic_names(g::_DefGraph, state_var_names::Set{String})
    own = _range_lane_parameters(_range_spec_now())
    moves(free) = "t" in free || _anyof(in(free), own)
    time_readers = Set{String}(n for (n, rhs) in g.defs if moves(free_variables(rhs)))
    return union!(_readers_of(g, union(state_var_names, time_readers)), time_readers)
end

# The defined names that read a scalar parameter, directly or through other
# definitions. A call may bring another value of it than the build had (`p` of
# `rhs!`, a `remake`), so none of them is filled at setup. A reduction gated by
# a `join` is the exception: no right-hand-side tier takes one, so it is filled
# at setup with the build's value of every parameter it reads. It and what reads
# a parameter through it alone are not among the names; the build records the
# parameter as read at the build (`_record_param_read`), and `rhs!` refuses
# another value of it (`_check_parameters`).
function _parameter_readers(g::_DefGraph, model::Model)
    out = Set{String}()
    stack = String[n for (n, v) in model.variables if v.type == ParameterVariable && !_is_array_shape(v.shape)]
    while !isempty(stack)
        for n in get(g.readers, pop!(stack), String[])
            (n in out || _is_gated_faq(g.defs[n])) && continue
            push!(out, n)
            push!(stack, n)
        end
    end
    return out
end
_is_gated_faq(e) = e isa OpExpr && _is_faq_op(e.op) && (e.join !== nothing || e.join_gates !== nothing)

# Build-once ARRAY observeds to materialize at setup: the gated / nested
# reductions (`_is_setup_join_reduction`, `_is_setup_const_reduction`) over
# inputs that read no state, plus the closure of array observeds that depend on
# them WITHOUT touching a state variable. Returns the set, the name → RHS map,
# the live-tainted names, and the names that a scalar parameter alone keeps out
# of the set (`_parameter_readers`), with what filling them would need: the
# right-hand side computes these, and the build publishes their values at its
# own parameters (`BuildInspection.setup_arrays`).
function _geometry_setup_vars(
        model::Model, g::_DefGraph, state_var_names::Set{String},
        live_params::Set{String}; index_sets = nothing
    )
    parametric = _parameter_readers(g, model)
    defs = g.defs
    refs_of(n) = g.reads[n]
    observed_here = Set{String}(observed_unknowns(model))
    is_arr_obs(n) = haskey(model.variables, n) && n in observed_here &&
        _is_array_shape(model.variables[n].shape)
    # Live taint: a var whose defining expression (transitively)
    # reads a `param_arrays` buffer is a LIVE-FIELD observed — its value changes
    # each refresh, so it CANNOT be a build-once setup const. `F_tgt = A_ij ⊗
    # F_src / A_j` mixes setup-const weights (A_ij/A_j) with a live field (F_src):
    # the weights materialize at setup, but F_tgt itself must stay a runtime
    # observed (inlined into its readers below), never pulled into setup where
    # F_src is unbound.
    tainted = _readers_of(g, live_params)
    # Whether a definition moves at run time: it reads a state or `t` through
    # any chain of observeds. A setup var is evaluated once, so it may be none
    # of these — a direct-reads-only test would let an observed that reads a
    # state-dependent observed into setup, where that observed is unbound
    # ("unbound name … in setup-time geometry").
    dynamic = _dynamic_names(g, state_var_names)
    mvars = Set{String}(keys(model.variables))
    # An array observed is build-once-SETUP-materializable only if it does NOT read a
    # COMPUTED SCALAR OBSERVED — a scalar-shaped observed carrying a defining equation
    # (in `defs`). The setup-time evaluator resolves const arrays, parameters,
    # const-op / loader-field / bin-buffer observeds (all seeded into the setup env)
    # and other setup arrays, but it cannot evaluate an arbitrary scalar-observed
    # equation. So an observed that mixes a build-once spatial field with such a
    # scalar — the Rothermel slope factor `phi_s = phi_s_coeff · tan_phi²` reads the
    # computed scalar `phi_s_coeff` — must stay in the ODE RHS, where it GATHERS the
    # build-once const array (`index(TerrainRegrid.dzdx, …)`, registered by the
    # geometry setup) per cell and reads the scalar through the normal
    # observed-substitution path. A reference to an ARRAY observed (e.g. the
    # value-invention bin buffers `src_bin`/`tgt_bin` a broad-phase `join` gates on,
    # pulled into setup by the backward pass below) does NOT block, so pure-geometry
    # regrid chains are unaffected — byte-identical.
    _is_scalar_computed_obs(f) =
        haskey(model.variables, f) && f in observed_here &&
        !_is_array_shape(model.variables[f].shape) && haskey(defs, f)
    # The exclusion is TRANSITIVE. An array observed that reads a computed scalar
    # observed is setup-ineligible (above); so is one that GATHERS an ineligible
    # array observed — `R0 = f(index(IR,…))` cannot materialize at setup when `IR`
    # (which reads the scalar Rothermel constant `eta_s`) is itself rejected, since
    # `IR` is never in the setup env. A DIRECT-refs-only check lets `R0` slip in (its
    # own refs carry no scalar observed) and materialize with a dangling `IR` gather.
    # Propagate the block through the array-observed graph so the whole tainted cone
    # (IR, R0, R, …) stays together in the ODE-RHS array-inline path — never a split.
    # A no-op (byte-identical) for a pure-geometry regrid: nothing there reads a
    # computed scalar observed, so the block set is empty and setup is unchanged.
    # Computed before the seeds, which it also screens: a seed reading a blocked
    # observed would be evaluated with that observed unbound. A definition the
    # setup compiler cannot source (`_setup_unsourced_index`) is blocked too, and
    # its readers with it.
    blocked = Set{String}()
    _saturate!() do   # SCALAR-OBSERVED BLOCK pass: transitive setup-ineligibility
        changed = false
        for (n, rhs) in defs
            (is_arr_obs(n) && !(n in blocked)) || continue
            refs = intersect(refs_of(n), mvars)
            if _anyof(_is_scalar_computed_obs, refs) || _anyof(f -> f in blocked, refs) ||
                    _setup_unsourced_index(rhs)
                push!(blocked, n); changed = true
            end
        end
        changed
    end
    excluded = union(tainted, dynamic, blocked)
    closure(following) = _setup_closure(g, mvars, is_arr_obs, excluded, following, index_sets)
    setup = closure(parametric)
    unmoved = isempty(parametric) ? setup : closure(Set{String}())
    return setup, copy(defs), tainted, setdiff(unmoved, setup)
end

# The setup seeds among the array observeds outside `excluded`, with their
# dependents (forward) and the array observeds they read (backward). A name in
# `following` is neither a seed nor a dependent; it is filled where a seed or a
# dependent reads it.
function _setup_closure(
        g::_DefGraph, mvars::Set{String}, is_arr_obs, excluded::Set{String},
        following::Set{String}, index_sets
    )
    defs = g.defs
    refs_of(n) = g.reads[n]
    setup = Set{String}()
    for (n, _) in defs
        (is_arr_obs(n) && !(n in excluded) && !(n in following)) || continue
        # A recurrence (esm-spec §4.3.1.1) reads its own earlier cells, so it is
        # materialized by its ordered sweep, never by a setup-time evaluation.
        n in refs_of(n) && continue
        # The pure-AST overlap area, or a rank table, over inputs that move with
        # no state, no time and no scalar parameter.
        (_is_setup_join_reduction(defs[n]) || _is_setup_const_reduction(defs[n], index_sets)) &&
            push!(setup, n)
    end
    _saturate!() do   # SETUP-FORWARD pass: state-free dependents of setup vars
        changed = false
        for (n, rhs) in defs
            (
                is_arr_obs(n) && !(n in setup) && !(n in excluded) && !(n in following) &&
                    !(n in refs_of(n))
            ) || continue
            if _anyof(f -> f in setup, intersect(refs_of(n), mvars))
                push!(setup, n); changed = true
            end
        end
        changed
    end
    # Backward pass: also materialize state-free array observeds REFERENCED BY a
    # setup var — the bin buffers a broad-phase `join` gates on (src_bin/tgt_bin),
    # which a setup aggregate reads but which are not themselves geometry-derived.
    # A `const`-op operand (an in-file `src_poly` / `tgt_poly` ring stack an
    # overlap-area template gathers per cell) is NOT pulled in here: it is build-time literal data
    # seeded into the setup env directly (and registered as a const_array for the
    # ODE), so it needs no `_materialize_geom_array` pass. A BARE-ALIAS observed
    # (`src_poly := mesh.src_poly`, a `VarExpr` def — the MPAS keyed-factor
    # re-exposure, esm-spec §4.6) is likewise NOT pulled in: it resolves to
    # build-time literal data under a second name, is registered as a const array by
    # the bare-alias pass, and is seeded into the setup env directly. Pulling it in
    # would hand `_materialize_geom_array` a bare `VarExpr` (no `output_idx` field)
    # and crash — a setup var reads the alias's value from `env`, it is not itself a
    # materialised aggregate.
    _saturate!() do   # SETUP-BACKWARD pass: state-free array observeds READ BY setup vars
        changed = false
        for n in collect(setup)
            for r in intersect(refs_of(n), mvars)
                (
                    is_arr_obs(r) && !(r in setup) && !(r in excluded) && haskey(defs, r) &&
                        !(r in refs_of(r)) &&
                        !_is_const_op(defs[r]) && !(defs[r] isa VarExpr)
                ) || continue
                push!(setup, r); changed = true
            end
        end
        changed
    end
    return setup
end

# Whether `e` reads an `index` whose array operand the setup compiler cannot
# source. `_geo_source` (geometry_compile.jl) takes a name, or an `index` slice
# of one; a `const` operand is accepted here as before. An observed declared
# without a shape (esm-spec §4.3.4) is promoted to the lifted form
# `c = faq_p index(faq_i a[i], p)`, whose operand is an array `faq`: its inner
# `faq` counts as a nested reduction, so it passed the const-reduction seed, and
# the setup sweep then refused it ("operand must be a build-time array ... in
# setup-time geometry"). Such a definition stays a run-time observed. Template
# bodies are not entered (their arrays are bound through `__arrarg`), only the
# call's bindings.
function _setup_unsourced_index(e)
    e isa OpExpr || return false
    if e.op == "index" && !isempty(e.args)
        b = e.args[1]
        while b isa OpExpr && (b::OpExpr).op == "index" && !isempty((b::OpExpr).args)
            b = (b::OpExpr).args[1]
        end
        (b isa VarExpr || _is_const_op(b)) || return true
    end
    _anyof(_setup_unsourced_index, e.args) && return true
    _setup_unsourced_index(e.expr_body) && return true
    _setup_unsourced_index(e.filter) && return true
    e.values !== nothing && _anyof(_setup_unsourced_index, e.values) && return true
    if _tpl_is_call(e) && e.bindings !== nothing
        _anyof(_setup_unsourced_index, collect(values(e.bindings))) && return true
    end
    return false
end

# Dependency order over the setup vars (A_ij before its row sums).
function _geom_setup_order(setup, defs)
    deps = Dict{String, Set{String}}(n => intersect(_referenced_var_names(defs[n]), setup) for n in setup)
    return _dependency_order(
        setup, n -> deps[n];
        on_cycle = _ -> throw(
            TreeWalkError(
                "E_TREEWALK_GEOMETRY_SETUP",
                "cyclic setup-time geometry dependency"
            )
        )
    )
end
