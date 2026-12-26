# ============================================================================
# `compiler = :mtk` — the ModelingToolkit compiler behind `esm_problem`
# (API_SPEC §5.8, esm-libraries-spec §2.5.2 and §2.5.10)
# ============================================================================
#
# `:mtk` is a specialty compiler: it runs only some documents, but it is the one
# that runs events and implicit equations (the constructs CONFORMANCE_SPEC §5.39
# has every other evaluator refuse with `unsupported_construct`). A continuous
# event becomes a root-found callback, a discrete event a periodic, preset or
# condition callback, and an implicit equation an algebraic constraint that
# `mtkcompile` solves away into an observed or leaves for a mass-matrix DAE
# solver. There is no provider seam, live forcing buffer, const-array channel or
# pushdown rewrite on this path, so a document fed by data is refused by name
# (`compiler_refused_rule`), as §2.5.10 requires.
#
# The build is
#
#     load → flatten → ModelingToolkit.System → mtkcompile → ODEProblem
#
# wrapped in the same `EsmProblem` every compiler returns. The compiled
# `ODEProblem`, with its events, mass matrix and observed equations, rides on the
# problem's right-hand side through the `_compiler_backend` seam
# (src/simulate.jl) and is what `solve` integrates. The document is prepared by
# the shared `_prepare_run` with this compiler's own refusals and without the
# tree-walk shape transforms (`algebraic_states_to_observeds`,
# `promote_downstream_shapes`), whose job `mtkcompile` does here.

const _MTK_SII = ModelingToolkit.SciMLBase.SymbolicIndexingInterface

# ---------------------------------------------------------------------------
# The compiled right-hand side
# ---------------------------------------------------------------------------

"""
    MTKCompiler

The `:mtk` build's right-hand side, and the carrier of everything the compiled
ModelingToolkit system owns that a bare `f!(du, u, p, t)` cannot express.

`<: Function` so it fits `EsmProblem.f!`; calling it evaluates the compiled
system's own `ODEFunction`, which is what makes `prob.f!(du, u, p, t)` mean the
same thing here as under `:native`. `EarthSciAST._compiler_backend` hands the
whole object back to the solve extension and to `observed_field`, which is how
the events, the mass matrix and the observed equations reach a run.

* `system` — the `mtkcompile`d `ModelingToolkit.System`.
* `prototype` — the `ODEProblem` built from it, with this document's parameter
  values already baked in and its events and mass matrix on it.
* `handles` — flattened ESM name → the symbolic object the COMPILED system
  carries for it (every unknown, observed and parameter it kept).
* `unknown_names` — the ESM name of each of the compiled system's unknowns, in
  state-vector order; `EsmProblem.var_map` is its inverse.
* `observed_names` — the ESM names the compiled system answers as OBSERVED.

**Solution indexing under this compiler is ModelingToolkit's own.** A solution
`solve` returns carries the COMPILED SYSTEM as its index provider, so it is read
with that system's symbols (`sol[sym]` for a `sym` out of `handles`, or the
sanitized `Symbol("Chem_A")`) — not with the flattened ESM spelling every other
compiler's `SymbolCache` answers. The ESM spelling reaches a caller through
`prob.var_map` (name → state-vector slot, which is what indexes `sol.u[i]`) and
through `observed_field`. The index provider stays the `System` because
ModelingToolkit's initialization reads `prob.f.sys` back as one.
"""
struct MTKCompiler{S, P} <: Function
    system::S
    prototype::P
    handles::Dict{String, Any}
    unknown_names::Vector{String}
    observed_names::Vector{String}
end

(f::MTKCompiler)(du, u, p, t) = f.prototype.f(du, u, p, t)
(f::MTKCompiler)(u, p, t) = f.prototype.f(u, p, t)

Base.show(io::IO, f::MTKCompiler) =
    print(
    io, "MTKCompiler(", length(f.unknown_names), " unknowns, ",
    length(f.observed_names), " observed)"
)

EarthSciAST._compiler_backend(f::MTKCompiler) = f

# ---------------------------------------------------------------------------
# Refusals
# ---------------------------------------------------------------------------
#
# `_refuse_rule` raises `compiler_refused_rule` for the compiler in force, in
# the one shape esm-libraries-spec §2.5.10 fixes and the compiler-agreement tier
# reads back: `compiler=:mtk refuses '<rule>': <reason>`. Every refusal here
# names a rule and says what to build with instead. None of them is a fallback:
# nothing in this file quietly builds a different program.

_mtk_refuse(rule, reason) = EarthSciAST._refuse_rule(rule, reason)

const _MTK_TRY_INSTEAD =
    "Build it with compiler=:native (the universally fast default), or with " *
    "compiler=:interpreter to check that build; `:mtk` is a specialty " *
    "compiler that runs only some documents"

# The keyword surface `esm_problem` accepts and this compiler cannot honour.
# Checked BEFORE the load, because the answer does not depend on the document
# and making the caller wait through a load to hear it is a worse diagnostic.
function _mtk_refuse_unsupported_inputs(req::EarthSciAST._ProblemRequest)
    providers = req.providers
    const_arrays, param_arrays = req.const_arrays, req.param_arrays
    if providers !== nothing && !isempty(providers)
        k = String(first(sort!([String(x) for x in keys(providers)])))
        _mtk_refuse(
            k,
            "it is a DATA-FED parameter — `providers` supplies its field through " *
                "the loader seam, and this compiler has none: a ModelingToolkit " *
                "`System` carries symbols and equations, so a loaded field would have " *
                "to be frozen into the system as a constant (a const provider) or " *
                "rewritten in a live buffer at a refresh cadence (a discrete one), " *
                "and neither has a lowering here. $_MTK_TRY_INSTEAD"
        )
    end
    for (label, reg) in (("const_arrays", const_arrays), ("param_arrays", param_arrays))
        isempty(reg) && continue
        k = String(first(sort!([String(x) for x in keys(reg)])))
        _mtk_refuse(
            k,
            "it is supplied as $label data, and this compiler has no array-data " *
                "channel: the ModelingToolkit lowering resolves every name against " *
                "the flattened document's own variables, so an array handed in at " *
                "the call would never be read. $_MTK_TRY_INSTEAD"
        )
    end
    EarthSciAST._any_runtime_arrays(req.runtime_array_parameters) && _mtk_refuse(
        "(the document)",
        "`runtime_array_parameters` asks for shaped parameters to be " *
            "live forcing buffers, and this compiler carries every parameter as a " *
            "ModelingToolkit symbol, with no buffer to hold one. $_MTK_TRY_INSTEAD"
    )
    req.pushdown_rewrite && _mtk_refuse(
        "(the document)",
        "`pushdown_rewrite = true` asks for the projection-pushdown desugar, " *
            "whose whole purpose is to gate a PROVIDER's fetch to an invented index " *
            "set — and this compiler has no provider seam to gate. $_MTK_TRY_INSTEAD"
    )
    return nothing
end

