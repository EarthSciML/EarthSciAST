using EarthSciAST
using EarthSciAST: ASTExpr as ESMExpr
using Test
using JSON3

include("testutils.jl")  # _op builder + TESTUTILS_REPO_ROOT

# Helpers for building expressions inside tests (on top of testutils.jl's _op).
const _N = EarthSciAST.NumExpr
const _V = EarthSciAST.VarExpr
_deriv(name) = _op("D", _V(name); wrt = "t")
# Two expressions compared as canonical JSON (testutils.jl `canonical_expr_json`).
_cj(x) = canonical_expr_json(x)
# A faq node as a decoded JSON value, for the expected expressions below.
_jfaq(body, idx, ranges) = Dict{String, Any}(
    "op" => "faq", "args" => Any[], "expr" => body, "output_idx" => Any[idx...],
    "ranges" => Dict{String, Any}(k => Any[lo, hi] for (k, lo, hi) in ranges)
)
_jop(op, args...; kw...) =
    Dict{String, Any}("op" => op, "args" => Any[args...], (String(k) => v for (k, v) in kw)...)

# Locate a flattened equation whose LHS dependent variable matches `dep`.
function _find_eq(flat::FlattenedSystem, dep::String)
    for eq in flat.equations
        if eq.lhs isa EarthSciAST.OpExpr && eq.lhs.op == "D" &&
                !isempty(eq.lhs.args) && eq.lhs.args[1] isa EarthSciAST.VarExpr &&
                (eq.lhs.args[1]::EarthSciAST.VarExpr).name == dep
            return eq
        end
        if eq.lhs isa EarthSciAST.VarExpr && eq.lhs.name == dep
            return eq
        end
    end
    return nothing
end

# Does an ASTExpr tree contain a VarExpr whose name matches `target`?
function _uses_var(expr::EarthSciAST.ASTExpr, target::String)
    if expr isa EarthSciAST.VarExpr
        return expr.name == target
    elseif expr isa EarthSciAST.OpExpr
        return any(a -> _uses_var(a, target), expr.args)
    end
    return false
end

# Does an ASTExpr tree contain any OpExpr matching `op_name`?
function _has_op(expr::EarthSciAST.ASTExpr, op_name::String)
    if expr isa EarthSciAST.OpExpr
        expr.op == op_name && return true
        return any(a -> _has_op(a, op_name), expr.args)
    end
    return false
end

@testset "A local declaration does not qualify an absolute dotted reference" begin
    file = EarthSciAST.load_string(
        """
        {
          "esm": "2.6.0",
          "metadata": {"name": "Absolute reference"},
          "models": {
            "A": {
              "variables": {"x": {"type": "unknown"}, "B": {"type": "parameter", "default": 1}},
              "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "B.k"}]
            },
            "B": {
              "variables": {"k": {"type": "parameter", "default": 2}},
              "equations": []
            }
          }
        }
        """
    )
    flat = EarthSciAST.flatten(file)
    @test EarthSciAST.free_variables(_find_eq(flat, "A.x").rhs) == Set(["B.k"])
end

