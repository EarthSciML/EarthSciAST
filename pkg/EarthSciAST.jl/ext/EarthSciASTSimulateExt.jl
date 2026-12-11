"""
    EarthSciASTSimulateExt

The SciML plumbing for [`EsmProblem`](@ref), loaded automatically when
`SciMLBase` is in the session.

esm-libraries-spec §2.5 gives the simulation surface one noun and one verb, and
§4 of `API_SPEC.md` makes the SciML spellings canonical. This extension is what
makes them literally the SciML ones: it specializes `SciMLBase.__init` and
`SciMLBase.__solve` on an `EsmProblem`, so the standard entry points —
`solve`, `init`, `step!`, `solve!`, `remake`, `EnsembleProblem` — work on it
directly, and a solution is a real `ODESolution` carrying a real
`SciMLBase.ReturnCode` and indexed by variable name through
SymbolicIndexingInterface.

Kept out of the base package per §2.5.9: CONSTRUCTING an `EsmProblem` must
not require the solver, so `ODEProblem` / `solve` / `ReturnCode` stay behind a
weak dependency. Only `solve` / `init` / `solve!` need this extension.

The algorithm itself (e.g. `Tsit5`) comes from the caller's own solver package
(OrdinaryDiffEq*); `solve(prob, alg)` dispatches into it.
"""
module EarthSciASTSimulateExt

using EarthSciAST: EarthSciAST, EsmProblem, SimulateError, DEFAULT_SIM_RELTOL,
    DEFAULT_SIM_ABSTOL, callbacks, param_map, sink_open!, sink_close!
import SciMLBase

# SymbolicIndexingInterface reaches us through SciMLBase (which `using`s it), so
# it needs no weakdep/trigger of its own — an extension may only load its own
# declared triggers, and requiring the user to `using SymbolicIndexingInterface`
# to get a working `solve` would be an absurd trigger to hang this on.
const SII = SciMLBase.SymbolicIndexingInterface

# --------------------------------------------------------------------------- #
# The core's callback-composition seam (`_callback_set`), now that `CallbackSet`
# is reachable. A problem with 0 or 1 callbacks never gets here.
# --------------------------------------------------------------------------- #
EarthSciAST._callback_set(cbs::AbstractVector) = SciMLBase.CallbackSet(cbs...)

# The core's internal solve bridge (`run_inline_tests` and friends), routed through
# the ONE public solve path so there is no second mechanism.
EarthSciAST._solve_problem(prob::EsmProblem, alg; kwargs...) =
    SciMLBase.solve(prob, alg; kwargs...)

# --------------------------------------------------------------------------- #
# §2.5.7 — a solution is indexed BY VARIABLE NAME, not by position in the state
# vector: the flattened state ordering is an implementation detail that coupling
# can change. `SymbolCache` is the SymbolicIndexingInterface "system" the
# `ODEFunction` carries, so `sol[Symbol("Chem.A")]`, `variable_symbols(sol)` and
# `getsym` all work on the real `ODESolution`.
#
# Names are the `var_map` keys verbatim, including the element encoding of an
# array state (`Symbol("M.psi[3,4]")`), so the SII spelling and the `var_map`
# spelling never diverge. Built once per problem and memoized on it.
#
# A problem whose flatten recorded `merged_variable_renames` gets the cache
# wrapped in `_MergedRenameIndex`, so a name an `operator_compose` merge DELETED
# still reads the survivor's row (CONFORMANCE_SPEC §5.35, `output_selection`).
# --------------------------------------------------------------------------- #

# Forwards every SymbolicIndexingInterface query to the `SymbolCache` through
# `symbolic_container` and overrides only the lookups a name read goes through:
# `is_variable`, `variable_index`, `observed` for expression reads, and
# `get_all_timeseries_indexes` for classifying those reads by time series.
# The exact name wins; a merged-away spelling is consulted only for a name the
# cache does not carry. `variable_symbols` is NOT overridden, so the deleted
# spelling is never listed as a variable of the system: resolving a read must
# not invent a name the flattened system does not declare.
struct _MergedRenameIndex{C}
    cache::C
    renames::Dict{Symbol, Symbol}
end
SII.symbolic_container(s::_MergedRenameIndex) = s.cache
_resolve_merged(s::_MergedRenameIndex, sym) =
    (sym isa Symbol && !SII.is_variable(s.cache, sym)) ? get(s.renames, sym, sym) : sym