# File-level constructs `flatten` does not carry into the `FlattenedSystem`
# this compiler lowers, so building without a refusal would drop them. Runs as
# `_prepare_run`'s file refusal, in place of the tree-walk build's.
function _mtk_refuse_unsupported_file(file::EarthSciAST.EsmFile, _strip_taken)
    # A coupling-level event (esm-spec §9.6.6): not an event of any model, so it
    # never reaches the system's event lists.
    for entry in EarthSciAST.expand_coupling_imports(file)
        entry isa EarthSciAST.CouplingEvent || continue
        _mtk_refuse(
            entry.name === nothing ? "(unnamed coupling event)" : String(entry.name),
            "it is a coupling-level $(entry.event_type) event, and this compiler " *
                "lowers only the events a model declares. $_MTK_TRY_INSTEAD"
        )
    end
    return nothing
end

# esm-spec §11.4.2 (esm 2.5.0): an initialization equation holds at t0 only,
# so one that reads a state's trajectory outside `ic` (`D(x) ~ -(x - ic(x))/tau`)
# is refused with `ic_reads_state` under this compiler too. The rest of the
# initialization system rides into ModelingToolkit as `initialization_eqs`
# (`ModelingToolkit.System(flat)`), whose initialization solves it.
_mtk_refuse_ic_trajectory_reads(flat::FlattenedSystem) =
    EarthSciAST._refuse_flat_ic_trajectory_reads(flat)

# The first operator in `e` that `_esm_to_symbolic` has no arm for, or `nothing`.
function _mtk_unlowered_op(e::EsmExpr)
    found = Ref{Union{Nothing, String}}(nothing)
    EarthSciAST.foreach_subexpr_once(e) do x
        found[] === nothing && x isa OpExpr && !(x.op in _MTK_LOWERED_OPS) &&
            (found[] = x.op)
    end
    return found[]
end

# The first equation of `flat` using an operator `_esm_to_symbolic` has no arm
# for, with that operator, or `nothing`. An `ic` left-hand side is routed out of
# the lowering (`_split_ic_equations`), so only its operand is scanned there.
function _mtk_first_unlowered_op(flat::FlattenedSystem)
    for eq in flat.equations
        lhs = eq.lhs
        lhs_sides = lhs isa OpExpr && lhs.op == "ic" ? lhs.args : (lhs,)
        for side in (lhs_sides..., eq.rhs)
            op = _mtk_unlowered_op(side)
            op === nothing || return (eq, op)
        end
    end
    return nothing
end

# Document-level constructs the ODE lowering cannot express. Each one is found
# by looking for it, never by catching a failure: a refusal that is really a
# swallowed bug would make this compiler look like it covers less than it does
# while hiding that something is broken.
function _mtk_refuse_unsupported_document(flat::FlattenedSystem)
    # A CONTINUOUS SPATIAL DIMENSION. `ModelingToolkit.System` is the ODE
    # constructor and this binding has no PDE constructor. A DISCRETIZED spatial
    # document — one whose stencil is already a `faq` over an index set — has no
    # spatial IV and goes straight through. The predicate is `_has_spatial_ivs`,
    # the one `ModelingToolkit.System(flat)` enforces; the list is only for the
    # message.
    if _has_spatial_ivs(flat)
        ivs = [String(iv) for iv in flat.independent_variables if iv != :t]
        _mtk_refuse(
            _mtk_first_rule_label(flat),
            "the document declares the continuous spatial independent variable" *
                (length(ivs) == 1 ? " " : "s ") * join(ivs, ", ") * ", so it is a PDE. " *
                "This compiler builds the ODE `ModelingToolkit.System` and has no PDE " *
                "lowering. Discretize the document (a `faq` stencil over an index " *
                "set) first. $_MTK_TRY_INSTEAD"
        )
    end

    # A WIENER-NOISE PARAMETER (`update.kind = "wiener"`) makes the document an
    # SDE. The lowering here builds the ODE `ModelingToolkit.System` and has no
    # `@brownians` form, so it would read the noise as an ordinary constant
    # parameter. No compiler in this binding integrates an SDE, so the message
    # points at none.
    # A PARAMETER RECOMPUTED BY ITS OWN UPDATE RULE: a symbolic `expression`
    # under `schedule`/`condition`/`crossing` (esm-spec §5.4). The lowering reads
    # every parameter as a constant, so it would run frozen at its default.
    for name in sort!(collect(keys(flat.discrete_parameters)))
        for rule in EarthSciAST._update_rules(flat.discrete_parameters[name])
            rule.kind != "wiener" && rule.expression !== nothing && _mtk_refuse(
                name,
                "its `$(rule.kind)` update recomputes it from an expression, and " *
                    "this compiler has no lowering of a parameter update: it would " *
                    "hold the parameter at its default. $_MTK_TRY_INSTEAD"
            )
        end
    end

    if !isempty(flat.brownian_parameters)
        _mtk_refuse(
            String(first(keys(flat.brownian_parameters))),
            "it is a Wiener-noise parameter (`update.kind = \"wiener\"`), so the " *
                "document is an SDE. This compiler builds the ODE " *
                "`ModelingToolkit.System` and has no lowering of a noise source to an " *
                "SDE system, so it would integrate the noise as a constant. No " *
                "compiler in this binding runs an SDE"
        )
    end

    for eq in flat.equations
        # `D(<expression>)`. esm-spec calls an equation whose LHS is a time
        # derivative of an EXPRESSION implicit, not a derivative (it credits no
        # state), and `mtkcompile` rejects it outright: "Differential(t)(a + b)
        # is present in the system but a + b is not an unknown". Named here so
        # the refusal says which equation and why, instead of surfacing MTK's
        # message about a symbol the document never wrote.
        # AN ARRAY-VALUED MAKEARRAY REGION. `_build_makearray` fills each region
        # with ONE scalar, broadcast over it; a region whose value is itself an
        # array (an `faq` over the region, esm-spec §4.3.2 — the stencil an
        # operator's derived document writes for a lifted equation) has no
        # such fill, and building it failed inside Symbolics with a
        # `MethodError` that named neither the rule nor the reason.
        _mtk_array_region_value(eq.rhs) && _mtk_refuse(
            _mtk_equation_label(eq),
            "its right-hand side holds a `makearray` whose region value is itself " *
                "an array (an `faq` over the region); this compiler fills a region " *
                "with one scalar and has no lowering of an array-valued region. " *
                _MTK_TRY_INSTEAD
        )
        lhs = eq.lhs
        if lhs isa OpExpr && lhs.op == "D" && length(lhs.args) == 1 &&
                !(lhs.args[1] isa VarExpr) &&
                !(lhs.args[1] isa OpExpr && (lhs.args[1]::OpExpr).op == "index")
            _mtk_refuse(
                _mtk_equation_label(eq),
                "its left-hand side is the time derivative of an EXPRESSION, not " *
                    "of an unknown, so it credits no state. ModelingToolkit has no " *
                    "unknown to differentiate and rejects the system; rewrite it as a " *
                    "residual on the unknowns (an implicit equation, which this " *
                    "compiler does run) or introduce the sum as its own unknown"
            )
        end
        # A CAUSAL SELF-REFERENCE (esm-spec §4.3.1.1): an equation defining an
        # array whose RHS reads `index(V, …)` of itself. Its value is the
        # ordered sweep, cell by cell along one axis; a ModelingToolkit system
        # has no ordered sweep, and handing it `V ~ f(V)` would make it an
        # algebraic system solved to a tolerance, which the construct is not.
        target = EarthSciAST._recurrence_lhs_target(lhs)
        if target !== nothing &&
                EarthSciAST.recurrence_self_reference_kind(first(target), eq.rhs) === :indexed
            _mtk_refuse(
                first(target),
                "it is a causal self-reference (esm-spec §4.3.1.1): its definition " *
                    "reads earlier cells of itself, so its value is an ordered sweep " *
                    "along one axis. A ModelingToolkit system has no ordered sweep; it " *
                    "would treat the definition as an algebraic system solved to a " *
                    "tolerance, which is a different computation. $_MTK_TRY_INSTEAD"
            )
        end
    end
    _mtk_refuse_ic_outside_start_scope(flat)

    # A DATA-FED parameter (a `data` update) with no provider passed — one
    # passed is refused before the load. This compiler has no loader seam, so
    # it would hold the parameter at its default. After the `ic` check, which
    # names the more specific rule when an initial value reads one.
    for name in sort!(collect(keys(flat.parameters)))
        EarthSciAST._is_data_fed(flat.parameters[name]) && _mtk_refuse(
            name,
            "it is a DATA-FED parameter (a `data` update), and this compiler has " *
                "no loader seam: it would hold the parameter at its default. " *
                _MTK_TRY_INSTEAD
        )
    end

    # AN OPERATOR THE LOWERING HAS NO ARM FOR, named with its equation rather
    # than raised from inside `ModelingToolkit.System`. Last, so every refusal
    # above that names a more specific rule keeps precedence.
    unlowered = _mtk_first_unlowered_op(flat)
    if unlowered !== nothing
        eq, op = unlowered
        _mtk_refuse(
            _mtk_equation_label(eq),
            "it uses the operator `$(op)`, which this compiler has no lowering " *
                "for. $_MTK_TRY_INSTEAD"
        )
    end
    return nothing