@testset "Flatten System" begin

    @testset "1. Reactions-only Model" begin
        species = [
            EarthSciAST.Species("A", default = 1.0),
            EarthSciAST.Species("B", default = 0.0),
        ]
        params = [EarthSciAST.Parameter("k", 0.1)]
        rate = _op("*", _V("k"), _V("A"))
        rxns = [
            EarthSciAST.Reaction(
                "r1",
                [EarthSciAST.StoichiometryEntry("A", 1)],
                [EarthSciAST.StoichiometryEntry("B", 1)],
                rate
            ),
        ]
        rsys = EarthSciAST.ReactionSystem(species, rxns, parameters = params)
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t1"),
            reaction_systems = Dict("Chem" => rsys)
        )
        flat = flatten(file)

        @test haskey(flat.state_variables, "Chem.A")
        @test haskey(flat.state_variables, "Chem.B")
        @test haskey(flat.parameters, "Chem.k")
        @test length(flat.equations) == 2

        eq_A = _find_eq(flat, "Chem.A")
        eq_B = _find_eq(flat, "Chem.B")
        @test eq_A !== nothing && eq_B !== nothing
        # d[A]/dt = -k*A
        @test _uses_var(eq_A.rhs, "Chem.k") && _uses_var(eq_A.rhs, "Chem.A")
        # d[B]/dt = +k*A
        @test _uses_var(eq_B.rhs, "Chem.k") && _uses_var(eq_B.rhs, "Chem.A")
    end

    @testset "2. Mixed equations + reactions (disjoint species)" begin
        vars = Dict{String, ModelVariable}(
            "T" => ModelVariable(UnknownVariable, default = 300.0),
            "k" => ModelVariable(ParameterVariable, default = 0.1),
        )
        eqs = [Equation(_deriv("T"), _op("*", _V("k"), _V("T")))]
        model = Model(vars, eqs)

        species = [EarthSciAST.Species("A", default = 1.0)]
        rxns = [
            EarthSciAST.Reaction(
                "r1", nothing,
                [EarthSciAST.StoichiometryEntry("A", 1)],
                _N(0.5)
            ),
        ]
        rsys = EarthSciAST.ReactionSystem(species, rxns)

        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t2"),
            models = Dict("Climate" => model),
            reaction_systems = Dict("Chem" => rsys)
        )
        flat = flatten(file)

        @test haskey(flat.state_variables, "Climate.T")
        @test haskey(flat.state_variables, "Chem.A")
        @test haskey(flat.parameters, "Climate.k")
        @test _find_eq(flat, "Climate.T") !== nothing
        @test _find_eq(flat, "Chem.A") !== nothing
    end

    @testset "3. Autocatalytic A + B → 2B (net stoich of B is +1)" begin
        species = [
            EarthSciAST.Species("A"),
            EarthSciAST.Species("B"),
        ]
        # Pass k as the rate constant. `mass_action_rate` multiplies by the
        # substrate concentrations (A and B) to form the full rate expression.
        rate = _V("k")
        rxns = [
            EarthSciAST.Reaction(
                "r1",
                [
                    EarthSciAST.StoichiometryEntry("A", 1),
                    EarthSciAST.StoichiometryEntry("B", 1),
                ],
                [EarthSciAST.StoichiometryEntry("B", 2)],
                rate
            ),
        ]
        params = [EarthSciAST.Parameter("k", 0.3)]
        rsys = EarthSciAST.ReactionSystem(species, rxns, parameters = params)
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t3"),
            reaction_systems = Dict("Auto" => rsys)
        )
        flat = flatten(file)

        eq_A = _find_eq(flat, "Auto.A")
        eq_B = _find_eq(flat, "Auto.B")
        @test eq_A !== nothing && eq_B !== nothing

        # Net stoich of B = 2 - 1 = +1. The reaction lowering MUST take the
        # `stoich == 1` branch, which passes the mass_action_rate expression
        # through unmodified — i.e. eq_B.rhs is exactly `k * A * B` with:
        #
        #   - a top-level OpExpr("*") (not "+" and not "-")
        #   - no leading numeric coefficient (no `2*rate` artifact)
        #   - references to k, A, and B
        #
        # This distinguishes the correct +1 case from the incorrect
        # structures `2*rate + (-rate)` (would be top-level "+"),
        # `2*rate` (would have a leading IntExpr(2)), or `-1*rate` (would have
        # a leading IntExpr(-1)).
        @test eq_B.rhs isa EarthSciAST.OpExpr
        top_B = eq_B.rhs::EarthSciAST.OpExpr
        @test top_B.op == "*"
        @test top_B.op != "+"
        @test top_B.op != "-"
        @test !any(a -> a isa EarthSciAST.NumExpr || a isa EarthSciAST.IntExpr, top_B.args)
        @test _uses_var(eq_B.rhs, "Auto.k")
        @test _uses_var(eq_B.rhs, "Auto.A")
        @test _uses_var(eq_B.rhs, "Auto.B")

        # Net stoich of A = -1. The A equation is the canonical loss term of
        # esm-libraries-spec §4.6.2: OpExpr("*", [IntExpr(-1), rate_expr]) — the
        # INTEGER -1 times the mass_action_rate term, which contains k, A, and B.
        # Not a unary minus, and not the float -1.0.
        @test eq_A.rhs isa EarthSciAST.OpExpr
        top_A = eq_A.rhs::EarthSciAST.OpExpr
        @test top_A.op == "*"
        @test length(top_A.args) == 2
        @test top_A.args[1] isa EarthSciAST.IntExpr && top_A.args[1].value == -1
        @test _uses_var(eq_A.rhs, "Auto.k")
        @test _uses_var(eq_A.rhs, "Auto.A")
        @test _uses_var(eq_A.rhs, "Auto.B")
    end

    @testset "4. Source (null substrates) and sink (null products) reactions" begin
        species = [EarthSciAST.Species("X")]
        source = EarthSciAST.Reaction(
            "src", nothing,
            [EarthSciAST.StoichiometryEntry("X", 1)],
            _V("kin")
        )
        sink = EarthSciAST.Reaction(
            "snk",
            [EarthSciAST.StoichiometryEntry("X", 1)], nothing,
            _op("*", _V("kout"), _V("X"))
        )
        params = [
            EarthSciAST.Parameter("kin", 1.0),
            EarthSciAST.Parameter("kout", 0.5),
        ]
        rsys = EarthSciAST.ReactionSystem(species, [source, sink], parameters = params)
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t4"),
            reaction_systems = Dict("S" => rsys)
        )
        flat = flatten(file)

        eq_X = _find_eq(flat, "S.X")
        @test eq_X !== nothing
        @test _uses_var(eq_X.rhs, "S.kin")
        @test _uses_var(eq_X.rhs, "S.kout")
    end

    @testset "5. ConflictingDerivativeError for explicit D + reaction on same species" begin
        # The model defines a tendency for the reaction system's O3.
        mvars = Dict{String, ModelVariable}(
            "k" => ModelVariable(ParameterVariable, default = 0.1),
        )
        meqs = [
            Equation(_deriv("SimpleOzone.O3"), _op("-", _op("*", _V("k"), _V("SimpleOzone.O3")))),
        ]
        model = Model(mvars, meqs)

        # Reaction system also touches O3
        species = [EarthSciAST.Species("O3", default = 1.0e-6)]
        rate = _V("kr")
        rxns = [
            EarthSciAST.Reaction(
                "r1", nothing,
                [EarthSciAST.StoichiometryEntry("O3", 1)], rate
            ),
        ]
        params = [EarthSciAST.Parameter("kr", 0.01)]
        rsys = EarthSciAST.ReactionSystem(species, rxns, parameters = params)

        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t5"),
            models = Dict("OzoneTendency" => model),
            reaction_systems = Dict("SimpleOzone" => rsys)
        )

        # Flatten must throw.
        err = nothing
        try
            flatten(file)
        catch e
            err = e
        end
        @test err isa ConflictingDerivativeError
        @test "SimpleOzone.O3" in err.species

        # Validate must also flag the conflict.
        errs = validate_structural(file)
        @test any(
            e -> e.error_type == "conflicting_derivative" &&
                occursin("SimpleOzone.O3", e.message), errs
        )
        # Reported at the document root, which is "" (not "/").
        @test all(e -> e.path == "", filter(e -> e.error_type == "conflicting_derivative", errs))
    end

    @testset "6. operator_compose across two models (summed RHS)" begin
        # Two models both declaring T with D(T)/dt; compose them.
        vars1 = Dict{String, ModelVariable}(
            "T" => ModelVariable(UnknownVariable),
            "k" => ModelVariable(ParameterVariable, default = 0.1),
        )
        eqs1 = [Equation(_deriv("T"), _op("*", _V("k"), _V("T")))]
        m1 = Model(vars1, eqs1)

        vars2 = Dict{String, ModelVariable}(
            "T" => ModelVariable(UnknownVariable),
            "j" => ModelVariable(ParameterVariable, default = 0.05),
        )
        eqs2 = [Equation(_deriv("T"), _op("*", _V("j"), _V("T")))]
        m2 = Model(vars2, eqs2)

        coupling = CouplingEntry[
            CouplingOperatorCompose(
                ["A", "B"];
                translate = Dict{String, Any}("A.T" => "B.T")
            ),
        ]
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t6"),
            models = Dict("A" => m1, "B" => m2),
            coupling = coupling
        )
        flat = flatten(file)

        # `"systems": [A, B]` with `translate: {"A.T": "B.T"}`: the KEY names A's
        # variable and the VALUE names B's (esm-spec §10.2), so the pair is two
        # spellings of ONE quantity and A's spelling is the one that survives.
        # §4.7.1 step 4: the merge lands on A's equation, at A's position, and
        # `B.T` — whose defining equation the merge just consumed — is retargeted
        # at `A.T` and then pruned. An earlier revision of this testset expected
        # the opposite ("B.T, since A.T was translated to B.T"), which read the
        # map backwards and predates both the rewrite rule and the prune.
        @test _find_eq(flat, "B.T") === nothing
        eq = _find_eq(flat, "A.T")
        @test eq !== nothing
        # Merged RHS MUST reference BOTH A's parameter (k) AND B's parameter (j),
        # i.e. both sides of the summed equation made it through the merge.
        # Using || would mask the case where only one side survived.
        @test _uses_var(eq.rhs, "A.k")
        @test _uses_var(eq.rhs, "B.j")
        # Only A's state name is left: B's term was rewritten off `B.T`, since
        # its own defining equation is gone and it would otherwise be an unknown
        # nothing defines (a structurally singular system).
        @test _uses_var(eq.rhs, "A.T")
        @test !_uses_var(eq.rhs, "B.T")
        # ... and the stranded declaration is gone from the variable tables too.
        @test haskey(flat.state_variables, "A.T")
        @test !haskey(flat.state_variables, "B.T")
        # The top-level RHS should be a sum (+) of the two composed terms.
        @test eq.rhs isa EarthSciAST.OpExpr
        @test (eq.rhs::EarthSciAST.OpExpr).op == "+"
    end

    @testset "7. variable_map param_to_var substitutes and removes parameter" begin
        vars = Dict{String, ModelVariable}(
            "T" => ModelVariable(UnknownVariable),
            "k" => ModelVariable(ParameterVariable, default = 0.1),
            "external" => ModelVariable(ParameterVariable, default = 1.0),
        )
        eqs = [
            Equation(
                _deriv("T"),
                _op("*", _V("external"), _op("*", _V("k"), _V("T")))
            ),
        ]
        model = Model(vars, eqs)

        source_vars = Dict{String, ModelVariable}(
            "value" => ModelVariable(UnknownVariable, default = 0.5),
        )
        # Every unknown has its equation: flatten checks the balance.
        source_model = Model(source_vars, [Equation(_deriv("value"), _N(0.0))])

        coupling = CouplingEntry[
            CouplingVariableMap("Source.value", "Target.external", "param_to_var"),
        ]
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t7"),
            models = Dict("Target" => model, "Source" => source_model),
            coupling = coupling
        )
        flat = flatten(file)

        # Target.external should be removed from parameters.
        @test !haskey(flat.parameters, "Target.external")
        # The Target.T equation should now reference Source.value.
        eq = _find_eq(flat, "Target.T")
        @test eq !== nothing
        @test _uses_var(eq.rhs, "Source.value")
    end

    @testset "7e. variable_map substitution reaches every site a flattened system carries" begin
        E = EarthSciAST
        gt(e) = _op(">", e, _N(0.0))
        vars = Dict{String, ModelVariable}(
            "T" => ModelVariable(UnknownVariable; default = 1.0, ub = "external"),
            "external" => ModelVariable(ParameterVariable, default = 1.0),
            "q" => ModelVariable(
                ParameterVariable; default = 0.0,
                update = [
                    E.ParameterUpdate("condition"; when = gt(_V("external")), expression = _V("external")),
                    E.ParameterUpdate(
                        "data"; source = "S",
                        from = E.DataSourceBinding("f"; unit_conversion = _V("external"))
                    ),
                ]
            ),
        )
        model = Model(
            vars, [Equation(_deriv("T"), _op("*", _V("external"), _V("T")))];
            guesses = Dict{String, Union{Float64, E.ASTExpr}}("T" => _op("*", _N(2.0), _V("external"))),
            continuous_events = [
                ContinuousEvent(ESMExpr[gt(_V("external"))], [AffectEquation("T", _V("external"))]),
            ],
            discrete_events = [
                DiscreteEvent(ConditionTrigger(gt(_V("external"))), [AffectEquation("T", _V("external"))]),
            ]
        )
        source = Model(
            Dict{String, ModelVariable}("value" => ModelVariable(UnknownVariable, default = 0.5)),
            [Equation(_deriv("value"), _N(0.0))]
        )
        rs = ReactionSystem(
            [Species("A")], [Reaction("r", [E.StoichiometryEntry("A", 1)], nothing, _V("k"))];
            parameters = [
                Parameter("k", 1.0; update = E.ParameterUpdate("condition"; when = gt(_V("A")), expression = _V("A"))),
            ]
        )
        file = E.EsmFile(
            "0.1.0", E.Metadata("t7e");
            models = Dict("Target" => model, "Source" => source),
            reaction_systems = Dict("R" => rs),
            coupling = CouplingEntry[
                CouplingVariableMap("Source.value", "Target.external", "param_to_var"),
            ]
        )
        flat = flatten(file)
        @test !haskey(flat.parameters, "Target.external")
        stale = String[]
        reads(e) = "Target.external" in E.free_variables(e)
        for ev in flat.continuous_events
            any(reads, ev.conditions) && push!(stale, "condition")
            any(a -> reads(a.rhs), ev.affects) && push!(stale, "affect")
        end
        for ev in flat.discrete_events
            reads(ev.trigger.expression) && push!(stale, "trigger")
            any(a -> reads(a.rhs), ev.affects) && push!(stale, "discrete affect")
        end
        rules = flat.parameters["Target.q"].update
        reads(rules[1].when) && push!(stale, "update when")
        reads(rules[1].expression) && push!(stale, "update expression")
        reads(rules[2].from.unit_conversion) && push!(stale, "unit_conversion")
        @test isempty(stale)
        @test rules[2].from.unit_conversion == _V("Source.value")
        @test flat.state_variables["Target.T"].ub == "Source.value"
        # A guess (esm-spec §6.2), as `initialization_equations` on a model
        # with no time derivative migrate to (the MOSAIC Kelvin document's
        # `aw ~ aw0`, `aw0` fed by a `param_to_var` map).
        @test E.free_variables(flat.guesses["Target.T"]) == Set(["Source.value"])
        # A reaction system's parameter update rule resolves in its own scope.
        krule = flat.parameters["R.k"].update[1]
        @test krule.expression == _V("R.A")
        @test E.free_variables(krule.when) == Set(["R.A"])
    end

    @testset "7a. variable_map endpoints reach INTO a subsystem (esm-spec §4.6)" begin
        # A wrapper model whose SUBSYSTEM owns the coupling target: `Src.T` feeds
        # the parameter `Wrap.inner.gain`, which `Wrap.inner`'s own ODE reads.
        # `to_endpoint` is spelled by the caller so a wrong path can be probed
        # against the same document (issue #198 item 1).
        function subsystem_map_file(to_endpoint::String; from_endpoint::String = "Src.T")
            inner = Model(
                Dict{String, ModelVariable}(
                    "gain" => ModelVariable(ParameterVariable, default = 0.0),
                    "x" => ModelVariable(UnknownVariable),
                ),
                [Equation(_deriv("x"), _V("gain"))]
            )
            wrap = Model(
                Dict{String, ModelVariable}(), Equation[],
                DiscreteEvent[], ContinuousEvent[],
                Dict{String, EarthSciAST.SubsystemNode}("inner" => inner)
            )
            src = Model(
                Dict{String, ModelVariable}("T" => ModelVariable(UnknownVariable)),
                [Equation(_deriv("T"), _N(1.0))]
            )
            return EarthSciAST.EsmFile(
                "1.0.0",
                EarthSciAST.Metadata("t7a"),
                models = Dict("Src" => src, "Wrap" => wrap),
                coupling = CouplingEntry[
                    CouplingVariableMap(from_endpoint, to_endpoint, "param_to_var"),
                ]
            )
        end

        # A `to` endpoint reaching INTO a subsystem resolves by its FULL dot
        # path: the nested parameter is promoted away and the nested equation
        # that read it now reads the source.
        flat = flatten(subsystem_map_file("Wrap.inner.gain"))
        @test !haskey(flat.parameters, "Wrap.inner.gain")
        eq = _find_eq(flat, "Wrap.inner.x")
        @test eq !== nothing
        @test _uses_var(eq.rhs, "Src.T")

        # The same edge with a MISSING segment resolves to nothing. It used to
        # flatten cleanly with the coupling silently dropped -- the target kept
        # its declared default and nothing downstream could tell "applied" from
        # "ignored". The `from` half is the NaN case: the substitution runs
        # regardless, so consumers read a name no table binds.
        @test_throws EarthSciAST.VariableMapUnresolvedEndpointError flatten(
            subsystem_map_file("Wrap.gain")
        )
        @test_throws EarthSciAST.VariableMapUnresolvedEndpointError flatten(
            subsystem_map_file("Wrap.inner.gain"; from_endpoint = "Src.Nope.T")
        )
    end

    @testset "7b. variable_map expression transform makes target an observed (esm-spec §10.4)" begin
        # Sink: parameter F_in (target), parameter offset, state u with du/dt = F_in.
        sink_vars = Dict{String, ModelVariable}(
            "u" => ModelVariable(UnknownVariable, default = 0.0),
            "offset" => ModelVariable(ParameterVariable, default = 1.5, units = "1"),
            "F_in" => ModelVariable(
                ParameterVariable, units = "1",
                description = "receiving target"
            ),
        )
        sink = Model(sink_vars, [Equation(_deriv("u"), _V("F_in"))])
        # Src: observed F = 4.0. esm 1.0.0 §6.3 — an observed unknown is an
        # `unknown` DEFINED by a bare-variable-LHS equation, not a declared type
        # with an `expression` field.
        src_vars = Dict{String, ModelVariable}(
            "F" => ModelVariable(UnknownVariable, units = "1"),
        )
        src = Model(src_vars, [Equation(_V("F"), _N(4.0))])
        # transform = 2*Src.F + Sink.offset — fully-scoped refs per §10.4.
        transform = _op("+", _op("*", _N(2.0), _V("Src.F")), _V("Sink.offset"))
        coupling = CouplingEntry[
            CouplingVariableMap("Src.F", "Sink.F_in", transform),
        ]
        file = EarthSciAST.EsmFile(
            "0.8.0",
            EarthSciAST.Metadata("t7b"),
            models = Dict("Sink" => sink, "Src" => src),
            coupling = coupling
        )
        flat = flatten(file)

        # The target parameter is promoted out of the parameters map...
        @test !haskey(flat.parameters, "Sink.F_in")
        # ...and becomes an observed whose defining expression IS the transform.
        @test haskey(flat.observed_variables, "Sink.F_in")
        obs = flat.observed_variables["Sink.F_in"]
        # esm 1.0.0: there is no `observed` declared type and no variable-level
        # `expression` — the promoted target is a plain `unknown` and its
        # DEFINITION is the synthesized equation asserted just below.
        @test obs.type == UnknownVariable
        @test obs.units == "1"
        # And the DERIVED classification agrees: reassembled as one model, the
        # defining equation is what makes `Sink.F_in` an observed unknown.
        @test "Sink.F_in" in observed_unknowns(
            Model(
                merge(
                    Dict(flat.state_variables), Dict(flat.parameters),
                    Dict(flat.observed_variables)
                ), flat.equations
            )
        )
        # A defining equation Sink.F_in ~ transform is synthesized.
        defeq = _find_eq(flat, "Sink.F_in")
        @test defeq !== nothing
        @test defeq.rhs == transform
        # The consuming ODE still references the target by name (no inlining).
        ueq = _find_eq(flat, "Sink.u")
        @test ueq !== nothing
        @test _uses_var(ueq.rhs, "Sink.F_in")
    end

    @testset "7c. variable_map expression transform must reference `from`" begin
        sink_vars = Dict{String, ModelVariable}(
            "u" => ModelVariable(UnknownVariable, default = 0.0),
            "F_in" => ModelVariable(ParameterVariable, units = "1"),
        )
        sink = Model(sink_vars, [Equation(_deriv("u"), _V("F_in"))])
        src_vars = Dict{String, ModelVariable}(
            "F" => ModelVariable(UnknownVariable, units = "1"),
        )
        src = Model(src_vars, [Equation(_V("F"), _N(4.0))])
        # Bogus transform: never references Src.F.
        transform = _op("*", _N(2.0), _V("Sink.u"))
        file = EarthSciAST.EsmFile(
            "0.8.0",
            EarthSciAST.Metadata("t7c"),
            models = Dict("Sink" => sink, "Src" => src),
            coupling = CouplingEntry[CouplingVariableMap("Src.F", "Sink.F_in", transform)]
        )
        err = try
            flatten(file); nothing
        catch e
            e
        end
        @test err isa FlattenError
        @test error_code(err) == ERROR_CODES.VARIABLE_MAP_TRANSFORM_MISSING_FROM
    end

    @testset "7d. expression transform takes no factor" begin
        transform = _op("*", _N(2.0), _V("Src.F"))
        @test_throws ArgumentError CouplingVariableMap(
            "Src.F", "Sink.F_in", transform; factor = 3.0
        )
    end

    @testset "8. couple with connector equations" begin
        # `A.x` is defined by the connector equation alone: a `D(x)` of its
        # own as well would define it twice, which flatten refuses.
        v1 = Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable))
        m1 = Model(v1, Equation[])
        v2 = Dict{String, ModelVariable}("y" => ModelVariable(UnknownVariable))
        m2 = Model(v2, Equation[Equation(_deriv("y"), _V("y"))])

        # Connector equation structured as an already-parsed Equation object.
        connector_eq = Equation(_V("A.x"), _V("B.y"))
        connector = Dict{String, Any}("equations" => [connector_eq])

        coupling = CouplingEntry[CouplingCouple(["A", "B"], connector)]
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t8"),
            models = Dict("A" => m1, "B" => m2),
            coupling = coupling
        )
        flat = flatten(file)

        # The connector equation should appear in the flattened equations.
        found_connector = any(flat.equations) do eq
            eq.lhs isa EarthSciAST.VarExpr && eq.lhs.name == "A.x" &&
                eq.rhs isa EarthSciAST.VarExpr && eq.rhs.name == "B.y"
        end
        @test found_connector
    end

    # A one-reaction system, `A --k--> ∅`, so `D(Chem.A) ~ -k*A` is a tendency
    # for a connector to act on; with `decays = false` A is in no reaction and
    # esm-libraries-spec §4.6.1 emits no equation for it.
    function _chem_A(; decays::Bool = true)
        species = [EarthSciAST.Species("A", default = 1.0)]
        decays || return EarthSciAST.ReactionSystem(species, EarthSciAST.Reaction[])
        rxns = [
            EarthSciAST.Reaction(
                "r1", [EarthSciAST.StoichiometryEntry("A", 1)],
                EarthSciAST.StoichiometryEntry[], _op("*", _V("k"), _V("A"))
            ),
        ]
        return EarthSciAST.ReactionSystem(
            species, rxns, parameters = [EarthSciAST.Parameter("k", 0.1)]
        )
    end
    _sink(name, default) = Model(
        Dict{String, ModelVariable}(name => ModelVariable(ParameterVariable, default = default)),
        Equation[]
    )
    _connector_file(rsys, sink, item) = EarthSciAST.EsmFile(
        "0.8.0", EarthSciAST.Metadata("t8"),
        models = Dict("Sink" => sink),
        reaction_systems = Dict("Chem" => rsys),
        coupling = CouplingEntry[
            CouplingCouple(["Chem", "Sink"], Dict{String, Any}("equations" => Any[item])),
        ]
    )
    function _flatten_error(file)
        try
            flatten(file); nothing
        catch e
            e
        end
    end

    @testset "8a. additive connector without a tendency is refused (esm-spec §10.3)" begin
        # Chem.A is in NO reaction, so it has no tendency. `additive` is defined
        # against an EXISTING tendency (esm-libraries-spec §4.7.2): the term
        # neither becomes one nor is dropped.
        item = Dict{String, Any}(
            "from" => "Sink.k", "to" => "Chem.A", "transform" => "additive",
            "expression" => _op("*", _op("-", _V("Sink.k")), _V("Chem.A"))
        )
        err = _flatten_error(_connector_file(_chem_A(decays = false), _sink("k", 0.1), item))
        @test err isa CoupleAdditiveNoTendencyError
        @test err isa CoupleAdditiveNoTendencyError && err.target == "Chem.A" &&
            error_code(err) == ERROR_CODES.COUPLE_ADDITIVE_NO_TENDENCY
        # An empty `transform` is `additive`.
        item["transform"] = ""
        @test _flatten_error(_connector_file(_chem_A(decays = false), _sink("k", 0.1), item)) isa
            CoupleAdditiveNoTendencyError
        # A parameter target is refused the same way, not skipped.
        param = Dict{String, Any}(
            "from" => "Chem.A", "to" => "Sink.k", "transform" => "additive",
            "expression" => _V("Chem.A")
        )
        err = _flatten_error(_connector_file(_chem_A(), _sink("k", 0.1), param))
        @test err isa CoupleAdditiveNoTendencyError && err.target == "Sink.k"
    end

    @testset "8b. additive connector: raw-JSON expression is parsed and appended" begin
        # `expression` arrives as raw JSON (the load path) rather than a
        # pre-parsed ASTExpr — exercises the expression_from_json branch.
        item = Dict{String, Any}(
            "from" => "Sink.s", "to" => "Chem.A", "transform" => "additive",
            "expression" => Dict{String, Any}(
                "op" => "*", "args" => Any[
                    Dict{String, Any}("op" => "-", "args" => Any["Sink.s"]),
                    "Chem.A",
                ]
            )
        )
        flat = flatten(_connector_file(_chem_A(), _sink("s", 0.3), item))
        @test isempty(flat.metadata.opaque_coupling_refs)
        eq_A = _find_eq(flat, "Chem.A")
        @test eq_A !== nothing && _has_op(eq_A.rhs, "+") &&
            _uses_var(eq_A.rhs, "Sink.s") && _uses_var(eq_A.rhs, "Chem.k")
        # Exactly one D(Chem.A) equation (no over-determining duplicate).
        @test count(
            eq -> EarthSciAST.differential_lhs_variable(eq.lhs) == "Chem.A",
            flat.equations
        ) == 1
    end

    @testset "8c. multiplicative connector scales the tendency" begin
        # Chem: A --k--> (decay), giving D(Chem.A) ~ -k*A. A multiplicative
        # edge multiplies that tendency by Sink.s.
        species = [EarthSciAST.Species("A", default = 1.0)]
        params = [EarthSciAST.Parameter("k", 0.1)]
        rate = _op("*", _V("k"), _V("A"))
        rxns = [
            EarthSciAST.Reaction(
                "r1",
                [EarthSciAST.StoichiometryEntry("A", 1)],
                EarthSciAST.StoichiometryEntry[], rate
            ),
        ]
        rsys = EarthSciAST.ReactionSystem(species, rxns, parameters = params)
        sink = Model(
            Dict{String, ModelVariable}("s" => ModelVariable(ParameterVariable, default = 2.0)),
            Equation[]
        )
        conn = Dict{String, Any}(
            "equations" => Any[
                Dict{String, Any}(
                    "from" => "Sink.s", "to" => "Chem.A",
                    "transform" => "multiplicative", "expression" => _V("Sink.s")
                ),
            ]
        )
        file = EarthSciAST.EsmFile(
            "0.8.0", EarthSciAST.Metadata("t8c"),
            models = Dict("Sink" => sink),
            reaction_systems = Dict("Chem" => rsys),
            coupling = CouplingEntry[CouplingCouple(["Chem", "Sink"], conn)]
        )
        flat = flatten(file)
        @test isempty(flat.metadata.opaque_coupling_refs)
        eq_A = _find_eq(flat, "Chem.A")
        @test eq_A !== nothing
        # Top-level RHS is now a product that folds in Sink.s.
        @test eq_A.rhs isa EarthSciAST.OpExpr && eq_A.rhs.op == "*"
        @test _uses_var(eq_A.rhs, "Sink.s") && _uses_var(eq_A.rhs, "Chem.A")
    end

    @testset "8d. replacement connector onto a state is refused" begin
        # `replacement` replaces an ALGEBRAIC value (esm-spec §10.3); Chem.A has
        # a tendency, so its value is the integrator's.
        item = Dict{String, Any}(
            "from" => "Sink.v", "to" => "Chem.A",
            "transform" => "replacement", "expression" => _V("Sink.v")
        )
        err = _flatten_error(_connector_file(_chem_A(), _sink("v", 1.0), item))
        @test err isa CoupleReplacementNotAlgebraicError
        @test err isa CoupleReplacementNotAlgebraicError && err.target == "Chem.A" &&
            error_code(err) == ERROR_CODES.COUPLE_REPLACEMENT_NOT_ALGEBRAIC
        # Without one it is algebraic: it takes `Chem.A ~ Sink.v` and becomes an
        # observed.
        flat = flatten(_connector_file(_chem_A(decays = false), _sink("v", 1.0), item))
        eq_A = _find_eq(flat, "Chem.A")
        @test eq_A !== nothing && eq_A.lhs isa EarthSciAST.VarExpr && _cj(eq_A.rhs) == _cj(_V("Sink.v"))
        @test haskey(flat.observed_variables, "Chem.A") && !haskey(flat.state_variables, "Chem.A")
    end

    @testset "8e. unknown connector transform raises a clear error" begin
        rsys = EarthSciAST.ReactionSystem(
            [EarthSciAST.Species("A", default = 1.0)], EarthSciAST.Reaction[]
        )
        sink = Model(
            Dict{String, ModelVariable}("v" => ModelVariable(ParameterVariable, default = 1.0)),
            Equation[]
        )
        conn = Dict{String, Any}(
            "equations" => Any[
                Dict{String, Any}(
                    "from" => "Sink.v", "to" => "Chem.A",
                    "transform" => "bogus_transform", "expression" => _V("Sink.v")
                ),
            ]
        )
        file = EarthSciAST.EsmFile(
            "0.8.0", EarthSciAST.Metadata("t8e"),
            models = Dict("Sink" => sink),
            reaction_systems = Dict("Chem" => rsys),
            coupling = CouplingEntry[CouplingCouple(["Chem", "Sink"], conn)]
        )
        err = try
            flatten(file); nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal
        @test error_code(err) == ERROR_CODES.UNSUPPORTED_CONSTRUCT
    end

    # esm-spec §10.3: a connector expression follows the §10.4 transform rule.
    # A bare name other than the independent variable is refused with the code
    # `validate` reports, rather than emitted into the flattened equation where
    # it names nothing.
    @testset "8f. connector expression reading a bare name is refused" begin
        a = Model(
            Dict{String, ModelVariable}(
                "u" => ModelVariable(UnknownVariable, default = 1.0),
                "k" => ModelVariable(ParameterVariable, default = 2.0)
            ),
            Equation[Equation(_deriv("u"), _op("*", _N(-1.0), _V("u")))]
        )
        b = Model(
            Dict{String, ModelVariable}("v" => ModelVariable(UnknownVariable, default = 0.0)),
            Equation[Equation(_deriv("v"), _N(0.0))]
        )
        connector(expr) = Dict{String, Any}(
            "equations" => Any[
                Dict{String, Any}(
                    "from" => "A.u", "to" => "B.v", "transform" => "additive", "expression" => expr
                ),
            ]
        )
        file(expr) = EarthSciAST.EsmFile(
            "2.6.0", EarthSciAST.Metadata("t8f"),
            models = Dict("A" => a, "B" => b),
            coupling = CouplingEntry[CouplingCouple(["A", "B"], connector(expr))]
        )
        err = try
            flatten(file(_op("*", _V("A.u"), _V("k")))); nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal
        @test error_code(err) == ERROR_CODES.UNDEFINED_VARIABLE
        @test occursin("/coupling/0/connector/equations/0/expression", sprint(showerror, err))
        # The independent variable may be bare.
        flat = flatten(file(_op("*", _V("A.u"), _op("sin", _V("t")))))
        @test _uses_var(_find_eq(flat, "B.v").rhs, "A.u")
    end

    @testset "9. Nested subsystems produce full dot paths" begin
        inner_v = Dict{String, ModelVariable}("v" => ModelVariable(UnknownVariable))
        inner = Model(inner_v, [Equation(_deriv("v"), _N(0.0))])
        outer_v = Dict{String, ModelVariable}("u" => ModelVariable(UnknownVariable))
        outer = Model(
            outer_v, [Equation(_deriv("u"), _N(0.0))],
            subsystems = Dict{String, Model}("Child" => inner)
        )

        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t9"),
            models = Dict("Parent" => outer)
        )
        flat = flatten(file)

        @test haskey(flat.state_variables, "Parent.u")
        @test haskey(flat.state_variables, "Parent.Child.v")
    end

    @testset "9b. Subsystem-scoped refs in parent expressions get prefixed (esm-v3x)" begin
        # Parent observed variable references `Sub.x` where `Sub` is a local
        # subsystem. Flattening must rewrite the dotted name to
        # `<parent_prefix>.Sub.x`, not leave it as `Sub.x` (which would fail
        # to resolve against the flat dictionary).
        sub_vars = Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0)
        )
        sub = Model(sub_vars, [Equation(_deriv("x"), _N(0.0))])

        # esm 1.0.0 §6.3: `y` is an `unknown` DEFINED by `y ~ Sub.x`.
        parent_vars = Dict{String, ModelVariable}(
            "y" => ModelVariable(UnknownVariable)
        )
        parent = Model(
            parent_vars, [Equation(_V("y"), _V("Sub.x"))],
            subsystems = Dict{String, Model}("Sub" => sub)
        )

        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t9b"),
            models = Dict("Parent" => parent)
        )
        flat = flatten(file)

        eq = _find_eq(flat, "Parent.y")
        @test eq !== nothing
        @test _uses_var(eq.rhs, "Parent.Sub.x")
        @test !_uses_var(eq.rhs, "Sub.x")
    end

    @testset "9c. Loop symbols shadow same-named variables (esm-spec §4.3)" begin
        # A faq binder (`output_idx` entry or `ranges` key) spelled like a
        # variable of the model holding the equation is the loop index inside
        # the node and the variable outside it. EarthSciAST.jl 0.6.0 prefixed the
        # bound occurrences too, so `u[j]` became `u[M.j]`, a constant
        # subscript (found by EarthSciIntegrator's planner, PR #34).
        E = EarthSciAST
        locals_ = Set(["u", "y", "j", "k"])
        # One subtree object, shared inside and outside the binder: the memo
        # must not hand the inside rewrite to the outside occurrence.
        shared = _op("index", _V("u"), _V("j"))
        inner = E.OpExpr(
            "faq", E.ASTExpr[]; output_idx = Any[],
            ranges = Dict{String, Any}("k" => Any[1, 3]),
            expr_body = _op("index", _V("u"), _V("k"))
        )
        outer = E.OpExpr(
            "faq", E.ASTExpr[]; output_idx = Any["j"],
            ranges = Dict{String, Any}("j" => Any[1, 3]),
            expr_body = _op("-", _op("*", _V("k"), shared), inner),
            filter = _op(">", _V("j"), _V("k"))
        )
        out = E.namespace_expr(_op("+", outer, shared), "M", locals_)
        o = out.args[1]
        # The binder fields themselves are untouched.
        @test o.output_idx == Any["j"] && haskey(o.ranges, "j")
        # Inside the outer faq: `j` is the index, `k` is still the parameter.
        @test _cj(o.expr_body.args[1]) == _cj(_op("*", _V("M.k"), _op("index", _V("M.u"), _V("j"))))
        @test _cj(o.filter) == _cj(_op(">", _V("j"), _V("M.k")))
        # The nested faq rebinds `k`, so inside it `k` is the index again.
        @test _cj(o.expr_body.args[2].expr_body) == _cj(_op("index", _V("M.u"), _V("k")))
        # Outside the binder the same subtree reads the parameter.
        @test _cj(out.args[2]) == _cj(_op("index", _V("M.u"), _V("M.j")))

        # End to end through `flatten`, on the shared conformance fixture.
        flat = flatten(
            EarthSciAST.load_path(
                joinpath(
                    TESTUTILS_REPO_ROOT,
                    "tests", "scoping", "index_symbol_shadows_variable.esm"
                )
            )
        )
        eq_u = _find_eq(flat, "Shadow.u")
        @test eq_u !== nothing
        @test _cj(eq_u.rhs) == _cj(
            _jfaq(
                _jop(
                    "-",
                    _jop("*", "Shadow.k", _jop("index", "Shadow.u", "j")),
                    _jfaq(_jop("index", "Shadow.u", "k"), (), (("k", 1, 3),)),
                ),
                ("j",), (("j", 1, 3),)
            )
        )
        @test !_uses_var(eq_u.rhs, "Shadow.j")
        eq_y = _find_eq(flat, "Shadow.y")
        @test eq_y !== nothing && _uses_var(eq_y.rhs, "Shadow.j")

        # An integral's `int_var` binds like a faq symbol, and a dotted name is
        # never a loop index: inside a node binding `j`, `j.x` still reaches the
        # local subsystem `j`.
        integ = E.OpExpr(
            "integral", E.ASTExpr[_op("*", _V("z"), _V("y"))];
            int_var = "z", lower = E.NumExpr(0.0), upper = E.NumExpr(1.0)
        )
        out = E.namespace_expr(_op("*", _V("z"), integ), "M", Set(["y", "z"]))
        @test _cj(out.args[1]) == _cj("M.z")
        @test _cj(out.args[2].args[1]) == _cj(_op("*", _V("z"), _V("M.y")))
        sub = E.OpExpr(
            "faq", E.ASTExpr[]; output_idx = Any["j"],
            ranges = Dict{String, Any}("j" => Any[1, 3]),
            expr_body = _op("*", _op("index", _V("u"), _V("j")), _V("j.x"))
        )
        out = E.namespace_expr(sub, "M", Set(["u", "j"]); subsystem_names = Set(["j"]))
        @test _cj(out.expr_body) == _cj(_op("*", _op("index", _V("M.u"), _V("j")), _V("M.j.x")))

        flat = flatten(
            EarthSciAST.load_path(
                joinpath(
                    TESTUTILS_REPO_ROOT,
                    "tests", "scoping", "loop_binder_shadowing_edges.esm"
                )
            )
        )
        @test _cj(_find_eq(flat, "Edges.a").rhs) == _cj(
            _jop(
                "*", "Edges.z",
                _jop("integral", _jop("*", "z", "Edges.a"); var = "z", lower = 0, upper = 1)
            )
        )
        @test _cj(_find_eq(flat, "Edges.b").rhs) == _cj(
            _jop(
                "*", "Edges.k_argmin_1",
                _jfaq(
                    _jop(
                        "apply_operator"; name = "argmin",
                        bindings = Dict{String, Any}(
                            "f" => _jop("index", "Edges.w", "k_argmin_1"), "n" => 3
                        )
                    ),
                    (), (("k_argmin_1", 1, 3),)
                )
            )
        )
        @test _cj(_find_eq(flat, "Outer.u").rhs) == _cj(
            _jfaq(
                _jop("*", _jop("index", "Outer.u", "j"), "Outer.j.x"),
                ("j",), (("j", 1, 3),)
            )
        )
    end

    @testset "14. §4.7.6 DomainUnitMismatchError from real variable_map flatten" begin
        # A variable_map with transform="identity" between two variables
        # carrying DIFFERENT declared units MUST raise DomainUnitMismatchError.
        vars_a = Dict{String, ModelVariable}(
            "T" => ModelVariable(UnknownVariable; units = "K"),
        )
        m_a = Model(vars_a, Equation[Equation(_deriv("T"), _V("T"))])
        vars_b = Dict{String, ModelVariable}(
            "T" => ModelVariable(ParameterVariable; units = "degC"),
        )
        m_b = Model(vars_b, Equation[])
        coupling = CouplingEntry[
            CouplingVariableMap("A.T", "B.T", "identity"),
        ]
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("t14_units"),
            models = Dict("A" => m_a, "B" => m_b),
            coupling = coupling
        )
        err = try
            flatten(file); nothing
        catch e
            e
        end
        @test err isa DomainUnitMismatchError
        @test err.variable == "A.T"
        @test err.source_units == "K"
        @test err.target_units == "degC"
        @test occursin("K", sprint(showerror, err))
        @test occursin("degC", sprint(showerror, err))
    end

    @testset "15. No @eval or __precompile__(false) in flatten.jl" begin
        flatten_src = read(joinpath(@__DIR__, "..", "src", "flatten.jl"), String)
        @test !occursin("@eval", flatten_src)
        @test !occursin("__precompile__(false)", flatten_src)
    end

    @testset "flatten(::Model) convenience" begin
        vars = Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable))
        eqs = [Equation(_deriv("x"), _V("x"))]
        m = Model(vars, eqs)
        flat = flatten(m)
        @test flat isa FlattenedSystem
        @test haskey(flat.state_variables, "anonymous.x")
    end

    @testset "lower_reactions_to_equations helper" begin
        species = [
            EarthSciAST.Species("A"),
            EarthSciAST.Species("B"),
        ]
        rxns = [
            EarthSciAST.Reaction(
                "r1",
                [EarthSciAST.StoichiometryEntry("A", 1)],
                [EarthSciAST.StoichiometryEntry("B", 1)],
                _V("k")
            ),
        ]
        eqs = lower_reactions_to_equations(rxns, species)
        @test length(eqs) == 2
        # Every equation is a D(species, t) = ... form.
        for eq in eqs
            @test eq.lhs isa EarthSciAST.OpExpr
            @test eq.lhs.op == "D"
        end
    end

    @testset "FlattenedSystem metadata provenance" begin
        v1 = Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable))
        m1 = Model(v1, [Equation(_deriv("x"), _N(0.0))])
        v2 = Dict{String, ModelVariable}("y" => ModelVariable(UnknownVariable))
        m2 = Model(v2, [Equation(_deriv("y"), _N(0.0))])
        coupling = CouplingEntry[
            CouplingOperatorApply("my_op"),
            CouplingCallback("cb1"),
        ]
        file = EarthSciAST.EsmFile(
            "0.1.0",
            EarthSciAST.Metadata("mdata"),
            models = Dict("A" => m1, "B" => m2),
            coupling = coupling
        )
        flat = flatten(file)
        @test "A" in flat.metadata.source_systems
        @test "B" in flat.metadata.source_systems
        @test length(flat.metadata.coupling_rules_applied) == 2
        @test "operator_apply:my_op" in flat.metadata.opaque_coupling_refs
        @test "callback:cb1" in flat.metadata.opaque_coupling_refs
    end

    @testset "couple: unparsed dict connector equation goes to opaque refs" begin
        v1 = Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable))
        m1 = Model(v1, Equation[Equation(_deriv("x"), _V("x"))])
        v2 = Dict{String, ModelVariable}("y" => ModelVariable(UnknownVariable))
        m2 = Model(v2, Equation[Equation(_deriv("y"), _V("y"))])
        # Dict-shaped connector equation whose lhs/rhs are NOT parsed Exprs.
        connector = Dict{String, Any}(
            "equations" =>
                Any[Dict{String, Any}("lhs" => "A.x", "rhs" => "B.y")]
        )
        coupling = CouplingEntry[CouplingCouple(["A", "B"], connector)]
        file = EarthSciAST.EsmFile(
            "0.8.0",
            EarthSciAST.Metadata("t8b"),
            models = Dict("A" => m1, "B" => m2),
            coupling = coupling
        )
        flat = flatten(file)
        # No bogus `__coupling_placeholder__ = 0.0` equation is fabricated...
        @test !any(
            eq -> eq.lhs isa EarthSciAST.VarExpr &&
                eq.lhs.name == "__coupling_placeholder__", flat.equations
        )
        # ...the skipped entry is visible on the opaque-coupling channel instead.
        @test any(
            r -> occursin("unparsed_connector_equation", r),
            flat.metadata.opaque_coupling_refs
        )
    end

    @testset "placeholder substitution preserves non-args fields (regression)" begin
        E = EarthSciAST
        # A `_var` template whose RHS carries an integral (int_var/bounds)
        # and an aggregate with filter/bounds — fields the old hand-listed
        # rebuild dropped and never recursed into.
        tl = E.OpExpr(
            "integral", E.ASTExpr[_V("w")]; int_var = "z",
            lower = _N(0.0), upper = _V("_var")
        )
        agg = E.OpExpr(
            "faq", E.ASTExpr[];
            output_idx = Any[],
            ranges = Dict{String, Any}("i" => E.IndexSetRef("cells")),
            expr_body = _op("*", _V("_var"), _V("w")),
            filter = _op(">", _V("_var"), _N(0.0)),
            lower = _V("_var"), upper = _N(1.0)
        )
        tmpl = _op("+", tl, agg)
        out = E._substitute_placeholder(tmpl, "_var", "Chem.O3")
        otl, oagg = out.args[1], out.args[2]
        # int_var survives AND the bound was substituted.
        @test otl.int_var == "z"
        @test otl.upper == _V("Chem.O3")
        # filter / bounds / body recursed; ranges preserved.
        @test _uses_var(oagg.expr_body, "Chem.O3")
        @test _uses_var(oagg.filter, "Chem.O3")
        @test oagg.lower == _V("Chem.O3")
        @test oagg.ranges["i"] isa E.IndexSetRef
    end

    @testset "flatten preserves a DiscreteEvent's trigger/affects/description" begin
        # 1.0.0 SEMANTICS CHANGE (esm-spec §8): `functional_affect` (and
        # `discrete_parameters`) are gone from events — an event affects
        # UNKNOWNS only. The regression this pins is therefore now stated over
        # the fields that remain: flatten must carry the trigger, the
        # (namespaced) affects and the description through untouched.
        E = EarthSciAST
        ev = DiscreteEvent(
            PeriodicTrigger(1.0),
            [AffectEquation("x", _N(0.0))];
            description = "periodic reset"
        )
        vars = Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable, default = 1.0))
        model = Model(vars, [Equation(_deriv("x"), _V("x"))]; discrete_events = [ev])
        flat = flatten(model; name = "M")
        @test length(flat.discrete_events) == 1
        fev = flat.discrete_events[1]
        @test fev.trigger isa PeriodicTrigger && fev.trigger.period == 1.0
        @test length(fev.affects) == 1
        @test fev.affects[1].lhs == "M.x"
        @test fev.affects[1].rhs == _N(0.0)
        @test fev.description == "periodic reset"
    end

    @testset "current-format version defaults (SCHEMA_VERSION)" begin
        E = EarthSciAST
        vars = Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable, default = 1.0))
        model = Model(vars, [Equation(_deriv("x"), _V("x"))])
        flat = flatten(model; name = "V")
        @test flat isa FlattenedSystem
        doc = E.flattened_to_esm(flat)
        @test doc["esm"] == E.SCHEMA_VERSION
        # The literal is the point: it pins that the reconstituted document is
        # stamped with the format version this binding implements, and it is
        # expected to be updated by hand on each format bump. 2.2.0 -> 2.3.0
        # with deprecated `neg` / `pow` (esm-spec §4.2), the canonical unit
        # spelling (§4.8.2) and the Markdown / Typst source formats (§1.2).
        # 2.3.0 -> 2.4.0 with `grad` / `div` / `laplacian` ordinary op names (§4.2).
        # 2.6.0 -> 2.7.0 with bounds in the expression form (§6.3.2), then
        # 2.7.0 -> 2.8.0 with the declared axes of `_var` (§6.4).
        @test E.SCHEMA_VERSION == "2.8.0"
    end

    # The one placement rule for an equation that joins a component after
    # collection (a couple tendency, a reattributed operator_compose merge):
    # the end of its owner's block, i.e. after the last equation of the owner
    # or of a component declared before it. Several items in one pass must
    # land exactly where inserting them one at a time would.
    @testset "_insert_into_component_blocks! places each item at its owner's block end" begin
        E = EarthSciAST
        mk(name) = Equation(_deriv(name), _N(0.0))
        dep(eq) = (eq.lhs.args[1]::E.VarExpr).name
        function place(names, owners, items, components)
            pool = [E._FlatEq(mk(n), E.Contribution[], o) for (n, o) in zip(names, owners)]
            E._insert_into_component_blocks!(
                pool, [E._FlatEq(mk(n), E.Contribution[], o) for (n, o) in items], components
            )
            return [dep(f.eq) for f in pool], [f.owner for f in pool]
        end
        # Unowned "" equations belong to no block; items of one owner keep
        # their order; owners are visited in component order whatever the
        # items' order.
        names, os = place(
            ["x1", "y1", "z1", "y2", "c1"], ["A", "B", "", "B", "C"],
            [("cn", "C"), ("an", "A"), ("bn1", "B"), ("an2", "A"), ("bn2", "B")],
            ["A", "B", "C"]
        )
        @test names == ["x1", "an", "an2", "y1", "z1", "y2", "bn1", "bn2", "c1", "cn"]
        @test os == ["A", "A", "A", "B", "", "B", "B", "B", "C", "C"]
        # Two owners at one slot (B has no equations yet) come out in
        # component order, as one-at-a-time insertion puts them.
        names, _ = place(["x1", "c1"], ["A", "C"], [("b", "B"), ("a", "A")], ["A", "B", "C"])
        @test names == ["x1", "a", "b", "c1"]
        # No equation of the owner or of anything before it: the very front.
        names, _ = place(["c1"], ["C"], [("a", "A")], ["A", "B", "C"])
        @test names == ["a", "c1"]
    end

    # esm-spec §4.9.4 layer 2 (Q-134): the composed system's equations against
    # its unknowns, after every coupling entry; a species no equation targets
    # is not counted.
    @testset "flatten checks the equation balance of the composed system" begin
        refusal(file) = try
            flatten(file); nothing
        catch e
            e
        end
        u() = EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; default = 0.0)
        # A model that only balances with its coupling partner: validate skips
        # it, flatten counts the composed system and refuses it.
        lonely = EarthSciAST.Model(Dict("x" => u(), "y" => u()), [EarthSciAST.Equation(_deriv("x"), _N(1.0))])
        k_model = EarthSciAST.Model(
            Dict("k" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = 1.0), "z" => u()),
            [EarthSciAST.Equation(_deriv("z"), _V("k"))]
        )
        file = EarthSciAST.EsmFile(
            "2.6.0", EarthSciAST.Metadata("unbalanced");
            models = Dict("L" => lonely, "K" => k_model),
            coupling = EarthSciAST.CouplingEntry[EarthSciAST.CouplingVariableMap("L.x", "K.k", "param_to_var")]
        )
        @test !any(e -> e.error_type == "equation_count_mismatch", EarthSciAST.validate(file).structural_errors)
        err = refusal(file)
        @test err isa EarthSciAST.FlattenRefusal && err.code == "equation_count_mismatch"
        @test occursin("2 equations for 3 unknowns", err.message) && occursin("L.y", err.message)

        # A catalyst (net stoichiometry zero) gets no equation and is not a
        # balance defect (esm-libraries-spec §4.6.1).
        species = [EarthSciAST.Species(n, default = 1.0) for n in ("A", "B", "C")]
        rxn = EarthSciAST.Reaction(
            "r1",
            [EarthSciAST.StoichiometryEntry("A", 1), EarthSciAST.StoichiometryEntry("C", 1)],
            [EarthSciAST.StoichiometryEntry("B", 1), EarthSciAST.StoichiometryEntry("C", 1)],
            _op("*", _V("k"), _V("A"), _V("C"))
        )
        rsys = EarthSciAST.ReactionSystem(species, [rxn]; parameters = [EarthSciAST.Parameter("k", 0.1)])
        flat = flatten(
            EarthSciAST.EsmFile("2.6.0", EarthSciAST.Metadata("catalyst"); reaction_systems = Dict("Chem" => rsys))
        )
        @test _find_eq(flat, "Chem.C") === nothing
        @test length(flat.equations) == 2
    end

    @testset "Flatten valid fixtures smoke test" begin
        # Every shared valid fixture must load, and then meet the step-0 rule:
        # a document that declares at least one component flattens cleanly, and
        # a COMPONENT-LESS one (a pure template library, or a file carrying only
        # `data_sources`) is refused -- there is nothing to flatten, and the
        # library/system distinction has to stay observable (esm-spec §9.7).
        # The Python oracle refuses exactly the same three fixtures, so this is
        # the shared contract rather than a Julia quirk. A document that is valid
        # model by model and refused only once composed (esm-spec §4.9.4) is in
        # the shared flatten corpus's `refusals`. Failures here are
        # genuine regressions and propagate with their full stack trace.
        valid_fixtures_dir = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid")
        @test isdir(valid_fixtures_dir)
        corpus = JSON3.read(read(joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "flatten", "cases.json"), String))
        refused = Set(String(r.fixture) for r in corpus.refusals)
        for filename in filter(f -> endswith(f, ".esm"), readdir(valid_fixtures_dir))
            filepath = joinpath(valid_fixtures_dir, filename)
            @testset "Flatten fixture: $filename" begin
                esm_data = EarthSciAST.load_path(filepath)
                n_components = (esm_data.models === nothing ? 0 : length(esm_data.models)) +
                    (
                    esm_data.reaction_systems === nothing ? 0 :
                        length(esm_data.reaction_systems)
                )
                if n_components == 0
                    @test_throws "nothing to flatten" flatten(esm_data)
                elseif "valid/$filename" in refused
                    @test_throws EarthSciAST.FlattenError flatten(esm_data)
                else
                    flat = flatten(esm_data)
                    @test flat isa FlattenedSystem
                end
            end
        end
    end