_resolve_merged(s::_MergedRenameIndex, sym::AbstractArray) = map(x -> _resolve_merged(s, x), sym)
_resolve_merged(s::_MergedRenameIndex, sym::Tuple) = map(x -> _resolve_merged(s, x), sym)

_scoped_symbol(x) = nothing
_scoped_symbol(x::Symbol) = x
function _scoped_symbol(ex::Expr)
    Meta.isexpr(ex, :., 2) || return nothing
    prefix = _scoped_symbol(ex.args[1])
    field = ex.args[2]
    prefix === nothing && return nothing
    field isa QuoteNode && field.value isa Symbol || return nothing
    return Symbol(prefix, ".", field.value)
end

function _resolve_merged(s::_MergedRenameIndex, ex::Expr)
    name = _scoped_symbol(ex)
    if name !== nothing
        target = _resolve_merged(s, name)
        SII.is_variable(s.cache, target) && return target
    end
    return Expr(ex.head, map(x -> _resolve_merged(s, x), ex.args)...)
end

SII.is_variable(s::_MergedRenameIndex, sym) =
    SII.is_variable(s.cache, _resolve_merged(s, sym))
SII.variable_index(s::_MergedRenameIndex, sym) =
    SII.variable_index(s.cache, _resolve_merged(s, sym))
SII.get_all_timeseries_indexes(s::_MergedRenameIndex, sym) =
    SII.get_all_timeseries_indexes(s.cache, _resolve_merged(s, sym))

SII.observed(s::_MergedRenameIndex, expr) =
    SII.observed(s.cache, _resolve_merged(s, expr))

function _symbol_cache(prob::EsmProblem)
    cached = prob.symcache[]
    cached === nothing || return cached
    n = length(prob.u0)
    vars = Symbol[Symbol("u[", i, "]") for i in 1:n]
    for (name, i) in prob.var_map
        1 <= i <= n && (vars[i] = Symbol(name))
    end
    # Parameter SYMBOLS come from the build's own `p` ordering (`param_map`), so
    # `parameter_symbols(prob)` reports the same names `remake(prob; p = …)`
    # accepts. Parameter VALUE access (`getp`) is not wired: the carrier is a
    # `NamedTuple`, which SII has no `parameter_values` method for — read a
    # value through `prob.p` / `param_map(prob.p)` instead.
    pm = prob.p === nothing ? Dict{String, Int}() : param_map(prob.p)
    psyms = Vector{Symbol}(undef, length(pm))
    ok = true
    for (name, i) in pm
        1 <= i <= length(psyms) ? (psyms[i] = Symbol(name)) : (ok = false)
    end
    ok || (psyms = Symbol[Symbol(k) for k in sort!(collect(keys(pm)))])
    iv = Symbol(prob.output_meta.time_dim)
    sc = SII.SymbolCache(vars, psyms, iv)
    sys = isempty(prob.merged_renames) ? sc :
        _MergedRenameIndex(
            sc, Dict{Symbol, Symbol}(
                Symbol(k) => Symbol(v)
                for (k, v) in prob.merged_renames
            )
        )
    prob.symcache[] = sys
    return sys
end

# A compiler that built its own SciML program integrates THAT program: `:mtk`
# compiles a ModelingToolkit `System` whose events, mass matrix and observed
# equations ride on its own `ODEProblem`, and reassembling one here out of the
# right-hand side alone would drop every one of them. `nothing` — which is
# every `:native` / `:interpreter` / `:xla` build — takes the ordinary path below.
#
# `_ode_derivatives` is empty for every compiler but `:xla`, whose compiled
# right-hand side cannot be forward-differentiated and so carries its own
# finite-difference `jac` / `tgrad` (src/compiler_xla.jl). Hung on the
# `ODEFunction` here, every `solve` of such a Problem gets a Jacobian it can
# build, whichever algorithm and `autodiff` setting the caller named.
function _ode_problem(prob::EsmProblem, tspan)
    backend = EarthSciAST._compiler_backend(prob.f!)
    backend === nothing ||
        return EarthSciAST._backend_ode_problem(backend, prob, tspan)
    return SciMLBase.ODEProblem(
        SciMLBase.ODEFunction(
            prob.f!; sys = _symbol_cache(prob),
            EarthSciAST._ode_derivatives(prob)...
        ),
        copy(prob.u0), tspan, prob.p
    )