end

# esm-spec §11.4.2 under this compiler. An `ic` right-hand side is evaluated
# once, at the start of the run, and may not read a state, directly or through
# observeds: refused with `ic_reads_state`, as the native build refuses it,
# rather than handed to ModelingToolkit, which would evaluate it with the
# state's own starting value. One that reads the independent variable `t` or a
# data-fed parameter, directly or through observeds, is refused by name: this
# compiler hands the initial value to ModelingToolkit as a symbolic default,
# and nothing here pins the time that default is evaluated at to the run's
# start (a data-fed parameter holds its `sample_time` value there, not its
# value at the start, esm-libraries-spec §2.5.2), nor evaluates it again when
# a `remake` moves the start.
function _mtk_refuse_ic_outside_start_scope(flat::FlattenedSystem)
    ics = Tuple{String, Any}[(String(first(p)), last(p)) for p in flat.field_ics]
    for eq in flat.equations
        lhs = eq.lhs
        (
            lhs isa OpExpr && lhs.op == "ic" && length(lhs.args) == 1 &&
                lhs.args[1] isa VarExpr
        ) || continue
        push!(ics, ((lhs.args[1]::VarExpr).name, eq.rhs))
    end
    isempty(ics) && return nothing
    # `state_variables` also holds every arrayed observed that materializes
    # into a buffer (esm-libraries-spec §4.7.5 step 4); an observed is not a
    # state, and an `ic` may read a state-free one.
    states = Set{String}(
        n for n in keys(flat.state_variables) if !haskey(flat.observed_variables, n)
    )
    data_fed = Set{String}(f.name for f in flat.loader_fields)
    for (n, v) in flat.parameters
        EarthSciAST._is_data_fed(v) && push!(data_fed, n)
    end
    defs = Dict{String, Any}()
    for eq in flat.equations
        eq.lhs isa VarExpr || continue
        n = (eq.lhs::VarExpr).name
        haskey(flat.observed_variables, n) && !haskey(defs, n) && (defs[n] = eq.rhs)
    end
    for (target, rhs) in ics
        seen = Set{String}()
        walk(e, chain) = for m in sort!(collect(EarthSciAST._referenced_var_names(e)))
            m in states && throw(EarthSciAST._ic_reads_state_error(target, chain, m))
            m == "t" && _mtk_refuse(
                "ic($(target))",
                "its right-hand side reads the independent variable `t`" *
                    (isempty(chain) ? "" : " through the observed '$(first(chain))'") *
                    ", which an initial value reads at the start of the run (esm-spec " *
                    "§11.4.2); this compiler hands the initial value to ModelingToolkit " *
                    "as a symbolic default and does not pin that time. $_MTK_TRY_INSTEAD"
            )
            m in data_fed && _mtk_refuse(
                "ic($(target))",
                "its right-hand side reads the data-fed parameter '$m'" *
                    (isempty(chain) ? "" : " through the observed '$(first(chain))'") *
                    ", which an initial value reads at its value at the start of the " *
                    "run (esm-spec §11.4.2); this compiler hands the initial value to " *
                    "ModelingToolkit as a symbolic default over the parameter's " *
                    "construction-time value. $_MTK_TRY_INSTEAD"
            )
            if haskey(defs, m) && !(m in seen)
                push!(seen, m)
                walk(defs[m], String[chain; m])
            end
        end
        walk(rhs, String[])
    end
    return nothing
end

# Whether any `makearray` in the tree has a region value that is an array.
function _mtk_array_region_value(expr)::Bool
    found = false
    EarthSciAST.foreach_subexpr(expr) do x
        found && return
        x isa OpExpr && x.op == "makearray" && x.values !== nothing &&
            any(EarthSciAST._is_array_producer, x.values) && (found = true)
    end
    return found
end

# A rule label for one equation: the name it DEFINES, component-qualified the
# way the document spells it, which is the identity `CompilerRuleRecord.rule`
# carries under every other compiler.
function _mtk_equation_label(eq::Equation)
    lhs = eq.lhs
    if lhs isa VarExpr
        return lhs.name
    elseif lhs isa OpExpr
        op = lhs::OpExpr
        if op.op in ("D", "ic") && length(op.args) >= 1
            inner = op.args[1]
            inner isa VarExpr && return string(op.op, "(", inner.name, ")")
            inner isa OpExpr && (inner::OpExpr).op == "index" &&
                !isempty((inner::OpExpr).args) &&
                (inner::OpExpr).args[1] isa VarExpr &&
                return string(op.op, "(", ((inner::OpExpr).args[1]::VarExpr).name, ")")
        elseif op.op == "faq" && op.expr_body !== nothing
            return _mtk_equation_label(Equation(op.expr_body, eq.rhs))
        elseif op.op == "index" && !isempty(op.args) && op.args[1] isa VarExpr
            return (op.args[1]::VarExpr).name
        end
        return string(op.op, "(…)")
    end
    return "(unnamed equation)"