end

# An elementwise operation over disjoint index sets spans their union, the
# outer product (esm-spec §4.3.4, "An undeclared result takes the union").
const _UNION_DOC = """
{
  "esm": "1.3.0",
  "metadata": {"name": "union_shape"},
  "index_sets": {"lon": {"kind": "interval", "size": 3}, "lat": {"kind": "interval", "size": 2}},
  "models": {
    "M": {
      "variables": {
        "a": {"type": "parameter", "units": "1/s", "shape": ["lon"], "default": [1.0, 2.0, 3.0]},
        "b": {"type": "parameter", "units": "1/s", "shape": ["lat"], "default": [10.0, 20.0]},
        "k": {"type": "unknown", "units": "1/s"},
        "c": {"type": "unknown", "units": "1", "default": 1.0}
      },
      "equations": [
        {"lhs": "k", "rhs": {"op": "+", "args": ["a", "b"]}},
        {"lhs": {"op": "D", "args": ["c"], "wrt": "t"}, "rhs": {"op": "*", "args": ["k", "c"]}}
      ]
    }
  }
}
"""

@testset "elementwise over disjoint index sets: the union shape" begin
    shapes = Dict("a" => ["lon"], "b" => ["lat"])
    sum_ab = _op("+", _V("a"), _V("b"))
    @test EarthSciAST._infer_expr_shape(sum_ab, shapes) == ["lon", "lat"]
    @test EarthSciAST._infer_expr_shape(_op("*", _V("b"), _V("a")), shapes) == ["lat", "lon"]
    # One inference: the lift reads the same answer.
    env = EarthSciAST._ShapeEnv(Dict("a" => ["lon"], "b" => ["lat"]))
    @test EarthSciAST._expr_axes(env, sum_ab) == ["lon", "lat"]
    # A `broadcast` of a scalar operator is elementwise.
    @test EarthSciAST._infer_expr_shape(
        _op("broadcast", _V("a"), _V("b"); fn = "*"), shapes
    ) == ["lon", "lat"]

    file = EarthSciAST.load_string(_UNION_DOC)
    flat = EarthSciAST.flatten(file)
    # `c` is lifted onto the union grid, and the unshaped `k` it reads is
    # gathered at the cell, not left a bare name inside the lifted `faq`.
    @test flat.state_variables["M.c"].shape == ["lon", "lat"]
    eq = only(e for e in flat.equations if e.lhs isa EarthSciAST.OpExpr && e.lhs.op == "faq")
    gathered = Ref(false)
    EarthSciAST.foreach_subexpr(eq.rhs.expr_body) do x
        if x isa EarthSciAST.OpExpr && x.op == "index" && x.args[1] isa EarthSciAST.VarExpr &&
                x.args[1].name == "M.k"
            gathered[] = length(x.args) == 3
        end
        nothing
    end
    @test gathered[]

    # Built and evaluated, `D(c[i, j]) = (a[i] + b[j]) * c[i, j]`.
    prob = EarthSciAST.esm_problem(file, (0.0, 1.0))
    du = zeros(length(prob.u0))
    prob.f!(du, copy(prob.u0), prob.p, 0.0)
    a, b = [1.0, 2.0, 3.0], [10.0, 20.0]
    for i in 1:3, j in 1:2
        @test du[Int(prob.var_map["M.c[$i,$j]"])] ≈ a[i] + b[j]
    end