end

# --------------------------------------------------------------------------- #
# Per-run keyword resolution.
#
# §2.5.4, the one genuinely ambiguous point in the design, settled deliberately:
# a `callback` argument to `solve` REPLACES the problem's callback set entirely.
# It does not append, merge, or wrap. `callback = nothing` is a MEANINGFUL
# replacement (drop the problem's callbacks for this run), which is why the test
# is `haskey`, not `!== nothing`.
#
# `tstops` is not a callback and does not follow that rule: the problem's
# refresh/output anchors are solver stops the callbacks NEED, so a caller's
# `tstops` unions with them rather than replacing them.
# --------------------------------------------------------------------------- #
function _run_kwargs(prob::EsmProblem; kwargs...)
    kw = Dict{Symbol, Any}(kwargs)
    # esm-spec §2.2.2: caller > the document's `solver` block > binding default.
    # `haskey` is what makes the first step expressible — a caller who named no
    # tolerance is distinguishable from one who passed the default value, which
    # is exactly the distinction the document sits in the middle of. Resolved
    # per field, so a document declaring only `reltol` leaves `abstol` on the
    # default (the same per-field fall-through §6.6.4 uses).
    #
    # These are INTEGRATION tolerances. The `tolerance` object an assertion is
    # COMPARED at (§6.6.4) is a different quantity on its own chain and is not
    # touched here.
    let solver = EarthSciAST._document_solver(prob)
        haskey(kw, :reltol) ||
            (
            kw[:reltol] = something(
                solver === nothing ? nothing : solver.reltol,
                DEFAULT_SIM_RELTOL
            )
        )
        haskey(kw, :abstol) ||
            (
            kw[:abstol] = something(
                solver === nothing ? nothing : solver.abstol,
                DEFAULT_SIM_ABSTOL
            )
        )
    end
    if haskey(kw, :callback)
        kw[:callback] === nothing && delete!(kw, :callback)
    else
        cb = callbacks(prob)
        cb === nothing || (kw[:callback] = cb)
    end
    ts = collect(Float64, prob.tstops)
    haskey(kw, :tstops) && (
        ts = EarthSciAST._union_tstops(
            ts, collect(Float64, kw[:tstops])
        )
    )
    isempty(ts) ? delete!(kw, :tstops) : (kw[:tstops] = ts)
    haskey(kw, :saveat) && kw[:saveat] === nothing && delete!(kw, :saveat)
    # Streaming-output mode (streaming-output-sinks RFC §16.5): the sink owns
    # persistence, so stop the solver accumulating the dense RAM trajectory —
    # keep only the start/end points. A caller who asks for `save_everystep`
    # explicitly wins.
    if !prob.save_everystep && !haskey(kw, :save_everystep)
        kw[:save_everystep] = false
        kw[:save_start] = true
        kw[:save_end] = true
    end
    return kw
end

_need_alg(alg) = alg === nothing && throw(
    SimulateError(
        "solving an EsmProblem needs an ODE algorithm: pass `alg = Tsit5()` " *
            "(and `using OrdinaryDiffEqTsit5`)",
        EarthSciAST.ERROR_CODES.INVALID_ARGUMENT
    )
)

# --------------------------------------------------------------------------- #
# `init` / `__init` — §2.5.6. `step!` and `solve!` then come free: what we hand
# back IS the solver package's own integrator.
#
# NOTE the sink lifecycle: `__solve` opens and closes the problem's sinks around
# the run. A caller who drives `init` / `step!` themselves owns that lifecycle
# and must call `sink_open!` / `sink_close!` around their loop.
# --------------------------------------------------------------------------- #
function SciMLBase.__init(prob::EsmProblem, alg = nothing, args...; kwargs...)
    EarthSciAST._refuse_stripped(prob, "init")
    _need_alg(alg)
    EarthSciAST._prepare_run!(prob, prob.tspan[1])
    return SciMLBase.init(
        _ode_problem(prob, prob.tspan), alg, args...;
        _run_kwargs(prob; kwargs...)...
    )
end