end

_mtk_first_rule_label(flat::FlattenedSystem) =
    isempty(flat.equations) ?
    (
        isempty(flat.state_variables) ? "(the document)" :
        String(first(keys(flat.state_variables)))
    ) :
    _mtk_equation_label(flat.equations[1])

# ---------------------------------------------------------------------------
# Names: the flattened ESM spelling ⇄ the compiled system's symbols
# ---------------------------------------------------------------------------
#
# `_build_var_dict` sanitizes `Chem.A` to the Julia identifier `Chem_A`, because
# the `@variables` macro it goes through builds Julia AST and a dot is not an
# identifier character. Everything this compiler hands back to a caller — the
# problem's `var_map`, `compiler_report`, `observed_field`, a refusal's rule —
# is in the DOCUMENT'S spelling, so the two have to be mapped back, and the map
# is by NAME rather than by symbol identity: the symbols this file can see are
# the ones the compiled system kept, which carry metadata the ones originally
# built for the document do not.
#
# Two flattened names that sanitize to the SAME identifier (`a.b` and `a_b`)
# would make the map ambiguous, so that is a refusal rather than a coin flip.
function _mtk_name_reversal(flat::FlattenedSystem)
    rev = Dict{Symbol, String}()
    for reg in (flat.state_variables, flat.observed_variables, flat.parameters)
        for name in keys(reg)
            s = String(name)
            key = Symbol(replace(s, '.' => '_'))
            prior = get(rev, key, nothing)
            (prior === nothing || prior == s) || _mtk_refuse(
                s,
                "it and '$prior' both sanitize to the ModelingToolkit symbol " *
                    "`$key` — a dot is not a Julia identifier character, so the " *
                    "lowering replaces it with an underscore and the two names " *
                    "collide. Rename one of them. $_MTK_TRY_INSTEAD"
            )
            rev[key] = s
        end
    end
    return rev
end

# One compiled symbol's flattened ESM name, or `nothing` for a symbol the
# document did not declare (nothing this file builds produces one, but a
# ModelingToolkit pass may introduce its own and it must not be reported under
# a document name it does not have).
function _mtk_esm_name(sym, rev::Dict{Symbol, String})
    u = Symbolics.unwrap(sym)
    if SymUtils.iscall(u) && SymUtils.operation(u) === getindex
        args = SymUtils.arguments(u)
        base = _mtk_esm_name(args[1], rev)
        base === nothing && return nothing
        idx = Int[Int(Symbolics.value(a)) for a in args[2:end]]
        return EarthSciAST._cell_key(base, idx)
    end
    return get(rev, Symbol(ModelingToolkit.getname(u)), nothing)
end

# The ESM names of a compiled system's unknowns, in state-vector order, and the
# `var_map` that inverts them.
function _mtk_unknown_names(system, rev::Dict{Symbol, String})
    names = String[]
    var_map = Dict{String, Int}()
    for (i, u) in enumerate(ModelingToolkit.unknowns(system))
        nm = _mtk_esm_name(u, rev)
        nm === nothing && (nm = string(u))
        push!(names, nm)
        var_map[nm] = i
    end
    return names, var_map
end

# ---------------------------------------------------------------------------
# Initial conditions that are really GUESSES
# ---------------------------------------------------------------------------
#
# An ESM `ic(v) ~ value` rides into the ModelingToolkit system as `v`'s initial
# condition, which is right for a state the compiled system still integrates.
# For a state `mtkcompile` SOLVED AWAY — the whole point of an implicit equation
# — it is not: `2*s - 4 = 0` determines `s = 2`, and an initial condition of 1
# next to it is an over-determined initialization the solver reports as
# `ReturnCode.InitialFailure` rather than a value. In DAE terms the document's
# `ic` on an algebraically determined variable IS a guess: the number to start
# the consistent-initialization solve from, not a constraint on its answer.
#
# So: an initial condition whose variable is the left-hand side of an OBSERVED
# equation of the COMPILED system — the variables `mtkcompile` eliminated —
# moves to `guesses`, where the initialization uses it and the residual decides
# the value. Nothing else moves. `initial_conditions` also holds every
# parameter's default and a state the system still integrates, and both stay
# exactly where they are, which is every ordinary document.
#
# An ARRAY is keyed by the whole array while the observed equations name its
# cells, so an array moves when every one of its cells was eliminated. One
# that was only partly eliminated keeps its initial condition: moving it would
# silently start the integrated cells from nothing, where keeping it lets an
# inconsistent eliminated cell fail the initialization loudly.
function _mtk_ics_to_guesses!(system)
    ics = getfield(system, :initial_conditions)
    (ics isa AbstractDict && !isempty(ics)) || return String[]
    eliminated = Set{Any}(
        Symbolics.unwrap(oe.lhs)
            for oe in ModelingToolkit.observed(system)
    )
    isempty(eliminated) && return String[]
    guesses = getfield(system, :guesses)
    moved = Any[]
    for (var, val) in collect(pairs(ics))
        _mtk_eliminated(Symbolics.unwrap(var), eliminated) || continue
        push!(moved, (var, val))
    end
    isempty(moved) && return String[]
    for (var, val) in moved
        delete!(ics, var)
        guesses isa AbstractDict && (guesses[var] = val)
    end
    return String[string(var) for (var, _) in moved]
end