end

@testset "initialization equations are named by flatten" begin
    doc = """
    {
      "esm": "1.3.0",
      "metadata": {"name": "init_names"},
      "models": {
        "A": {
          "variables": {"x": {"type": "unknown", "units": "1", "default": 0.0},
                        "p": {"type": "parameter", "units": "1", "default": 2.0}},
          "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "p"}],
          "initialization_equations": [{"lhs": "x", "rhs": {"op": "*", "args": ["p", 3]}}]
        },
        "B": {
          "variables": {"q": {"type": "parameter", "units": "1", "default": 5.0}},
          "equations": []
        }
      },
      "coupling": [{"type": "variable_map", "from": "B.q", "to": "A.p", "transform": "param_to_var"}]
    }
    """
    # The deprecated block is read as the explicit initial condition
    # `ic(x) ~ p * 3` (esm-spec §11.4.4), which flatten files in `field_ics`.
    flat = EarthSciAST.flatten(EarthSciAST.load_string(doc))
    @test isempty(flat.initialization_equations)
    init = only(flat.field_ics)
    @test first(init) == "A.x"
    # Namespaced, then substituted by the `variable_map` as the equations are.
    @test EarthSciAST.free_variables(last(init)) == Set(["B.q"])
    # Kept by a copy.
    @test only(EarthSciAST.FlattenedSystem(flat; domain = nothing).field_ics) === init