function SciMLBase.__solve(prob::EsmProblem, alg = nothing, args...; kwargs...)
    EarthSciAST._refuse_stripped(prob, "solve")
    _need_alg(alg)
    # Sink lifecycle: open each sink (declares its store dims/coords/chunk-shard
    # grid ONCE) BEFORE the run — the output callback's own `initialize` may
    # write at t0 during `init` — and close each (flush + end-of-run manifest)
    # AFTER, in a `finally` so a solver error still finalizes a partially-written
    # store into a readable, restartable state.
    ls = prob.lifecycle_sinks
    isempty(ls) || foreach(sink_open!, ls)
    try
        EarthSciAST._prepare_run!(prob, prob.tspan[1])
        # `solve` on the underlying problem rather than `init` + `solve!`. For
        # every ordinary problem the two are the same thing — that is what
        # SciMLBase's own `solve` does — but they differ on a problem with NO
        # unknown to integrate, which is what a document whose every state the
        # compiler solved away leaves (a scalar implicit equation under `:mtk`
        # is exactly that: the residual determines the value and nothing is
        # integrated). `init` hands back OrdinaryDiffEq's NULL integrator,
        # whose `solve!` returns `nothing`; `solve` builds the empty solution
        # the caller can still read observeds off.
        return SciMLBase.solve(
            _ode_problem(prob, prob.tspan), alg, args...;
            _run_kwargs(prob; kwargs...)...
        )
    finally
        isempty(ls) || foreach(sink_close!, ls)
    end
end

# `EsmProblem` is deliberately NOT a subtype of `SciMLBase.AbstractDEProblem`:
# the type is defined in the core package, which has no SciMLBase dependency
# (§2.5.9). SciMLBase's generic `solve`/`init` therefore do not cover it, so
# these two thin methods route the standard entry points into the `__solve` /
# `__init` specializations above — the same two-layer shape SciMLBase uses
# internally. `alg` may be positional (the SciML spelling) or a keyword.
function SciMLBase.solve(prob::EsmProblem, args...; alg = nothing, kwargs...)
    a, rest = _split_alg(alg, args)
    return SciMLBase.__solve(prob, a, rest...; kwargs...)
end

function SciMLBase.init(prob::EsmProblem, args...; alg = nothing, kwargs...)
    a, rest = _split_alg(alg, args)
    return SciMLBase.__init(prob, a, rest...; kwargs...)
end

_split_alg(alg, args) = isempty(args) ? (alg, ()) :
    (
        alg === nothing ? (first(args), Base.tail(args)) :
        throw(SimulateError("`alg` was passed both positionally and by keyword", EarthSciAST.ERROR_CODES.INVALID_ARGUMENT))
    )

# --------------------------------------------------------------------------- #
# `remake` — §2.5.5. The logic lives in the core (it needs no solver); this is
# the canonical SciML spelling forwarding to it, so `remake(prob; p = …)` works
# in a session that has `using OrdinaryDiffEq` WITHOUT EarthSciAST exporting a
# competing `remake` of its own.
# --------------------------------------------------------------------------- #
SciMLBase.remake(prob::EsmProblem; kwargs...) = EarthSciAST.remake(prob; kwargs...)

# --------------------------------------------------------------------------- #
# `EnsembleProblem` — §2.5.8: a Problem plus a per-trajectory rewrite, solved as
# a family. The canonical form for parameter sweeps, Monte Carlo over declared
# distributions, and perturbed initial conditions.
#
#     ens = EnsembleProblem(prob, (p, i, repeat) -> remake(p; p = Dict("k" => ks[i])))
#     sols = solve(ens, Tsit5(), EnsembleSerial(); trajectories = length(ks))
#
# The rewrite is SciMLBase's `prob_func`, so its signature follows the loaded
# SciMLBase: `(prob, i, repeat)` under SciMLBase 2, `(prob, ctx)` under SciMLBase
# 3 (`ctx.sim_id` is the trajectory index, `ctx.repeat` the repeat count).
#
# `safetycopy = false` because `remake` already returns a fresh problem sharing
# only what a substitution cannot invalidate; deep-copying an `EsmProblem` would
# clone the compiled RHS and BREAK the aliasing between the live forcing buffers
# and the closure that reads them.
# --------------------------------------------------------------------------- #
SciMLBase.EnsembleProblem(
    prob::EsmProblem, rewrite; safetycopy::Bool = false,
    kwargs...
) =
    SciMLBase.EnsembleProblem(
    prob; prob_func = rewrite, safetycopy = safetycopy,
    kwargs...
)

end # module EarthSciASTSimulateExt