# esm-spec §11.4.3 "Declared defaults": the default of an ODE state is its
# known starting value, which ModelingToolkit holds fixed as an initial
# condition, UNLESS an equation of the initialization system is in solved form
# for that state (`_ic_role`): then the default yields, and it moves to
# `guesses`, the starting point of the solve. An explicit initial condition is
# never overridden: an equation solved for its target is not explicit in it.
function _mtk_init_defaults_to_guesses!(system, flat::FlattenedSystem, handles, op, var_map, u0)
    isempty(flat.initialization_equations) && return String[]
    explicit = Set{String}(first(p) for p in flat.field_ics)
    names = Set{String}()
    covered = Dict{String, Set{CartesianIndex}}()
    sizes = EarthSciAST._index_set_sizes(flat.index_sets)
    isobs = n -> haskey(flat.observed_variables, n)
    for eq in flat.initialization_equations
        role = EarthSciAST._ic_role(eq; isobserved = isobs)
        t = role.target
        t === nothing && continue
        cells = EarthSciAST._ic_cover_cells(role.oriented.rhs, sizes)
        if cells !== nothing
            union!(get!(covered, t, Set{CartesianIndex}()), CartesianIndex.(Tuple.(cells)))
        elseif t in explicit
            continue
        end
        push!(names, t)
    end
    # Supplied ODE values are constraints even when there is no default.
    # Algebraic values only seed the solve.
    if !isempty(covered) && u0 !== nothing
        supplied = EarthSciAST._ic_supplied_slots(var_map, length(var_map), u0)
        for eq in flat.equations
            role, name = EarthSciAST._lhs_role(eq.lhs)
            role === :derivative && haskey(covered, name) || continue
            for I in covered[name]
                key = EarthSciAST._cell_key(name, Tuple(I))
                get(var_map, key, 0) in supplied || continue
                throw(
                    SimulateError(
                        "the initialization system is over-determined: $key is both supplied and solved for",
                        EarthSciAST.ERROR_CODES.IC_SYSTEM_UNBALANCED
                    )
                )
            end
        end
    end
    ics = getfield(system, :initial_conditions)
    (ics isa AbstractDict && !isempty(ics)) || return String[]
    targets = Dict{Any, String}(
        Symbolics.unwrap(handles[n]) => n for n in names if haskey(handles, n)
    )
    # An array unknown's handles are its cells; its initial condition is keyed
    # by the whole array.
    for (hn, h) in handles
        br = findfirst('[', hn)
        br === nothing && continue
        name = hn[1:prevind(hn, br)]
        name in names || continue
        x = Symbolics.unwrap(h)
        SymUtils.iscall(x) && SymUtils.operation(x) === getindex &&
            (targets[SymUtils.arguments(x)[1]] = name)
    end
    isempty(targets) && return String[]
    guesses = getfield(system, :guesses)
    moved = String[]
    for (var, val) in collect(pairs(ics))
        name = get(targets, Symbolics.unwrap(var), nothing)
        name === nothing && continue
        delete!(ics, var)
        # Only cells determined by solved equations yield their defaults.
        if haskey(covered, name)
            defaults = SymUtils.unwrap_const(val)
            for I in CartesianIndices(defaults)
                I in covered[name] && continue
                # The system keys arrays as a whole. The problem accepts cells.
                key = EarthSciAST._cell_key(name, Tuple(I))
                op[handles[key]] = defaults[I]
            end
        end
        guesses isa AbstractDict && !haskey(guesses, var) && (guesses[var] = val)
        push!(moved, string(var))
    end
    return moved
end

function _mtk_eliminated(v, eliminated::Set{Any})
    v in eliminated && return true
    SymUtils.symtype(v) <: AbstractArray || return false
    cells = Symbolics.scalarize(v)
    return !isempty(cells) &&
        all(c -> Symbolics.unwrap(c) in eliminated, cells)
end

# ---------------------------------------------------------------------------
# Parameter overrides
# ---------------------------------------------------------------------------
#
# `esm_problem`'s `p` binds parameters at BUILD under every compiler; here they
# are baked into the `ODEProblem`'s parameter object, which is also why this
# compiler classifies every parameter `:structural` (see `_mtk_param_classes`).
# Keys may be spelled locally (`k`) or namespaced (`Chem.k`), exactly as the
# native path spells them — the resolution is the SAME helper, so the two
# compilers cannot drift on which key names which parameter.
function _mtk_resolve_overrides(flat::FlattenedSystem, overrides::AbstractDict)
    isempty(overrides) && return Dict{String, Any}()
    names = Set{String}(String(k) for k in keys(flat.parameters))
    normalized, unknown, ambiguous, collisions =
        EarthSciAST.canonicalize_keys(Any, EarthSciAST.NameTable(names), overrides)
    isempty(collisions) || throw(
        SimulateError(
            EarthSciAST._override_collision_message(
                "esm_problem(...; compiler = :mtk, p)", "parameter",
                first(sort!(collect(collisions), by = first))...
            ),
            ERROR_CODES.OVERRIDE_KEY_CONFLICT
        )
    )
    isempty(unknown) || throw(
        SimulateError(
            "esm_problem(...; compiler = :mtk, p): no parameter named " *
                join(("'" * k * "'" for k in sort(unknown)), ", ") *
                " in the flattened document (keys may be local or namespaced). Known: " *
                EarthSciAST._elide_names(sort(collect(names))),
            ERROR_CODES.UNKNOWN_OVERRIDE_KEY
        )
    )
    isempty(ambiguous) || throw(
        SimulateError(
            "esm_problem(...; compiler = :mtk, p): ambiguous parameter key(s) " *
                join(
                (
                    "'" * k * "' (matches " * join(sort(v), ", ") * ")"
                        for (k, v) in sort(collect(ambiguous), by = first)
                ), "; "
            ) *
                "; spell the namespaced name.",
            ERROR_CODES.OVERRIDE_KEY_AMBIGUOUS
        )
    )
    out = Dict{String, Any}()
    for (name, value) in normalized
        # An ARRAY-shaped parameter is a single scalar symbol in this lowering
        # (`_build_var_dict` builds every parameter with `@parameters`), so
        # inline array data has nowhere to land. Named rather than dropped.
        value isa AbstractArray && _mtk_refuse(
            name,
            "its override is INLINE ARRAY DATA (esm-spec §6.6.2), and this " *
                "compiler carries every parameter as one scalar ModelingToolkit " *
                "symbol, so the column has nowhere to land. $_MTK_TRY_INSTEAD"
        )
        out[name] = value
    end
    return out
end

# Every declared parameter is `:structural` under this compiler, and the class
# is the truth about the build rather than a way of saying no: the value is read
# at BUILD, where `mtkcompile`'s alias elimination can see it, and it is baked
# into the compiled `ODEProblem`'s parameter object. `remake(prob; p = …)` swaps
# `EsmProblem.p`, which under `:mtk` is ModelingToolkit's own opaque parameter
# carrier and not a slot vector this package can address — so a changed
# parameter here is an explicit rebuild, which is exactly what `:structural`
# means and what its refusal tells the caller to do.
_mtk_param_classes(flat::FlattenedSystem) =
    Dict{String, Symbol}(String(k) => :structural for k in keys(flat.parameters))

# `param_map` is this package's "name => slot of `p`" reader, and ModelingToolkit's
# parameter object has no such slots. An empty map (rather than a `MethodError`
# several frames into `remake`) lets `remake_parameters` reach the class refusal
# above, which is the message a caller can act on.
EarthSciAST.param_map(::ModelingToolkit.MTKParameters) = Dict{String, Int}()

# ---------------------------------------------------------------------------
# The build
# ---------------------------------------------------------------------------