end

@testset "the subset maps are read off their parents" begin
    flat = EarthSciAST.FlattenedSystem(;
        parameters = EarthSciAST.OrderedDict(
            "M.a" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = 1.0),
            "M.b" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = 2.0),
        ),
        discrete_parameters = ["M.b", "M.gone"]
    )
    @test collect(keys(flat.discrete_parameters)) == ["M.b"]
    newer = EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = 3.0)
    flat2 = EarthSciAST.FlattenedSystem(
        flat; parameters = EarthSciAST.OrderedDict("M.b" => newer)
    )
    @test flat2.discrete_parameters["M.b"] === newer
    @test :discrete_parameters in propertynames(flat2)
    @test_throws ArgumentError EarthSciAST.FlattenedSystem(flat; no_such_field = 1)
end

# A renaming `operator_compose` merge reaches the guesses (esm-spec §6.2): a
# guess filed under the merged-away name (`Photo.O3`, merged into
# `Chem.ozone`) moves to the name that survives, and a guess reading it reads
# the survivor. A guess the survivor carries itself outranks the moved one.
@testset "flatten: a merge re-keys the guesses" begin
    function doc(chem_guess)
        d = Dict{String, Any}(
            "esm" => "2.0.0", "metadata" => Dict("name" => "T"),
            "models" => Dict(
                "Chem" => Dict{String, Any}(
                    "variables" => Dict(
                        "ozone" => Dict("type" => "unknown", "default" => 1.0),
                        "k" => Dict("type" => "parameter", "default" => 0.5)
                    ),
                    "equations" => Any[Dict("lhs" => _jop("D", "ozone"; wrt = "t"), "rhs" => "k")]
                ),
                "Photo" => Dict{String, Any}(
                    "variables" => Dict(
                        "O3" => Dict("type" => "unknown", "default" => 1.0),
                        "y" => Dict("type" => "unknown"),
                        "j" => Dict("type" => "parameter", "default" => 2.0)
                    ),
                    "equations" => Any[
                        Dict("lhs" => _jop("D", "O3"; wrt = "t"), "rhs" => _jop("*", "j", "O3")),
                        Dict("lhs" => 0.0, "rhs" => _jop("-", "y", "O3")),
                    ],
                    "guesses" => Dict("O3" => _jop("*", 2.0, "j"), "y" => _jop("*", 3.0, "O3"))
                )
            ),
            "coupling" => Any[
                Dict(
                    "type" => "operator_compose", "systems" => ["Chem", "Photo"],
                    "translate" => Dict("Chem.ozone" => "Photo.O3")
                ),
            ]
        )
        chem_guess && (d["models"]["Chem"]["guesses"] = Dict("ozone" => 7.0))
        return d
    end
    flat = EarthSciAST.flatten(EarthSciAST.load_document(doc(false)))
    @test !haskey(flat.guesses, "Photo.O3")
    @test _cj(flat.guesses["Chem.ozone"]) == _cj(_op("*", _N(2.0), _V("Photo.j")))
    @test EarthSciAST.free_variables(flat.guesses["Photo.y"]) == Set(["Chem.ozone"])
    flat = EarthSciAST.flatten(EarthSciAST.load_document(doc(true)))
    @test !haskey(flat.guesses, "Photo.O3")
    @test flat.guesses["Chem.ozone"] == 7.0