# The per-rule record (API_SPEC §5.8). Under `:native` a tier names which arm of
# the cascade took a rule; there is no cascade here, so a tier names WHAT
# `mtkcompile` DID WITH IT — which is the system-level decision a caller of this
# compiler wants back, above all the one `:native` and `:interpreter` can never
# report: an algebraic variable ELIMINATED into an observed equation.
#
#   :mtk_differential   an unknown of the compiled system with a `D(v) ~ …`
#   :mtk_algebraic      an unknown of the compiled system left in a residual —
#                       a mass-matrix DAE row, which is what an implicit
#                       equation becomes when tearing cannot solve it away
#   :mtk_eliminated     solved away by structural simplification; its value is
#                       an observed equation of the compiled system
#   :mtk_observed       an ESM observed the compiled system answers as observed
#   :mtk_continuous_event / :mtk_discrete_event   lowered to a callback
function _mtk_report(flat::FlattenedSystem, system, rev::Dict{Symbol, String}, document_passes)
    rules = EarthSciAST.CompilerRuleRecord[]
    tally = Dict{Symbol, Int}()
    bump!(k) = (tally[k] = get(tally, k, 0) + 1)

    kept = Dict{String, Bool}()          # ESM name => is it a compiled unknown
    for u in ModelingToolkit.unknowns(system)
        nm = _mtk_esm_name(u, rev)
        nm === nothing || (kept[nm] = true)
    end
    differential = Set{String}()
    for eq in ModelingToolkit.equations(system)
        lhs = Symbolics.unwrap(eq.lhs)
        SymUtils.iscall(lhs) || continue
        SymUtils.operation(lhs) isa Symbolics.Differential || continue
        nm = _mtk_esm_name(SymUtils.arguments(lhs)[1], rev)
        nm === nothing || push!(differential, nm)
    end
    observed_names = String[]
    for oe in ModelingToolkit.observed(system)
        nm = _mtk_esm_name(oe.lhs, rev)
        nm === nothing || push!(observed_names, nm)
    end
    observed_set = Set{String}(observed_names)

    # One record per DECLARED name, at the granularity the document writes:
    # a scalar name once, an array name once per cell (its cells can land
    # differently — a Dirichlet boundary cell is eliminated where an interior
    # one is integrated).
    _cells(name) = begin
        hits = [k for k in keys(kept) if _mtk_cell_of(k) == name]
        append!(hits, [k for k in observed_set if _mtk_cell_of(k) == name])
        sort!(unique!(hits))
    end
    for name in keys(flat.state_variables)
        targets = haskey(kept, name) || name in observed_set ? [name] : _cells(name)
        isempty(targets) && (targets = [name])
        for nm in targets
            tier = get(kept, nm, false) ?
                (nm in differential ? :mtk_differential : :mtk_algebraic) :
                (nm in observed_set ? :mtk_eliminated : :mtk_dropped)
            bump!(tier)
            push!(
                rules, EarthSciAST.CompilerRuleRecord(
                    nm, :equation, tier
                )
            )
        end
    end
    for name in keys(flat.observed_variables)
        haskey(flat.state_variables, name) && continue
        targets = name in observed_set ? [name] : _cells(name)
        isempty(targets) && (targets = [name])
        for nm in targets
            tier = nm in observed_set ? :mtk_observed :
                get(kept, nm, false) ? :mtk_differential : :mtk_dropped
            bump!(tier)
            push!(
                rules, EarthSciAST.CompilerRuleRecord(
                    nm, :observed, tier
                )
            )
        end
    end
    for (i, ev) in enumerate(flat.continuous_events)
        bump!(:mtk_continuous_event)
        push!(
            rules, EarthSciAST.CompilerRuleRecord(
                _mtk_event_label("continuous_events", ev, i), :event,
                :mtk_continuous_event
            )
        )
    end
    for (i, ev) in enumerate(flat.discrete_events)
        bump!(:mtk_discrete_event)
        push!(
            rules, EarthSciAST.CompilerRuleRecord(
                _mtk_event_label("discrete_events", ev, i), :event,
                :mtk_discrete_event
            )
        )
    end
    tally[:mtk_unknowns] = length(ModelingToolkit.unknowns(system))
    tally[:mtk_observed_equations] = length(ModelingToolkit.observed(system))
    tally[:mtk_equations] = length(ModelingToolkit.equations(system))
    passes = EarthSciAST._document_pass_records(document_passes)
    return EarthSciAST.CompilerReport(:mtk, rules, tally, passes)
end

# `"M.u[3]"` → `"M.u"`; a scalar name is its own stem.
function _mtk_cell_of(key::AbstractString)
    parsed = EarthSciAST._parse_cell_key(String(key))
    return parsed === nothing ? String(key) : parsed[1]
end

function _mtk_event_label(kind::AbstractString, ev, i::Int)
    nm = hasproperty(ev, :name) ? getproperty(ev, :name) : nothing
    return string(
        kind, "[", nm === nothing || isempty(String(nm)) ?
            string(i) : String(nm), "]"
    )
end

"""
    EarthSciAST._mtk_problem(input, req::EarthSciAST._ProblemRequest) -> EsmProblem

`esm_problem(input, tspan; compiler = :mtk, …)`. See the file header for what
this compiler is for and what it refuses.
"""
function EarthSciAST._mtk_problem(input, req::EarthSciAST._ProblemRequest)
    # Every refusal below goes through `_refuse_rule`, which names the compiler
    # in force — so the whole build runs under the `:mtk` plan.
    return EarthSciAST._with_compiler_plan(EarthSciAST._plan_for(:mtk)) do
        _mtk_problem_impl(input, req)
    end
end

function _mtk_problem_impl(input, req::EarthSciAST._ProblemRequest)
    _mtk_refuse_unsupported_inputs(req)
    span = req.span
    prep = EarthSciAST._prepare_run(
        input; metaparameters = req.metaparameters, base_path = req.base_path,
        model_name = req.model_name, refuse_file = _mtk_refuse_unsupported_file, refuse_flat = _mtk_refuse_ic_trajectory_reads
    )
    flat = prep.flat
    EarthSciAST._refuse_parameter_definitions(
        flat.equations,
        merge(flat.state_variables, flat.observed_variables, flat.parameters)
    )
    merged_renames = EarthSciAST.OrderedDict{String, String}(EarthSciAST._merged_renames(prep))
    # The run document is metadata only: output naming and CF coordinates, the
    # §2.2 `solver` block, the equation count `show` prints, and the component
    # set `observed_field`'s bare-name rule reads. The SYSTEM is what is built.
    run_file = EarthSciAST._run_file(
        prep; init = EarthSciAST.Equation[], shape_transforms = false
    )
    # Expand surviving template references first, so the operator scan below
    # sees what the lowering will (`System` expands too; a second call is a
    # no-op).
    flat = EarthSciAST.expand_flattened_refs(flat)
    _mtk_refuse_unsupported_document(flat)

    overrides = EarthSciAST._resolve_merged_renames(
        merged_renames,
        Dict{String, Any}(
            String(k) => EarthSciAST._coerce_inline_value(v)
                for (k, v) in req.p
        )
    )
    u0 = req.u0
    u0 = u0 === nothing || isempty(merged_renames) ? u0 :
        (
            u0 isa AbstractDict ?
            EarthSciAST._resolve_merged_renames(merged_renames, u0) : u0
        )

    rev = _mtk_name_reversal(flat)
    resolved = _mtk_resolve_overrides(flat, overrides)

    # ESM → ModelingToolkit, then the structural compile. `model_name`, once
    # selected above, names the compiled system, which is what
    # ModelingToolkit's printing shows.
    name = req.model_name === nothing ? :esm : Symbol(req.model_name)
    system = ModelingToolkit.mtkcompile(ModelingToolkit.System(flat; name = name))

    # An `ic` on a variable the compile solved away is a GUESS, not a
    # constraint (see `_mtk_ics_to_guesses!`).
    _mtk_ics_to_guesses!(system)
    # A declared default of a state an initialization equation is solved for
    # is a starting point, never a constraint (esm-spec §11.4.3).
    op = Dict{Any, Any}()
    handles = _mtk_handles(system, rev)
    unknown_names, var_map = _mtk_unknown_names(system, rev)
    _mtk_init_defaults_to_guesses!(system, flat, handles, op, var_map, u0)

    # The parameter overrides bind here: `op` is ModelingToolkit's merged
    # initial-value / parameter map, so a value named in `p` is what the
    # compiled problem — and every `ic` expression that reads it — sees.
    for (pname, value) in resolved
        sym = get(handles, pname, nothing)
        sym === nothing && _mtk_refuse(
            pname,
            "it is a declared parameter of the document, but the compiled " *
                "ModelingToolkit system no longer carries it — structural " *
                "simplification folded it away, so an override could not reach the " *
                "right-hand side. $_MTK_TRY_INSTEAD"
        )
        op[sym] = value
    end
    prototype = ModelingToolkit.SciMLBase.ODEProblem(system, op, span)

    observed_names = String[]
    for oe in ModelingToolkit.observed(system)
        nm = _mtk_esm_name(oe.lhs, rev)
        nm === nothing || push!(observed_names, nm)
    end

    f! = MTKCompiler(system, prototype, handles, unknown_names, observed_names)

    u0_built = prototype.u0 === nothing ? Float64[] :
        Vector{Float64}(prototype.u0)
    u0_run = EarthSciAST._seed_u0(u0_built, var_map, u0, req.seed_ic!)

    req.inspect === nothing || EarthSciAST._take_inspection!(req.inspect)
    products = EarthSciAST.BuildProducts()
    document_passes = Dict{String, Int}()
    prep.document_passes === nothing || merge!(document_passes, prep.document_passes)
    products.compiler_report = _mtk_report(flat, system, rev, document_passes)
    merge!(
        products.params, Dict{String, Float64}(
            k => Float64(v) for (k, v) in resolved if v isa Real
        )
    )
    param_classes = _mtk_param_classes(flat)
    merge!(products.param_classes, param_classes)
    req.inspect === nothing || EarthSciAST._publish_inspection!(req.inspect, products)

    # The problem's own callbacks (§2.5.4). There are no PROVIDER refresh
    # callbacks on this path — a data-fed document is refused above — so the set
    # is the streaming-output one: an output-sink callback and a checkpoint
    # callback, each a solve-time callback that DiffEq composes with the
    # compiled system's own event callbacks rather than replacing them.
    cbs = EarthSciAST._problem_callbacks(req, nothing)
    dm = req.materialize_out === nothing ? EarthSciAST.DiscreteMaterializer() :
        req.materialize_out
    prob = EarthSciAST.EsmProblem(;
        f!, u0 = u0_run, tspan = span, p = prototype.p, var_map, dm,
        n_equations = EarthSciAST._doc_equation_count(run_file),
        buffer_time = Ref(req.sample_time),
        output_meta = EarthSciAST.derive_output_meta(run_file), run_file,
        param_classes, build = EarthSciAST._ProblemBuild(products),
        callback = cbs.callback, tstops = cbs.tstops, save_everystep = cbs.save_everystep,
        sinks = cbs.sinks, lifecycle_sinks = cbs.lifecycle_sinks, merged_renames
    )
    cbs.prob_ref[] = prob
    return prob
end

# Flattened ESM name → the symbol the COMPILED system carries for it, for every
# unknown, observed and parameter it kept.
function _mtk_handles(system, rev::Dict{Symbol, String})
    handles = Dict{String, Any}()
    for u in ModelingToolkit.unknowns(system)
        nm = _mtk_esm_name(u, rev)
        nm === nothing || (handles[nm] = u)
    end
    for oe in ModelingToolkit.observed(system)
        nm = _mtk_esm_name(oe.lhs, rev)
        nm === nothing || (handles[nm] = oe.lhs)
    end
    for pr in ModelingToolkit.parameters(system)
        nm = _mtk_esm_name(pr, rev)
        nm === nothing || (handles[nm] = pr)
    end
    return handles
end

# ---------------------------------------------------------------------------
# The run: the compiled system's own ODEProblem
# ---------------------------------------------------------------------------
#
# What `solve(prob, alg; …)` integrates. The prototype is remade rather than
# rebuilt so the events, the mass matrix, the observed function and the
# initialization data the compile produced ride into every run; `u0` and
# `tspan` are what a run varies, and `u0` is the problem's SEEDED vector (the
# document's initial conditions, then the caller's), in the compiled system's
# own unknown order because `var_map` was built from it. A parameter carrier
# installed by `remake(prob; p = …)` (ModelingToolkit's own object — a `Dict`
# override is refused as `:structural`) rides in too, or the run would silently
# keep the build's parameters.
function EarthSciAST._backend_ode_problem(b::MTKCompiler, prob, tspan)
    pkw = prob.p === b.prototype.p ? (;) : (; p = prob.p)
    b.prototype.u0 === nothing &&
        return ModelingToolkit.SciMLBase.remake(b.prototype; tspan = tspan, pkw...)
    return ModelingToolkit.SciMLBase.remake(
        b.prototype;
        u0 = copy(prob.u0), tspan = tspan, pkw...
    )
end