end

# An arrayed unknown's region cover (esm-spec §4.9.4 item 2, Q-149): its
# equations count as one when their left-hand regions cover its index space
# exactly once; a gap or an overlap is refused as `equation_count_mismatch`.
const _COVER_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "array_region_cover", "fixtures")

# A model `Rod` whose unknown `u` (shape `shape`, or none) is written by the
# left-hand sides `lhss`, each with right-hand side 0; `sets` are the index sets.
function _cover_doc(lhss; shape = ["x"], sets = Dict("x" => Dict("kind" => "interval", "size" => 10)))
    u = Dict{String, Any}("type" => "unknown", "units" => "1", "default" => 0.0)
    shape === nothing || (u["shape"] = shape)
    return EarthSciAST.load_string(
        JSON3.write(
            Dict(
                "esm" => "2.6.0", "metadata" => Dict("name" => "cover"), "index_sets" => sets,
                "models" => Dict(
                    "Rod" => Dict(
                        "variables" => Dict("u" => u),
                        "equations" => [Dict("lhs" => l, "rhs" => 0) for l in lhss]
                    )
                )
            )
        )
    )
end
_cd(e) = Dict("op" => "D", "args" => [e], "wrt" => "t")
_ci(k...) = Dict("op" => "index", "args" => Any["u", k...])
_cplus(s, c) = Dict("op" => "+", "args" => [s, c])
# `faq` over `output_idx` with `ranges`, writing `D(index(u, subs…))`.
_cfaq(subs, ranges) = Dict(
    "op" => "faq", "args" => [], "output_idx" => collect(keys(ranges)),
    "expr" => _cd(_ci(subs...)), "ranges" => ranges
)
function _cover_refusal(file)
    return try
        flatten(file)
        nothing
    catch e
        e
    end
end

@testset "region cover of an arrayed unknown (esm-spec §4.9.4, Q-149)" begin
    @testset "disjoint strips sharing their first-axis extent" begin
        size = 16_000
        strips = [EarthSciAST._cover_axis.([1, j], [2, j]) for j in 1:size]
        index = EarthSciAST._cover_box_index(strips, collect(eachindex(strips)))
        @test all(j -> EarthSciAST._cover_first_before(index, strips[j], j) == j, eachindex(strips))
    end

    @testset "the shared fixtures" begin
        exact = EarthSciAST.load_path(joinpath(_COVER_DIR, "cover_exact.esm"))
        @test flatten(exact) isa FlattenedSystem
        @test !any(e -> e.error_type == "equation_count_mismatch", EarthSciAST.validate(exact).structural_errors)
        for (f, what) in (("cover_gap.esm", "by none of them"), ("cover_overlap.esm", "twice"))
            file = EarthSciAST.load_path(joinpath(_COVER_DIR, f))
            # validate counts the region equations as one: only flatten refuses.
            @test !any(e -> e.error_type == "equation_count_mismatch", EarthSciAST.validate(file).structural_errors)
            err = _cover_refusal(file)
            @test err isa EarthSciAST.FlattenRefusal && err.code == "equation_count_mismatch"
            @test occursin("Rod.u[9]", err.message) && occursin(what, err.message)
        end
    end

    @testset "a build refuses the same cover" begin
        err = try
            EarthSciAST._flatten_for_build(EarthSciAST.load_path(joinpath(_COVER_DIR, "cover_gap.esm")))
            nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal && err.code == "equation_count_mismatch"
    end

    @testset "balance refusal checks indexed extents without rewriting the RHS" begin
        n = 512
        vars = Dict{String, Any}(
            "u" => Dict("type" => "unknown", "shape" => ["x"]),
            "missing" => Dict("type" => "unknown"),
        )
        for i in 1:n
            vars["p$i"] = Dict("type" => "parameter", "default" => 1.0)
        end
        rhs = foldl(_cplus, ("p$i" for i in 1:n))
        file(extent) = EarthSciAST.load_document(
            Dict(
                "esm" => "2.6.0", "metadata" => Dict("name" => "indexed balance"),
                "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => n)),
                "models" => Dict(
                    "Rod" => Dict(
                        "variables" => vars, "equations" => [
                            Dict("lhs" => _jfaq(_ci("i"), ["i"], [("i", 1, extent)]), "rhs" => rhs),
                        ]
                    )
                ),
            )
        )
        build_refusal(f) = try
            EarthSciAST._flatten_for_build(f)
            nothing
        catch e
            e
        end
        balanced_field = file(n)
        err = build_refusal(balanced_field)
        @test err isa EarthSciAST.FlattenRefusal && err.code == "equation_count_mismatch"
        err = build_refusal(file(n - 1))
        @test err isa EarthSciAST.TreeWalkError && err.code == "array_shape_mismatch"
        # Measure the extra work of the balance error path after flattening.
        unchecked(f) = EarthSciAST._flatten_unbalanced(f)
        unchecked(balanced_field)
        @test (@allocated build_refusal(balanced_field)) < (@allocated unchecked(balanced_field)) + 2^20
    end

    @testset "a whole-variable equation beside an element equation overlaps" begin
        err = _cover_refusal(_cover_doc([_cd("u"), _cd(_ci(3))]))
        @test err isa EarthSciAST.FlattenRefusal && occursin("Rod.u[3]", err.message)
        @test flatten(_cover_doc([_cd("u")])) isa FlattenedSystem
    end

    @testset "an element outside the declared space" begin
        err = _cover_refusal(_cover_doc([_cfaq(["i"], Dict("i" => [1, 10])), _cd(_ci(11))]))
        @test err isa EarthSciAST.FlattenRefusal && occursin("Rod.u[11], outside", err.message)
    end

    @testset "no declared shape: the space runs from the smallest to the largest index written" begin
        err = _cover_refusal(_cover_doc([_cd(_ci(1)), _cd(_ci(3))]; shape = nothing))
        @test err isa EarthSciAST.FlattenRefusal && occursin("Rod.u[2]", err.message)
        @test flatten(_cover_doc([_cd(_ci(1)), _cd(_ci(2))]; shape = nothing)) isa FlattenedSystem
        # An origin other than 1 leaves nothing uncovered below it.
        @test flatten(_cover_doc([_cd(_ci(3)), _cd(_ci(4))]; shape = nothing)) isa FlattenedSystem
        @test flatten(
            EarthSciAST.load_path(joinpath(TESTUTILS_REPO_ROOT, "tests", "fixtures", "native_probes", "offset_origin_observed.esm"))
        ) isa FlattenedSystem
    end

    @testset "a `{from}` range and an offset subscript" begin
        sets = Dict("x" => Dict("kind" => "interval", "size" => 10), "y" => Dict("kind" => "interval", "size" => 9))
        ok = _cover_doc(
            [_cfaq([_cplus("i", 1)], Dict("i" => Dict("from" => "y"))), _cd(_ci(1))]; sets
        )
        @test flatten(ok) isa FlattenedSystem
    end

    @testset "two axes: a gap found without enumerating elements" begin
        sets = Dict("x" => Dict("kind" => "interval", "size" => 4), "y" => Dict("kind" => "interval", "size" => 5))
        two(ri, rj) = _cfaq(["i", "j"], Dict("i" => ri, "j" => rj))
        cover = [two([1, 4], [1, 2]), two([1, 2], [3, 5]), two([3, 4], [3, 4])]   # misses (3..4, 5)
        err = _cover_refusal(_cover_doc(cover; shape = ["x", "y"], sets))
        @test err isa EarthSciAST.FlattenRefusal && occursin("Rod.u[3, 5]", err.message)
        push!(cover, two([3, 4], [5, 5]))
        @test flatten(_cover_doc(cover; shape = ["x", "y"], sets)) isa FlattenedSystem
        overlap = [two([1, 4], [1, 3]), two([2, 3], [3, 5]), two([1, 1], [4, 5]), two([4, 4], [4, 5])]
        err = _cover_refusal(_cover_doc(overlap; shape = ["x", "y"], sets))
        @test err isa EarthSciAST.FlattenRefusal && occursin("Rod.u[2, 3]", err.message)
    end