# ---------------------------------------------------------------------------
# `observed_field` out of the compiled system's observed equations
# ---------------------------------------------------------------------------
#
# The §5.8 resolution rule, unchanged: an EXACT flattened name, or a BARE name
# on a document with exactly one component. What differs is where the value
# comes from — this package's build-time observed graph knows nothing about a
# ModelingToolkit build, so the answer is the compiled system's own observed
# equation, evaluated through its generated observed function.
#
# Without a state, STATE-FREE only, which is the same contract `:native`
# answers under: an observed whose value depends on an unknown is not a
# build-time field, and reporting its value at the seeded state would be a
# number the name does not mean. The check is symbolic (the equation's
# variables against the compiled unknowns), so it does not depend on what u0
# happens to hold. Given `u` (in the compiled system's unknown order, the
# order `prob.u0` has) and `t`, the observed is read at that state and time.
function EarthSciAST._backend_observed_field(
        b::MTKCompiler, prob,
        name::AbstractString;
        u = nothing, t = nothing, shaped::Bool = false
    )
    want = get(prob.merged_renames, String(name), String(name))
    target = _mtk_resolve_field_name(b, prob, want, String(name))
    cells = target isa AbstractVector ? last.(target) : [target]
    # The state set and the observed definitions are properties of the SYSTEM,
    # so they are built once for the whole read rather than once per cell — a
    # shaped field is thousands of cells on a real document.
    unknown_set = Set{Any}(
        Symbolics.unwrap(u)
            for u in ModelingToolkit.unknowns(b.system)
    )
    defs = Dict{Any, Any}()
    for oe in ModelingToolkit.observed(b.system)
        defs[Symbolics.unwrap(oe.lhs)] = oe.rhs
    end
    syms = Any[]
    for nm in cells
        sym = get(b.handles, nm, nothing)
        sym === nothing && throw(
            SimulateError(
                "observed_field: '$name' resolved to '$nm', which the compiled " *
                    "ModelingToolkit system does not carry",
                ERROR_CODES.OBSERVED_FIELD_UNAVAILABLE
            )
        )
        # Given a state, the observed is read AT it, as under `:native`.
        dep = u === nothing ? _mtk_state_dependency(sym, unknown_set, defs) : nothing
        dep === nothing || throw(
            SimulateError(
                "observed_field: '$name' is not a BUILD-TIME field — the compiled " *
                    "system's observed equation for it depends on the state '$dep', so " *
                    "its value is a function of the trajectory. Read it off a solution " *
                    "instead",
                ERROR_CODES.OBSERVED_FIELD_UNAVAILABLE
            )
        )
        push!(syms, sym)
    end
    # ONE generated observed function for the whole field, never one per cell.
    # esm-libraries-spec §2.5.10 puts every evaluation a compiler performs for
    # the problem under the same rule as the right-hand side, and a build that
    # GENERATED A FUNCTION per output cell is the thing that rule exists to
    # refuse; SymbolicIndexingInterface takes a vector of symbols and returns
    # one function that answers the whole row.
    vals = _MTK_SII.observed(b.system, syms)(
        u === nothing ? prob.u0 : u, prob.p,
        t === nothing ? prob.tspan[1] : t
    )
    values = Float64[Float64(v) for v in vals]
    shaped || return values
    extents = target isa AbstractVector ? _mtk_observed_extents(target, name) : Int[]
    return EarthSciAST._shape_observed_values(values, extents)
end

# The scalar name or the (coordinate, name) pairs of a shaped observed.
# Raises the same `SimulateError` the native reader raises for a
# name that is not a build-time-evaluable observed of this document.
function _mtk_resolve_field_name(
        b::MTKCompiler, prob, want::String,
        spelled::String
    )
    isobs(nm) = nm in b.observed_names
    # CELLS FIRST. An array-valued observed is answered as BOTH the whole array
    # (its defining equation's left-hand side is the `Symbolics.Arr`) and its
    # scalarized elements, so the bare stem is in `observed_names` too — and
    # reading THAT gives one value of array type where the caller asked for the
    # field. The cells are the field; the stem only names it.
    cells = _mtk_field_cells(b, want)
    isempty(cells) || return cells
    isobs(want) && return want

    if !occursin('.', want)
        # BARE name (§5.8): only on a single-component document, and the
        # candidates are named when it is refused.
        comps = Set{String}()
        for nm in b.observed_names
            stem = _mtk_cell_of(nm)
            push!(
                comps, occursin('.', stem) ?
                    String(rsplit(stem, '.'; limit = 2)[1]) : ""
            )
        end
        cands = sort!(
            unique!(
                String[
                    _mtk_cell_of(nm) for nm in b.observed_names
                        if occursin('.', _mtk_cell_of(nm)) &&
                        String(
                            rsplit(
                                _mtk_cell_of(nm), '.';
                                limit = 2
                            )[2]
                        ) == want
                ]
            )
        )
        if length(comps) == 1 && !isempty(cands)
            qualified = first(cands)
            cells = _mtk_field_cells(b, qualified)
            isempty(cells) || return cells
            isobs(qualified) && return qualified
        elseif length(comps) > 1 && !isempty(cands)
            throw(
                SimulateError(
                    "observed_field: '$spelled' is a bare name and this problem has " *
                        "$(length(comps)) components ($(join(sort!(collect(comps)), ", "))); " *
                        "qualify it as one of: $(join(cands, ", "))",
                    ERROR_CODES.AMBIGUOUS_OUTPUT_NAME
                )
            )
        end
    end
    throw(
        SimulateError(
            "observed_field: '$spelled' is not a build-time-evaluable observed of " *
                "the prepared document. compiler=:mtk answers out of the compiled " *
                "ModelingToolkit system's OBSERVED equations; this name is not one of " *
                "them (a state the system integrates is read off the solution, not here)",
            ERROR_CODES.OBSERVED_FIELD_UNAVAILABLE
        )
    )
end

# `"M.f"` → its cells in ROW-MAJOR order, the order the Python
# `np.ndindex` and Rust enumeration agree on.
function _mtk_field_cells(b::MTKCompiler, stem::String)
    hits = Tuple{Vector{Int}, String}[]
    for nm in b.observed_names
        parsed = EarthSciAST._parse_cell_key(nm)
        parsed === nothing && continue
        parsed[1] == stem || continue
        push!(hits, (parsed[2], nm))
    end
    return sort!(hits; by = first)  # row-major: last index varies fastest
end

function _mtk_observed_extents(cells, name)
    lo = copy(first(first(cells)))
    hi = copy(lo)
    for (indices, _) in cells
        length(indices) == length(lo) || throw(
            SimulateError(
                "observed_field: '$name' has compiled cells of different ranks",
                ERROR_CODES.ARRAY_SHAPE_MISMATCH
            )
        )
        lo .= min.(lo, indices)
        hi .= max.(hi, indices)
    end
    extents = hi .- lo .+ 1
    prod(extents) == length(cells) || throw(
        SimulateError(
            "observed_field: '$name' does not cover a rectangular array",
            ERROR_CODES.ARRAY_SHAPE_MISMATCH
        )
    )
    return extents
end

# STATE DEPENDENCE, symbolically: the name of an unknown the observed equation
# for `sym` reaches, or `nothing` when it reaches none. Walks
# observed-into-observed, so a chain that ends at a state is caught at any
# depth; the visited set makes a cyclic registry terminate rather than recur
# (`mtkcompile` does not produce one, but this must not be the thing that hangs
# if it ever did). Symbolic rather than numeric, so the answer does not depend
# on what `u0` happens to hold.
function _mtk_state_dependency(sym, unknown_set::Set{Any}, defs::Dict{Any, Any})
    seen = Set{Any}()
    stack = Any[Symbolics.unwrap(sym)]
    while !isempty(stack)
        cur = pop!(stack)
        cur in seen && continue
        push!(seen, cur)
        rhs = get(defs, cur, nothing)
        rhs === nothing && continue
        for v in Symbolics.get_variables(rhs)
            uv = Symbolics.unwrap(v)
            uv in unknown_set && return string(uv)
            # An ARRAY unknown is scalarized: its element is the unknown, and a
            # read of the whole array names the base, so test both.
            if SymUtils.iscall(uv) && SymUtils.operation(uv) === getindex
                any(x -> isequal(x, uv), unknown_set) && return string(uv)
            end
            uv in seen || push!(stack, uv)
        end
    end
    return nothing
end