end

# esm-spec §4.6 one level down: a subsystem's bare reference names its own
# variable, and a dotted one headed by its own subsystem key is read below it
# only; validate reports either at the subsystem's equation side and flatten
# refuses it with the same code.
@testset "a subsystem reference it does not declare is refused" begin
    for (f, code, var) in (
            ("undefined_variable_in_subsystem.esm", "undefined_variable", "zzz"),
            ("scoped_ref_local_head_no_fallback_nested.esm", "unresolved_scoped_ref", "B.k"),
        )
        file = EarthSciAST.load_path(joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", f))
        at = "/models/A/subsystems/S/equations/0/rhs"
        @test any(
            e -> (e.error_type, e.path, e.details["variable"]) == (code, at, var),
            EarthSciAST.validate(file).structural_errors
        )
        err = _cover_refusal(file)
        @test err isa EarthSciAST.FlattenRefusal && err.code == code && occursin(at, err.message)
    end
end

# A reaction system's references are read as a model's are, at every depth
# (esm-spec §4.6, §4.9.5).
@testset "a reaction system reference is resolved as a model's is" begin
    load(rel) = EarthSciAST.load_path(joinpath(TESTUTILS_REPO_ROOT, "tests", rel))
    @test length(flatten(load("valid/reaction_rate_reads_subsystem.esm")).equations) == 4
    for (f, code, at) in (
            (
                "undefined_names_in_reaction_subsystem.esm", "undefined_parameter",
                "/reaction_systems/Chem/subsystems/Slow/reactions/0/rate",
            ),
            (
                "unresolved_scoped_ref_in_reaction_rate.esm", "unresolved_scoped_ref",
                "/reaction_systems/Chem/reactions/0/rate",
            ),
        )
        err = _cover_refusal(load(joinpath("invalid", f)))
        @test err isa EarthSciAST.FlattenRefusal && err.code == code && occursin(at, err.message)
    end
end

@testset "flatten refuses a missing top-level scoped equation reference" begin
    file = EarthSciAST.load_string(
        """
        {"esm":"2.7.0","metadata":{"name":"Missing qualified member"},"models":{
          "A":{"variables":{"x":{"type":"unknown","units":"1"}},
               "equations":[{"lhs":{"op":"D","args":["x"],"wrt":"t"},"rhs":"Missing.k"}]}
        }}
        """
    )
    err = _cover_refusal(file)
    @test err isa EarthSciAST.FlattenRefusal && err.code == "unresolved_scoped_ref"
    @test occursin("/models/A/equations/0/rhs", err.message)

    @testset "scoped preflight allocates linearly on long sums" begin
        equations = file.models["A"].equations
        eq = only(equations)
        long_sum(n) = foldl(1:n; init = eq.rhs) do lhs, i
            _op("+", lhs, _V("p$i"))
        end
        function preflight(rhs)
            equations[1] = Equation(eq.lhs, rhs)
            return EarthSciAST._local_scoped_ref_errors(file)
        end
        small, large = long_sum(512), long_sum(2048)
        @test only(preflight(small)).details["variable"] == "Missing.k"
        @test only(preflight(large)).details["variable"] == "Missing.k"
        @test (@allocated preflight(large)) < 6 * (@allocated preflight(small))

        shared = _op("+", _V("Axis.k"), _V("Free.k"))
        integral = _op("integral", shared; int_var = "Axis.k")
        @test EarthSciAST._dotted_free_reads(integral) == Set(["Free.k"])
        @test EarthSciAST._dotted_free_reads(_op("+", shared, integral)) == Set(["Axis.k", "Free.k"])
    end
end

# esm-spec §10.2 "Every endpoint names a variable": each `translate` key and
# value, qualified (a dotless key with `systems[1]`, a dotless value with
# `systems[2]`), names a declared variable. Only a VALUE of `_var` or `B._var`
# is exempt. An endpoint naming nothing is refused by validate and by flatten.
@testset "flatten: every translate endpoint names a variable" begin
    function doc(translate)
        return Dict{String, Any}(
            "esm" => "2.6.0", "metadata" => Dict("name" => "T"),
            "models" => Dict(
                "Chem" => Dict{String, Any}(
                    "variables" => Dict("ozone" => Dict("type" => "unknown", "default" => 1.0)),
                    "equations" => Any[Dict("lhs" => _jop("D", "ozone"; wrt = "t"), "rhs" => 0.0)]
                ),
                "Photo" => Dict{String, Any}(
                    "variables" => Dict(
                        "O3" => Dict("type" => "unknown", "default" => 1.0),
                        "j" => Dict("type" => "parameter", "default" => 2.0)
                    ),
                    "equations" => Any[Dict("lhs" => _jop("D", "O3"; wrt = "t"), "rhs" => _jop("*", "j", "O3"))]
                )
            ),
            "coupling" => Any[
                Dict(
                    "type" => "operator_compose", "systems" => ["Chem", "Photo"],
                    "translate" => translate, "require_match" => false
                ),
            ]
        )
    end
    for translate in (
            Dict("ozone" => "O3"), Dict("Chem.ozone" => Dict("var" => "Photo.O3", "factor" => 2.0)),
            Dict("ozone" => "_var"), Dict("ozone" => "Photo._var"), Dict("ozone" => "j"),
        )
        file = EarthSciAST.load_document(doc(translate))
        @test isempty(filter(e -> e.error_type == "unresolved_scoped_ref", validate(file).structural_errors))
        @test EarthSciAST.flatten(file) isa FlattenedSystem
    end
    for (translate, endpoint) in (
            (Dict("ozone" => "nonexistent_var"), "Photo.nonexistent_var"),
            (Dict("ozon" => "O3"), "Chem.ozon"),
            (Dict("ozone" => Dict("var" => "Photo.O4")), "Photo.O4"),
            (Dict("ozone" => "Chem._var"), "Chem._var"),
            (Dict("_var" => "O3"), "_var"),
        )
        file = EarthSciAST.load_document(doc(translate))
        found = filter(e -> e.error_type == "unresolved_scoped_ref", validate(file).structural_errors)
        @test length(found) == 1 && only(found).path == "/coupling/0" &&
            only(found).details["reference"] == endpoint
        err = try
            EarthSciAST.flatten(file)
            nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal && error_code(err) == "unresolved_scoped_ref" &&
            occursin("'$endpoint'", sprint(showerror, err))
    end
end

@testset "`_var` stands for the target's ODE states only (esm-spec §6.4)" begin
    # `Chem` has an ODE state `a`, an algebraic unknown `h` and an arrayed
    # observed `m`. Before this rule was applied here, `_var` stood for all
    # three: `Adv` also wrote `D(Chem.h)` and `D(Chem.m)`, the first a second
    # equation for `h` and the second a derivative merged into a definition.
    chem = Dict(
        "variables" => Dict(
            "a" => Dict("type" => "unknown", "default" => 1.0),
            "h" => Dict("type" => "unknown", "default" => 1.0),
            "m" => Dict("type" => "unknown", "shape" => ["x"]),
        ),
        "equations" => [
            Dict("lhs" => _jop("D", "a"; wrt = "t"), "rhs" => _jop("-", "a")),
            Dict("lhs" => 0, "rhs" => _jop("-", "h", "a")),
            Dict(
                "lhs" => _jfaq(_jop("index", "m", "i"), ["i"], [("i", 1, 2)]),
                "rhs" => _jfaq(_jop("*", "i", "a"), ["i"], [("i", 1, 2)])
            ),
        ]
    )
    adv = Dict(
        "variables" => Dict("u" => Dict("type" => "parameter", "default" => 0.5)),
        "equations" => [Dict("lhs" => _jop("D", "_var"; wrt = "t"), "rhs" => _jop("*", "u", "_var"))]
    )
    flat = flatten(
        EarthSciAST.load_document(
            Dict(
                "esm" => EarthSciAST.SCHEMA_VERSION, "metadata" => Dict("name" => "ode_states_only"),
                "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => 2)),
                "models" => Dict("Chem" => chem, "Adv" => adv),
                "coupling" => [Dict("type" => "operator_compose", "systems" => ["Chem", "Adv"])]
            )
        )
    )
    @test length(flat.equations) == 3
    @test [EarthSciAST.lhs_dependent_variable(eq.lhs) for eq in flat.equations] == ["Chem.a", nothing, "Chem.m"]
    @test collect(keys(flat.algebraic_variables)) == ["Chem.h"]
    @test collect(keys(flat.observed_variables)) == ["Chem.m"]
end
