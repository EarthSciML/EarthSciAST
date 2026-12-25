"""
Tests for ESM Format structural validation functionality.
"""

using Test
using EarthSciAST
using OrderedCollections: OrderedDict

include("testutils.jl")  # TESTUTILS_REPO_ROOT + _require_fixture

@testset "Structural Validation" begin

    @testset "StructuralError struct" begin
        error = EarthSciAST.StructuralError("/models/test/equations", "Test error message", "missing_equation")
        @test error.path == "/models/test/equations"
        @test error.message == "Test error message"
        @test error.error_type == "missing_equation"
    end

    @testset "ValidationResult struct" begin
        schema_errors = [EarthSciAST.SchemaError("/", "Schema error", "required")]
        structural_errors = [EarthSciAST.StructuralError("models.test", "Structural error", "missing_equation")]
        # `unit_warnings` is a STRUCTURED record, matching the
        # Python/TypeScript/Go bindings and CONFORMANCE_SPEC §3.1 — not a bare
        # string, so a caller can route findings by `code`.
        unit_warnings = [
            EarthSciAST.UnitWarning(
                "/models/m/equations/0",
                "dimensional_mismatch", "Unit warning"
            ),
        ]

        # Test constructor
        result = EarthSciAST.ValidationResult(schema_errors, structural_errors, unit_warnings = unit_warnings)
        @test result.is_valid == false
        @test length(result.schema_errors) == 1
        @test length(result.structural_errors) == 1
        @test length(result.unit_warnings) == 1
        w = result.unit_warnings[1]
        @test w.path == "/models/m/equations/0"
        @test w.code == "dimensional_mismatch"
        @test w.message == "Unit warning"
        @test w.lhs_units == ""
        @test w.rhs_units == ""

        # Test valid case
        result_valid = EarthSciAST.ValidationResult(EarthSciAST.SchemaError[], EarthSciAST.StructuralError[])
        @test result_valid.is_valid == true
        @test isempty(result_valid.schema_errors)
        @test isempty(result_valid.structural_errors)
        @test isempty(result_valid.unit_warnings)
    end

    @testset "validate_structural function" begin
        metadata = EarthSciAST.Metadata("test-model")

        @testset "Missing equation for state variable" begin
            # Create a model with missing equation for state variable
            variables = Dict(
                "x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0),
                "y" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 2.0),
                "k" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable, default = 0.5)
            )

            equations = [
                EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.VarExpr("y")),
                # Missing equation for state variable y
            ]

            model = EarthSciAST.Model(variables, equations)
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            errors = EarthSciAST.validate_structural(esm_file)
            @test length(errors) == 1
            # The shared cross-binding contract (tests/invalid/expected_errors.json)
            # pins the balance under one code, `equation_count_mismatch`,
            # reported at the MODEL's pointer (a balance is a property of the
            # model, not of any single equation). From esm 1.0.0 the balance is
            # stated over UNKNOWNS and EQUATIONS (esm-spec §4.9.4), and
            # `missing_equations_for` names the unknowns nothing defines — the
            # discriminating power the retired `missing_observed_expr` carried.
            @test errors[1].path == "/models/test_model"
            @test errors[1].message ==
                "Number of equations (1) does not match number of unknowns (2)"
            @test errors[1].details["equations"] == 1
            @test errors[1].details["missing_equations_for"] == ["y"]
            @test errors[1].error_type == "equation_count_mismatch"
        end

        @testset "Model balance accepts self-qualified left-hand sides" begin
            variables = Dict("x" => ModelVariable(UnknownVariable, default = 1.0))
            for scoped in ("Mini.x", "Mini.Inner.x")
                lhs = OpExpr("D", ASTExpr[VarExpr(scoped)]; wrt = "t")
                inner = Model(variables, [Equation(lhs, NumExpr(0.0))])
                root = scoped == "Mini.x" ? inner :
                    Model(Dict{String, ModelVariable}(), Equation[]; subsystems = Dict("Inner" => inner))
                file = EsmFile("2.6.0", metadata; models = Dict("Mini" => root))

                @test isempty(EarthSciAST.validate_structural(file))
            end

        end

        # esm-spec §4.9.4: an equation for another model's unknown counts for the
        # model that holds it, so validate accepts each of these and flatten
        # judges the composed system.
        @testset "An equation for another model's unknown is judged at flatten" begin
            d(name) = OpExpr("D", ASTExpr[VarExpr(name)]; wrt = "t")
            u() = ModelVariable(UnknownVariable, default = 1.0)
            both(mini, other) = EsmFile("2.6.0", metadata; models = OrderedDict("Mini" => mini, "Other" => other))
            function refused(file)
                @test isempty(EarthSciAST.validate_structural(file))
                err = try
                    flatten(file)
                    nothing
                catch e
                    e
                end
                @test err isa EarthSciAST.FlattenError
                @test_throws EarthSciAST.FlattenError esm_problem(file, (0.0, 1.0))
                return EarthSciAST.error_code(err), sprint(showerror, err)
            end
            x() = Dict("x" => u())
            one(lhs, rhs) = Model(x(), [Equation(lhs, rhs)])

            # The same right-hand side: one equation is left, and `Mini.x` has none.
            code, text = refused(both(one(d("Other.x"), NumExpr(0.0)), one(d("x"), NumExpr(0.0))))
            @test code == "equation_count_mismatch" && occursin("1 equations for 2 unknowns; no equation targets Mini.x", text)
            # `2` and `2.0`, and a `D` with and without `wrt`, are the same.
            rhs(v, w) = OpExpr("+", ASTExpr[v, OpExpr("D", ASTExpr[VarExpr("Other.y")]; wrt = w)])
            other = Model(
                Dict("x" => u(), "y" => u()),
                [Equation(d("x"), rhs(IntExpr(2), nothing)), Equation(d("y"), NumExpr(1.0))]
            )
            code, _ = refused(both(one(d("Other.x"), rhs(NumExpr(2.0), "t")), other))
            @test code == "equation_count_mismatch"

            # Different ones, of a state and of an observed.
            for (l, r) in ((d("Other.x"), d("x")), (VarExpr("Other.x"), VarExpr("x")))
                code, text = refused(both(one(l, NumExpr(1.0)), one(r, NumExpr(2.0))))
                @test code == "conflicting_derivative" && occursin("Other.x", text) && occursin("Mini and Other", text)
            end

            code, text = refused(both(one(VarExpr("Other.x"), NumExpr(1.0)), one(d("x"), NumExpr(2.0))))
            @test code == "equation_count_mismatch" && occursin("'Other.x'", text)
            @test occursin("`$(Equation(VarExpr("Other.x"), NumExpr(1.0)))`", text)
            @test occursin("`$(Equation(d("Other.x"), NumExpr(2.0)))`", text)

            # A derivative and a bare equation are no repetition, whatever their
            # values: the unknown is defined twice (CONFORMANCE §5.52), and the
            # message names it and both equations.
            for (l, r) in ((VarExpr("Other.x"), d("x")), (d("Other.x"), VarExpr("x")))
                code, text = refused(both(one(l, NumExpr(1.0)), one(r, NumExpr(1.0))))
                @test code == "equation_count_mismatch" && occursin("'Other.x'", text)
                @test all(e -> occursin("`$(Equation(e, NumExpr(1.0)))`", text), (d("Other.x"), VarExpr("Other.x")))
            end

            sets = Dict("i" => EarthSciAST.IndexSet("interval"; size = 2))
            a = ModelVariable(ParameterVariable; shape = ["i"], default = 1.0)
            read_a = OpExpr("index", ASTExpr[VarExpr("a"), IntExpr(1)])
            mini = Model(Dict("x" => u(), "a" => a), [Equation(VarExpr("Other.x"), read_a)])
            models = OrderedDict("Mini" => mini, "Other" => one(VarExpr("x"), NumExpr(2.0)))
            code, _ = refused(EsmFile("2.6.0", metadata; models, index_sets = sets))
            @test code == "conflicting_derivative"

            # Both whole-array writes must reach the coverage check.
            arr = ModelVariable(UnknownVariable; shape = ["i"], default = 0.0)
            sub = Model(Dict("u" => arr), [Equation(VarExpr("u"), NumExpr(0.0))])
            parent = Model(
                Dict{String, ModelVariable}(), [Equation(VarExpr("Sub.u"), NumExpr(0.0))];
                subsystems = Dict("Sub" => sub)
            )
            code, text = refused(EsmFile("2.6.0", metadata; models = Dict("P" => parent), index_sets = sets))
            @test code == "equation_count_mismatch" && occursin("P.Sub.u (whole)", text)

            # `Other.x` is an array only by the pointwise lift. Merged before the
            # lift, one of its two writes would be dropped and the other accepted.
            # The coupling entry keeps `Mini`, without an unknown, from validate's count.
            p() = ModelVariable(ParameterVariable, default = 1.0)
            other = Model(Dict("x" => u(), "a" => a, "p" => p()), [Equation(d("x"), VarExpr("a"))])
            mini = Model(Dict("q" => p()), [Equation(d("Other.x"), VarExpr("Other.a"))])
            models = OrderedDict("Mini" => mini, "Other" => other)
            coupling = [CouplingVariableMap("Other.p", "Mini.q", "param_to_var")]
            code, text = refused(EsmFile("2.6.0", metadata; models, index_sets = sets, coupling))
            @test code == "equation_count_mismatch" && occursin("element Other.x[1] twice", text)

            # One more unknown in `Mini`, which has its own equation for `x`.
            mini = Model(
                Dict("x" => u(), "y" => u()),
                [Equation(d("x"), NumExpr(0.0)), Equation(d("Other.x"), NumExpr(0.0))]
            )
            code, text = refused(both(mini, one(d("x"), NumExpr(0.0))))
            @test code == "equation_count_mismatch" && occursin("no equation targets Mini.y", text)

            # Each defines the other's unknown: balanced, and defined once.
            file = both(one(d("Other.x"), NumExpr(1.0)), one(d("Mini.x"), NumExpr(2.0)))
            @test isempty(EarthSciAST.validate_structural(file))
            @test length(flatten(file).equations) == 2
        end

        # An unknown only the right side of an implicit equation names has its
        # equation; a name only a left side names is undefined.
        @testset "Model balance and implicit equations" begin
            shared(parts...) = validate(EarthSciAST.load_path(joinpath(TESTUTILS_REPO_ROOT, "tests", parts...)))
            @test shared("valid", "implicit_equation_zero_left.esm").is_valid
            errors = shared("invalid", "undefined_variable_in_lhs.esm").structural_errors
            @test [(e.path, e.error_type) for e in errors] == [("/models/M/equations/1/lhs", "undefined_variable")]
        end

        # esm-spec §4.9.4 layer 1 (Q-134): the count is per TOP-LEVEL model, over
        # the unknowns and non-`ic` equations of its whole inline subtree. A
        # subsystem is never reported on its own.
        @testset "Model balance counts the subtree" begin
            u() = ModelVariable(UnknownVariable, default = 1.0)
            d(name) = Equation(OpExpr("D", ASTExpr[VarExpr(name)]; wrt = "t"), NumExpr(0.0))
            balance(errors) = [
                (e.path, e.message, e.details) for e in errors
                    if e.error_type == "equation_count_mismatch"
            ]
            # A parent writing the equation of a subsystem's unknown balances.
            sub = Model(Dict("x" => u()), Equation[])
            parent = Model(Dict("y" => u()), [d("y"), d("Sub.x")]; subsystems = Dict("Sub" => sub))
            file = EsmFile("2.6.0", metadata; models = Dict("P" => parent))
            @test isempty(balance(EarthSciAST.validate_structural(file)))

            # The shortfall is reported at the top-level model, with unknowns
            # relative to it; the subsystem gets no report of its own.
            deep = Model(Dict("z" => u()), Equation[])
            sub2 = Model(Dict("x" => u()), [d("x")]; subsystems = Dict("Deep" => deep))
            short = Model(Dict("y" => u()), [d("y")]; subsystems = Dict("Sub" => sub2))
            file = EsmFile("2.6.0", metadata; models = Dict("P" => short))
            @test balance(EarthSciAST.validate_structural(file)) == [
                (
                    "/models/P", "Number of equations (2) does not match number of unknowns (3)",
                    Dict{String, Any}(
                        "unknowns" => ["Sub.Deep.z", "Sub.x", "y"], "equations" => 2,
                        "missing_equations_for" => ["Sub.Deep.z"],
                    ),
                ),
            ]

            # A model a coupling entry names (by the first segment of `to`) is
            # skipped; another model of the same document is still checked.
            lonely = Model(Dict("w" => u()), Equation[])
            target = Model(
                Dict("w" => u(), "k" => ModelVariable(ParameterVariable, default = 1.0)),
                [d("w")]
            )
            file = EsmFile(
                "2.6.0", metadata;
                models = Dict("Coupled" => lonely, "Target" => target, "Alone" => Model(Dict("v" => u()), Equation[])),
                coupling = EarthSciAST.CouplingEntry[EarthSciAST.CouplingVariableMap("Coupled.w", "Target.k", "param_to_var")]
            )
            @test [b[1] for b in balance(EarthSciAST.validate_structural(file))] == ["/models/Alone"]

            # An operator model (its equations mention `_var`) is skipped.
            op = Model(
                Dict("k" => ModelVariable(ParameterVariable, default = 1.0)),
                [Equation(OpExpr("D", ASTExpr[VarExpr("_var")]; wrt = "t"), VarExpr("k"))]
            )
            file = EsmFile("2.6.0", metadata; models = Dict("Op" => op))
            @test isempty(balance(EarthSciAST.validate_structural(file)))
        end

        # esm-spec §4.9.4 layer 1 (Q-149): an arrayed unknown counts as one
        # unknown, and every equation writing it (whole, element or region) as
        # one equation between them.
        @testset "Model balance counts an arrayed unknown's equations once" begin
            balance(errors) = [
                e.details for e in errors if e.error_type == "equation_count_mismatch"
            ]
            d(e) = OpExpr("D", ASTExpr[e]; wrt = "t")
            ix(k...) = OpExpr("index", ASTExpr[VarExpr("u"), k...])
            stencil = OpExpr(
                "faq", ASTExpr[]; output_idx = Any["i"],
                expr_body = d(ix(OpExpr("+", ASTExpr[VarExpr("i"), IntExpr(1)]))),
                ranges = Dict{String, Any}("i" => Any[1, 8])
            )
            eqs = [Equation(stencil, NumExpr(0.0)), Equation(d(ix(IntExpr(1))), NumExpr(0.0)), Equation(d(ix(IntExpr(10))), NumExpr(0.0))]
            u = ModelVariable(UnknownVariable; default = 0.0, shape = ["x"])
            sets = EarthSciAST.OrderedDict{String, EarthSciAST.IndexSet}("x" => EarthSciAST.IndexSet("interval"; size = 10))
            file = EsmFile("2.6.0", metadata; models = Dict("Rod" => Model(Dict("u" => u), eqs)), index_sets = sets)
            @test isempty(balance(EarthSciAST.validate_structural(file)))
            # Undeclared shape: writing it element by element makes it arrayed.
            bare = ModelVariable(UnknownVariable; default = 0.0)
            file = EsmFile("2.6.0", metadata; models = Dict("Rod" => Model(Dict("u" => bare), eqs)), index_sets = sets)
            @test isempty(balance(EarthSciAST.validate_structural(file)))
            # The three region equations are one equation: a second unknown
            # with no equation is a shortfall of one.
            y = ModelVariable(UnknownVariable; default = 0.0)
            file = EsmFile("2.6.0", metadata; models = Dict("Rod" => Model(Dict("u" => u, "y" => y), eqs)), index_sets = sets)
            @test balance(EarthSciAST.validate_structural(file)) == [
                Dict{String, Any}("unknowns" => ["u", "y"], "equations" => 1, "missing_equations_for" => ["y"]),
            ]
        end

        @testset "faq fixtures balance at validate" begin
            dir = joinpath(TESTUTILS_REPO_ROOT, "tests", "fixtures", "faq")
            for f in sort!(filter(endswith(".esm"), readdir(dir)))
                file = EarthSciAST.load_path(joinpath(dir, f))
                errs = EarthSciAST.validate(file).structural_errors
                @test (f, filter(e -> e.error_type == "equation_count_mismatch", errs)) == (f, [])
                @test (f, EarthSciAST.flatten(file) isa EarthSciAST.FlattenedSystem) == (f, true)
            end
        end

        @testset "Reaction system with undefined species" begin
            species = [EarthSciAST.Species("A"), EarthSciAST.Species("B")]
            reactions = [
                EarthSciAST.Reaction("rxn1", [EarthSciAST.StoichiometryEntry("A", 1)], [EarthSciAST.StoichiometryEntry("C", 1)], EarthSciAST.VarExpr("k1")),  # C not defined
            ]
            # `k1` must be DECLARED, or the rate-reference check fires a second
            # (correct) `undefined_parameter` error and this testset stops
            # isolating the undefined-species rule it exists to test.
            rs = EarthSciAST.ReactionSystem(
                species, reactions,
                parameters = [EarthSciAST.Parameter("k1", 0.1)]
            )
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, reaction_systems = Dict("test_reactions" => rs))

            errors = EarthSciAST.validate_structural(esm_file)
            @test length(errors) == 1
            @test errors[1].path == "/reaction_systems/test_reactions/reactions/0/products/0/species"
            @test occursin("Species 'test_reactions.C' not declared", errors[1].message)
            @test errors[1].error_type == "undefined_species"
        end

        @testset "Reaction with invalid stoichiometry" begin
            # StoichiometryEntry enforces finite, positive stoichiometry at
            # construction, so negative values are rejected before
            # validate_structural ever sees them.
            @test_throws ArgumentError EarthSciAST.StoichiometryEntry("A", -1)
        end

        @testset "Null-null reaction" begin
            species = [EarthSciAST.Species("A")]
            reactions = [
                EarthSciAST.Reaction("rxn1", nothing, nothing, EarthSciAST.VarExpr("k1")),  # No reactants or products
            ]
            # As above: declare `k1` so only the null-null rule fires here.
            rs = EarthSciAST.ReactionSystem(
                species, reactions,
                parameters = [EarthSciAST.Parameter("k1", 0.1)]
            )
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, reaction_systems = Dict("test_reactions" => rs))

            errors = EarthSciAST.validate_structural(esm_file)
            @test length(errors) == 1
            @test errors[1].path == "/reaction_systems/test_reactions/reactions/0"
            @test occursin("null-null reaction", errors[1].message)
            @test errors[1].error_type == "null_reaction"
        end

        @testset "Event with undefined affect variable" begin
            variables = Dict(
                "x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0)
            )
            equations = [
                EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.NumExpr(1.0)),
            ]
            events = [
                EarthSciAST.ContinuousEvent(
                    EarthSciAST.ASTExpr[EarthSciAST.OpExpr("-", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x"), EarthSciAST.NumExpr(10.0)])],
                    [EarthSciAST.AffectEquation("undefined_var", EarthSciAST.NumExpr(0.0))]
                ),
            ]
            model = EarthSciAST.Model(variables, equations, continuous_events = events)
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            errors = EarthSciAST.validate_structural(esm_file)
            @test length(errors) == 1
            @test errors[1].path == "/models/test_model/continuous_events/0/affects/0/lhs"
            @test occursin("Variable 'test_model.undefined_var' in event affects is not declared", errors[1].message)
            @test errors[1].error_type == "event_var_undeclared"
        end

        @testset "Valid model - no errors" begin
            variables = Dict(
                "x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0),
                "k" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable, default = 0.5)
            )
            equations = [
                EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.VarExpr("k")),
            ]
            model = EarthSciAST.Model(variables, equations)
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            errors = EarthSciAST.validate_structural(esm_file)
            @test isempty(errors)
        end
    end

    @testset "validate function - complete validation" begin
        metadata = EarthSciAST.Metadata("test-model")

        @testset "Valid file" begin
            variables = Dict(
                "x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0)
            )
            equations = [
                EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.NumExpr(1.0)),
            ]
            model = EarthSciAST.Model(variables, equations)
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            result = EarthSciAST.validate(esm_file)
            # Note: Schema validation might fail due to simplified conversion in validate function
            @test result isa EarthSciAST.ValidationResult
            @test isempty(result.structural_errors)
            @test isempty(result.unit_warnings)
        end

        @testset "File with structural errors" begin
            variables = Dict(
                "x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0),
                "y" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 2.0)
            )
            equations = [
                EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.NumExpr(1.0)),
                # Missing equation for y
            ]
            model = EarthSciAST.Model(variables, equations)
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            result = EarthSciAST.validate(esm_file)
            @test result isa EarthSciAST.ValidationResult
            @test length(result.structural_errors) == 1
            @test result.is_valid == false  # Should be false due to structural errors
        end
    end

    @testset "validate_coupling_references function" begin
        metadata = EarthSciAST.Metadata("test-model")

        @testset "CouplingOperatorCompose validation" begin
            model = EarthSciAST.Model(
                Dict("x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0)),
                [EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.NumExpr(1.0))]
            )
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            # Valid system reference
            coupling = EarthSciAST.CouplingOperatorCompose(["test_model"])
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling, "/coupling/0")
            @test isempty(errors)

            # Invalid system reference
            coupling_bad = EarthSciAST.CouplingOperatorCompose(["nonexistent_system"])
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling_bad, "/coupling/0")
            @test length(errors) == 1
            @test errors[1].path == "/coupling/0/systems"
            @test occursin("nonexistent_system", errors[1].message)
            @test errors[1].error_type == "undefined_system"
        end

        @testset "CouplingOperatorApply validation" begin
            # The top-level `operators` block was removed (esm-spec v0.3.0 §9
            # closure), so an operator reference can never resolve — it is
            # always flagged undefined.
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata)

            coupling_bad = EarthSciAST.CouplingOperatorApply("nonexistent_op")
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling_bad, "/coupling/0")
            @test length(errors) == 1
            @test errors[1].path == "/coupling/0/operator"
            @test occursin("nonexistent_op", errors[1].message)
            @test errors[1].error_type == "undefined_operator"
        end

        @testset "CouplingCallback validation" begin
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata)

            # Valid callback
            coupling = EarthSciAST.CouplingCallback("my_callback")
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling, "/coupling/0")
            @test isempty(errors)

            # Empty callback ID
            coupling_bad = EarthSciAST.CouplingCallback("")
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling_bad, "/coupling/0")
            @test length(errors) == 1
            @test errors[1].path == "/coupling/0/callback_id"
            @test occursin("empty", errors[1].message)
            @test errors[1].error_type == "empty_callback_id"
        end

        @testset "CouplingVariableMap validation" begin
            model = EarthSciAST.Model(
                Dict("x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable, default = 1.0)),
                [EarthSciAST.Equation(EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")], wrt = "t"), EarthSciAST.NumExpr(1.0))]
            )
            esm_file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("test_model" => model))

            # Valid variable mapping
            coupling = EarthSciAST.CouplingVariableMap("test_model.x", "test_model.x", "identity")
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling, "/coupling/0")
            @test isempty(errors)

            # Invalid 'from' reference
            coupling_bad_from = EarthSciAST.CouplingVariableMap("invalid.ref", "test_model.x", "identity")
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling_bad_from, "/coupling/0")
            @test length(errors) == 1
            @test errors[1].path == "/coupling/0/from"
            @test occursin("invalid.ref", errors[1].message)
            @test errors[1].error_type == "unresolved_scoped_ref"

            # Invalid 'to' reference
            coupling_bad_to = EarthSciAST.CouplingVariableMap("test_model.x", "invalid.ref", "identity")
            errors = EarthSciAST.validate_coupling_references(esm_file, coupling_bad_to, "/coupling/0")
            @test length(errors) == 1
            @test errors[1].path == "/coupling/0/to"
            @test occursin("invalid.ref", errors[1].message)
            @test errors[1].error_type == "unresolved_scoped_ref"
        end
    end

    @testset "Reaction rate units: mass-action dimensional check" begin
        metadata = EarthSciAST.Metadata("test-rxn-units")

        @testset "Second-order reaction with 1/s rate constant is rejected" begin
            # A + B -> C with concentrations in mol/L but rate constant in 1/s
            # (should be L/(mol*s)). Mirrors tests/invalid/units_reaction_rate_mismatch.esm.
            species = [
                EarthSciAST.Species("A"; units = "mol/L", default = 1.0),
                EarthSciAST.Species("B"; units = "mol/L", default = 1.0),
                EarthSciAST.Species("C"; units = "mol/L", default = 0.0),
            ]
            parameters = [EarthSciAST.Parameter("k", 0.1; units = "1/s")]
            reactions = [
                EarthSciAST.Reaction(
                    "R1",
                    [EarthSciAST.StoichiometryEntry("A", 1), EarthSciAST.StoichiometryEntry("B", 1)],
                    [EarthSciAST.StoichiometryEntry("C", 1)],
                    EarthSciAST.VarExpr("k"),
                ),
            ]
            rs = EarthSciAST.ReactionSystem(species, reactions; parameters = parameters)
            errors = EarthSciAST.validate_reaction_rate_units(rs, "/reaction_systems/Bad")
            @test length(errors) == 1
            @test errors[1].error_type == "unit_inconsistency"
            @test errors[1].path == "/reaction_systems/Bad/reactions/0"
        end

        @testset "Correctly-dimensioned second-order rate constant passes" begin
            species = [
                EarthSciAST.Species("A"; units = "mol/L", default = 1.0),
                EarthSciAST.Species("B"; units = "mol/L", default = 1.0),
                EarthSciAST.Species("C"; units = "mol/L", default = 0.0),
            ]
            parameters = [EarthSciAST.Parameter("k", 0.1; units = "L/(mol*s)")]
            reactions = [
                EarthSciAST.Reaction(
                    "R1",
                    [EarthSciAST.StoichiometryEntry("A", 1), EarthSciAST.StoichiometryEntry("B", 1)],
                    [EarthSciAST.StoichiometryEntry("C", 1)],
                    EarthSciAST.VarExpr("k"),
                ),
            ]
            rs = EarthSciAST.ReactionSystem(species, reactions; parameters = parameters)
            errors = EarthSciAST.validate_reaction_rate_units(rs, "/reaction_systems/Good")
            @test isempty(errors)
        end

        @testset "Invalid fixture units_reaction_rate_mismatch.esm is rejected" begin
            fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "units_reaction_rate_mismatch.esm")
            if _require_fixture(fixture_path)
                esm_data = EarthSciAST.load_path(fixture_path)
                result = EarthSciAST.validate(esm_data)
                @test !result.is_valid
                @test any(e -> e.error_type == "unit_inconsistency", result.structural_errors)
                # Unit findings are mirrored into unit_warnings (TS-binding parity)
                @test !isempty(result.unit_warnings)
                @test length(result.unit_warnings) ==
                    count(e -> e.error_type == "unit_inconsistency", result.structural_errors)
                # …and each mirror is the STRUCTURED record (D-8), carrying the
                # promoted structural error's pointer and code verbatim so a
                # caller can filter by code without parsing prose.
                @test all(w -> w isa EarthSciAST.UnitWarning, result.unit_warnings)
                # The `UnitWarning.code` vocabulary is the SECOND, smaller one
                # (Go's UnitFinding* / Rust's UNIT_FINDING_* / TS's
                # UnitWarning['code']) — `dimensional_mismatch`, not the
                # `unit_inconsistency` structural code it was promoted to.
                @test all(w -> w.code == "dimensional_mismatch", result.unit_warnings)
                promoted = [
                    e for e in result.structural_errors
                        if e.error_type == "unit_inconsistency"
                ]
                @test [w.message for w in result.unit_warnings] == [e.message for e in promoted]
                @test [w.path for w in result.unit_warnings] == [e.path for e in promoted]
            end
        end

        # units_dimensional_constant_error.esm declares the ideal gas constant 'R'
        # with units 'kcal/mol' — missing the temperature dimension (canonical is
        # 'J/(mol*K)'). Must be rejected as a structural unit_inconsistency error
        # at the usage site `gas_law_calculation` (mirrors Python's
        # units.UnitValidator._check_physical_constants).
        @testset "Invalid fixture units_dimensional_constant_error.esm is rejected" begin
            fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "units_dimensional_constant_error.esm")
            if _require_fixture(fixture_path)
                esm_data = EarthSciAST.load_path(fixture_path)
                result = EarthSciAST.validate(esm_data)
                @test !result.is_valid
                matching = filter(
                    e -> e.error_type == "unit_inconsistency" &&
                        occursin("Physical constant used with incorrect dimensional analysis", e.message),
                    result.structural_errors
                )
                @test length(matching) >= 1
                if !isempty(matching)
                    err = matching[1]
                    @test err.path == "/models/ConstantUnitsModel/variables/gas_law_calculation"
                    @test occursin("R", err.message)
                    @test occursin("kcal/mol", err.message)
                    @test occursin("J/(mol*K)", err.message)
                end
            end
        end

        # Scale-aware conversion factor check. Observed variable
        # declared in Pa is assigned '50000 * p_atm' where p_atm is in atm;
        # dimensions match but the numeric scale factor should be 101325 Pa/atm.
        # Mirrors Python's units.UnitValidator._check_conversion_factor.
        @testset "Conversion factor mismatch flagged" begin
            variables = Dict{String, EarthSciAST.ModelVariable}(
                "p_atm" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "atm", default = 1.0
                ),
                "converted_pressure" => EarthSciAST.ModelVariable(
                    EarthSciAST.UnknownVariable;
                    units = "Pa"
                ),
            )
            # The defining EQUATION is what makes `converted_pressure` observed from
            # esm 1.0.0 (esm-spec §6.3.1); the declaration carries none.
            model = EarthSciAST.Model(
                variables, EarthSciAST.Equation[
                    EarthSciAST.Equation(
                        EarthSciAST.VarExpr("converted_pressure"),
                        EarthSciAST.OpExpr(
                            "*", EarthSciAST.ASTExpr[
                                EarthSciAST.NumExpr(50000.0),
                                EarthSciAST.VarExpr("p_atm"),
                            ]
                        )
                    ),
                ]
            )
            errors = EarthSciAST.validate_conversion_factor_consistency(model, "/models/M")
            @test length(errors) == 1
            @test errors[1].error_type == "unit_inconsistency"
            @test errors[1].path == "/models/M/variables/converted_pressure"
            @test occursin("declared_factor=50000", errors[1].message)
            @test occursin("expected_factor=101325", errors[1].message)
        end

        @testset "Correct conversion factor passes" begin
            variables = Dict{String, EarthSciAST.ModelVariable}(
                "p_atm" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "atm", default = 1.0
                ),
                "converted_pressure" => EarthSciAST.ModelVariable(
                    EarthSciAST.UnknownVariable;
                    units = "Pa"
                ),
            )
            # The defining EQUATION is what makes `converted_pressure` observed from
            # esm 1.0.0 (esm-spec §6.3.1); the declaration carries none.
            model = EarthSciAST.Model(
                variables, EarthSciAST.Equation[
                    EarthSciAST.Equation(
                        EarthSciAST.VarExpr("converted_pressure"),
                        EarthSciAST.OpExpr(
                            "*", EarthSciAST.ASTExpr[
                                EarthSciAST.NumExpr(101325.0),
                                EarthSciAST.VarExpr("p_atm"),
                            ]
                        )
                    ),
                ]
            )
            errors = EarthSciAST.validate_conversion_factor_consistency(model, "/models/M")
            @test isempty(errors)
        end

        @testset "Affine conversion (degC -> K) is skipped" begin
            # 0 °C = 273.15 K, so the conversion is affine — must not be flagged.
            variables = Dict{String, EarthSciAST.ModelVariable}(
                "T_C" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "°C", default = 0.0
                ),
                "T_K" => EarthSciAST.ModelVariable(
                    EarthSciAST.UnknownVariable;
                    units = "K"
                ),
            )
            # The defining EQUATION is what makes `T_K` observed from
            # esm 1.0.0 (esm-spec §6.3.1); the declaration carries none.
            model = EarthSciAST.Model(
                variables, EarthSciAST.Equation[
                    EarthSciAST.Equation(
                        EarthSciAST.VarExpr("T_K"),
                        EarthSciAST.OpExpr(
                            "*", EarthSciAST.ASTExpr[
                                EarthSciAST.NumExpr(1.0),
                                EarthSciAST.VarExpr("T_C"),
                            ]
                        )
                    ),
                ]
            )
            errors = EarthSciAST.validate_conversion_factor_consistency(model, "/models/M")
            @test isempty(errors)
        end

        @testset "Dimensional mismatch is not a conversion-factor error" begin
            # atm vs m — dimensionally incompatible; other checks handle this,
            # this check silently skips.
            variables = Dict{String, EarthSciAST.ModelVariable}(
                "p_atm" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "atm", default = 1.0
                ),
                "x" => EarthSciAST.ModelVariable(
                    EarthSciAST.UnknownVariable;
                    units = "m"
                ),
            )
            # The defining EQUATION is what makes `x` observed from
            # esm 1.0.0 (esm-spec §6.3.1); the declaration carries none.
            model = EarthSciAST.Model(
                variables, EarthSciAST.Equation[
                    EarthSciAST.Equation(
                        EarthSciAST.VarExpr("x"),
                        EarthSciAST.OpExpr(
                            "*", EarthSciAST.ASTExpr[
                                EarthSciAST.NumExpr(2.0),
                                EarthSciAST.VarExpr("p_atm"),
                            ]
                        )
                    ),
                ]
            )
            errors = EarthSciAST.validate_conversion_factor_consistency(model, "/models/M")
            @test isempty(errors)
        end

        @testset "Invalid fixture units_conversion_factor_error.esm is rejected" begin
            fixture_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "invalid",
                "units_conversion_factor_error.esm"
            )
            if _require_fixture(fixture_path)
                esm_data = EarthSciAST.load_path(fixture_path)
                result = EarthSciAST.validate(esm_data)
                @test !result.is_valid
                matching = filter(
                    e -> e.error_type == "unit_inconsistency" &&
                        occursin("Unit conversion factor is incorrect", e.message),
                    result.structural_errors
                )
                @test length(matching) >= 1
                if !isempty(matching)
                    err = matching[1]
                    @test err.path == "/models/BadUnitsModel/variables/converted_pressure"
                    @test occursin("declared_factor=50000", err.message)
                    @test occursin("expected_factor=101325", err.message)
                end
            end
        end
    end

    @testset "grad/div/laplacian carry no gradient-units rule (§4.2/§4.8.3)" begin
        # esm-spec §4.2: the spatial-calculus sugar is an ordinary open-tier
        # rewrite-target op with NO dimensional rule — "any other op ⇒
        # UNDETERMINABLE" (§4.8.3/§4.8.4). The former bespoke gradient-units
        # rule (`validate_model_gradient_units`, which divided the operand's
        # units by the coordinate's) was REMOVED, so a grad over a coordinate
        # declared without units is DELIBERATELY not an error — the units engine
        # reports the grad dimension as unknown and skips the enclosing check.
        metadata = EarthSciAST.Metadata("test-grad-units")

        grad_model(x_var) = begin
            variables = Dict(
                "c" => EarthSciAST.ModelVariable(
                    EarthSciAST.UnknownVariable, default = 0.0, units = "mol/m^3"
                ),
            )
            x_var !== nothing && (variables["x"] = x_var)
            equations = [
                EarthSciAST.Equation(
                    EarthSciAST.OpExpr(
                        "D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("c")]; wrt = "t"
                    ),
                    EarthSciAST.OpExpr(
                        "grad", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("c")]; dim = "x"
                    )
                ),
            ]
            EarthSciAST.Model(variables, equations)
        end

        # The removed rule is gone as a callable/exported symbol.
        @test !isdefined(EarthSciAST, :validate_model_gradient_units)

        @testset "grad over a units-less / units-bearing / undeclared coordinate is never flagged" begin
            for x_var in (
                    EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable, default = 0.0),
                    EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable, default = 0.0, units = "m"),
                    nothing,
                )
                model = grad_model(x_var)
                file = EarthSciAST.EsmFile("0.1.0", metadata, models = Dict("M" => model))
                result = EarthSciAST.validate(file)
                grad_errs = filter(
                    e -> e.error_type == "unit_inconsistency" &&
                        e.path == "/models/M/equations/0",
                    result.structural_errors
                )
                @test isempty(grad_errs)
            end
        end

        @testset "Invalid fixture units_gradient_operator_mismatch.esm: only the bad_sum finding" begin
            # The reconciled corpus pins ONLY the genuine `m + kg` addition
            # mismatch at .../variables/bad_sum; the grad over the units-less
            # coordinate 'x' MUST NOT be flagged (a binding that emits it is now
            # the one regressing — CONFORMANCE_SPEC §7.1.2 note).
            fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "units_gradient_operator_mismatch.esm")
            if _require_fixture(fixture_path)
                esm_data = EarthSciAST.load_path(fixture_path)
                result = EarthSciAST.validate(esm_data)
                @test !result.is_valid
                bad_sum = filter(
                    e -> e.error_type == "unit_inconsistency" &&
                        e.path == "/models/SpatialModel/variables/bad_sum",
                    result.structural_errors
                )
                @test length(bad_sum) == 1
                grad_errs = filter(
                    e -> e.path == "/models/SpatialModel/equations/0",
                    result.structural_errors
                )
                @test isempty(grad_errs)
            end
        end
    end

    @testset "Undefined bare variables in equations (undefined_variable)" begin
        @testset "A reduction index cannot escape into a sibling makearray value" begin
            sub = OpExpr("+", ASTExpr[VarExpr("k"), VarExpr("i")])
            reduction = OpExpr(
                "faq", ASTExpr[]; ranges = Dict{String, Any}("k" => Any[1, 3]),
                expr_body = OpExpr("index", ASTExpr[VarExpr("u"), sub])
            )
            ma = OpExpr("makearray", ASTExpr[]; values = ASTExpr[reduction, VarExpr("k"), VarExpr("i")])
            file = EsmFile("2.6.0", EarthSciAST.Metadata("Scope"))
            errors = EarthSciAST.validate_expression_references(file, ma, "/rhs"; scope = Set(["u"]))
            @test length(errors) == 1
            @test only(errors).error_type == "undefined_variable"
            @test occursin("k", only(errors).message)
        end

        # Invalid fixture: an undefined variable hidden in an aggregate `expr`
        # body (a non-`args` child) must be rejected. Mirrors Rust/Go/TS/Python.
        @testset "Invalid fixture undefined_variable_in_faq_expr.esm is rejected" begin
            fixture_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "invalid",
                "undefined_variable_in_faq_expr.esm"
            )
            if _require_fixture(fixture_path)
                esm_data = EarthSciAST.load_path(fixture_path)
                result = EarthSciAST.validate(esm_data)
                @test !result.is_valid
                undefs = filter(e -> e.error_type == "undefined_variable", result.structural_errors)
                @test !isempty(undefs)
                @test any(e -> occursin("undefined_xyz", e.message), undefs)
            end
        end

        # A reaction system's inline tests, constraint equations and events are the
        # same sites as a model's: an undefined name in one is `undefined_variable`
        # at the carrying field's pointer (tests/invalid/expected_errors.json).
        for (fixture, pointer) in (
                (
                    "undefined_variable_in_reaction_system_assertion_reference.esm",
                    "/reaction_systems/TestReactions/tests/0/assertions/0/reference",
                ),
                (
                    "undefined_variable_in_reaction_system_constraint_equation.esm",
                    "/reaction_systems/TestReactions/constraint_equations/0/rhs",
                ),
                (
                    "undefined_variable_in_reaction_system_continuous_event_condition.esm",
                    "/reaction_systems/TestReactions/continuous_events/0/conditions/0",
                ),
                (
                    "undefined_variable_in_reaction_system_discrete_event_trigger.esm",
                    "/reaction_systems/TestReactions/discrete_events/0/trigger/expression",
                ),
            )
            @testset "Invalid fixture $fixture is rejected" begin
                fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", fixture)
                if _require_fixture(fixture_path)
                    result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                    @test !result.is_valid
                    @test any(
                        e -> e.error_type == "undefined_variable" && e.path == pointer,
                        result.structural_errors
                    )
                end
            end
        end

        # esm-spec §6.6.2, §6.6.3, §6.6.5: an inline test's assertion target,
        # override keys and assertion rank are checked at validation. Each fixture
        # reports exactly its pinned finding; the spellings fixture validates clean.
        pins = JSON3.read(
            read(
                joinpath(
                    TESTUTILS_REPO_ROOT, "tests", "invalid",
                    "expected_errors.json"
                ), String
            )
        )
        for fixture in (
                "undefined_variable_in_assertion_variable.esm",
                "unknown_override_key_parameter_overrides.esm",
                "unknown_override_key_initial_conditions.esm",
                "unknown_override_key_reaction_system.esm",
                "array_override_without_shape.esm",
                "assertion_rank_mismatch_pointwise_on_shaped.esm",
                "assertion_rank_mismatch_reduce_on_scalar.esm",
                "reference_mentions_time.esm",
                "reference_mentions_renamed_time.esm",
                # esm-spec §6.3 / §6.6.2: inline array data that does not
                # match its declared shape, every axis sized at load.
                "inline_array_shape_mismatch_default.esm",
                "inline_array_shape_mismatch_override.esm",
                "inline_array_shape_mismatch_initial_condition.esm",
                # esm-spec §6.6.5 convention 1.
                "assertion_coords_invalid_unknown_key.esm",
                "assertion_coords_invalid_out_of_range.esm",
                "assertion_coords_invalid_unpinned_dimension.esm",
                # esm-spec §4.7: reported at every node carrying the id.
                "duplicate_node_id.esm",
                "duplicate_subsystem_node_id.esm",
            )
            @testset "Inline-test static check: $fixture" begin
                fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", fixture)
                if _require_fixture(fixture_path)
                    result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                    expected = [(String(e.code), String(e.path)) for e in pins[fixture].structural_errors]
                    @test [(e.error_type, e.path) for e in result.structural_errors] == expected
                end
            end
        end
        @testset "inline reference parameter suffixes" begin
            fixture = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", "inline_test_reference_unique_parameter_suffix.esm")
            source = read(fixture, String)
            @test isempty(validate(load_string(source)).structural_errors)
            raw = JSON3.read(source, Dict{String, Any})
            raw["models"]["R"] = deepcopy(raw["models"]["P"]["subsystems"]["sub"])
            raw["models"]["S"] = Dict(
                "variables" => Dict("h" => Dict("type" => "parameter", "default" => 3, "units" => "1/s")),
                "equations" => [],
            )
            raw["coupling"] = [
                Dict(
                    "type" => "variable_map", "from" => "S.h", "to" => "R.g", "transform" => "identity",
                ),
            ]
            errors = validate(load_string(JSON3.write(raw))).structural_errors
            @test [(e.error_type, e.path) for e in errors] ==
                [("undefined_variable", "/models/P/tests/0/assertions/0/reference")]

            delete!(raw, "coupling")
            g = raw["models"]["R"]["variables"]["g"]
            g["shape"] = ["x"]
            g["default"] = [1, 2, 3]
            @test isempty(validate(load_string(JSON3.write(raw))).structural_errors)
        end
        # esm-spec §8 (esm 1.0.0): a data source is not a coupling endpoint or a
        # scoped-name root, so a `variable_map` whose `from` is owned by a
        # `data_sources` key resolves to nothing.
        @testset "variable_map from a data source is unresolved" begin
            fixture = "variable_map_from_data_source.esm"
            fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", fixture)
            if _require_fixture(fixture_path)
                result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                @test !result.is_valid
                expected = [(String(e.code), String(e.path)) for e in pins[fixture].structural_errors]
                @test [(e.error_type, e.path) for e in result.structural_errors] == expected
            end
        end
        @testset "Inline-test static check: every accepted spelling validates clean" begin
            fixture_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "valid",
                "inline_test_static_check_spellings.esm"
            )
            if _require_fixture(fixture_path)
                result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                @test isempty(result.structural_errors)
            end
        end

        # No false positive: an aggregate whose body references a bound loop
        # index (`i`, introduced by `ranges`) and a declared variable must NOT
        # flag the bound index. Built via the typed API so it is schema-free.
        @testset "Bound loop index in an aggregate is not flagged" begin
            variables = Dict{String, EarthSciAST.ModelVariable}(
                "q" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable),
            )
            agg = EarthSciAST.OpExpr(
                "faq",
                EarthSciAST.ASTExpr[EarthSciAST.VarExpr("q")];
                output_idx = Any["i"],
                ranges = Dict{String, Any}("i" => Dict{String, Any}("from" => "cells")),
                expr_body = EarthSciAST.OpExpr(
                    "*", EarthSciAST.ASTExpr[
                        EarthSciAST.NumExpr(-0.25),
                        EarthSciAST.OpExpr(
                            "index", EarthSciAST.ASTExpr[
                                EarthSciAST.VarExpr("q"), EarthSciAST.VarExpr("i"),
                            ]
                        ),
                    ]
                )
            )
            eq = EarthSciAST.Equation(
                EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("q")]; wrt = "t"),
                agg
            )
            model = EarthSciAST.Model(variables, EarthSciAST.Equation[eq])
            file = EarthSciAST.EsmFile(
                "0.8.0", EarthSciAST.Metadata("AggBoundIdx"),
                models = Dict("M" => model)
            )
            errors = EarthSciAST.validate_model_references(file, model, "/models/M")
            @test !any(e -> e.error_type == "undefined_variable", errors)
        end

        # Negative control on the same shape: swap the reduced array for an
        # undeclared name and confirm it IS flagged (so the check above is not
        # vacuous — the bound index `i` is still excused).
        @testset "Undeclared name inside an aggregate body is flagged" begin
            variables = Dict{String, EarthSciAST.ModelVariable}(
                "q" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable),
            )
            agg = EarthSciAST.OpExpr(
                "faq",
                EarthSciAST.ASTExpr[EarthSciAST.VarExpr("q")];
                output_idx = Any["i"],
                ranges = Dict{String, Any}("i" => Dict{String, Any}("from" => "cells")),
                expr_body = EarthSciAST.OpExpr(
                    "*", EarthSciAST.ASTExpr[
                        EarthSciAST.NumExpr(-0.25),
                        EarthSciAST.OpExpr(
                            "index", EarthSciAST.ASTExpr[
                                EarthSciAST.VarExpr("undefined_zzz"), EarthSciAST.VarExpr("i"),
                            ]
                        ),
                    ]
                )
            )
            eq = EarthSciAST.Equation(
                EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("q")]; wrt = "t"),
                agg
            )
            model = EarthSciAST.Model(variables, EarthSciAST.Equation[eq])
            file = EarthSciAST.EsmFile(
                "0.8.0", EarthSciAST.Metadata("AggBoundIdxBad"),
                models = Dict("M" => model)
            )
            errors = EarthSciAST.validate_model_references(file, model, "/models/M")
            undefs = filter(e -> e.error_type == "undefined_variable", errors)
            @test !isempty(undefs)
            @test any(e -> occursin("undefined_zzz", e.message), undefs)
        end
    end

    # -----------------------------------------------------------------------
    # A diagnostic pointer must address the document AS WRITTEN.
    #
    # Julia's typed model normalizes a scalar `update` into a one-element
    # `Vector{ParameterUpdate}` at parse time (types.jl `_coerce_update_vector`),
    # and the three passes that walk update rules interpolated that SYNTHETIC
    # index unconditionally — so a document writing `update: {...}` was told
    # about `/update/0/from/unit_conversion`, a pointer that resolves to nothing
    # in its own source. The corpus pin for
    # tests/invalid/undefined_variable_in_unit_conversion.esm, and the
    # TypeScript, Python and Go bindings, all say `/update/from/unit_conversion`.
    #
    # The discriminator is `length(rules) == 1`, which is exact rather than a
    # heuristic: `esm-schema.json`'s `ParameterUpdateSpec` array branch is
    # `minItems: 2`. The last testset below pins that schema fact, because if it
    # ever relaxed to `minItems: 1` the length rule would silently become wrong
    # and Julia would need a real wire-form marker instead.
    # -----------------------------------------------------------------------
    @testset "update JSON pointers address the wire form, not the normalized vector" begin
        _bad_expr() = EarthSciAST.OpExpr(
            "*", EarthSciAST.ASTExpr[
                EarthSciAST.VarExpr("k"), EarthSciAST.VarExpr("undefined_xyz"),
            ]
        )

        function _file(update)
            variables = Dict(
                "y" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; units = "1"),
                "k" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "1", default = 1.0
                ),
                "v" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "1", default = 0.0,
                    update = update
                )
            )
            eq = EarthSciAST.Equation(
                EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("y")]; wrt = "t"),
                EarthSciAST.VarExpr("k")
            )
            model = EarthSciAST.Model(variables, EarthSciAST.Equation[eq])
            return EarthSciAST.EsmFile(
                    "1.0.0", EarthSciAST.Metadata("UpdatePointer"),
                    models = Dict("M" => model)
                ), model
        end

        data_rule(expr) = EarthSciAST.ParameterUpdate(
            "data"; source = "L",
            from = EarthSciAST.DataSourceBinding("v"; unit_conversion = expr)
        )
        cond_rule(expr) = EarthSciAST.ParameterUpdate(
            "condition";
            when = EarthSciAST.OpExpr(
                ">", EarthSciAST.ASTExpr[
                    EarthSciAST.VarExpr("y"), EarthSciAST.NumExpr(0.0),
                ]
            ),
            expression = expr
        )

        undef_paths(file, model) = sort!(
            String[
                e.path for e in EarthSciAST.validate_model_references(file, model, "/models/M")
                    if e.error_type == "undefined_variable"
            ]
        )

        @testset "object form: no index segment" begin
            # `unit_conversion`, via _check_update_unit_conversions!
            file, model = _file(data_rule(_bad_expr()))
            errs = EarthSciAST.validate_structural(file)
            paths = String[e.path for e in errs if e.error_type == "undefined_variable"]
            @test "/models/M/variables/v/update/from/unit_conversion" in paths
            @test !any(p -> occursin("/update/0/", p), paths)

            # `when` / `expression`, via validate_model_references
            file2, model2 = _file(cond_rule(_bad_expr()))
            @test undef_paths(file2, model2) ==
                ["/models/M/variables/v/update/expression"]
        end

        @testset "array form: the index is real and kept" begin
            file, model = _file([data_rule(_bad_expr()), cond_rule(_bad_expr())])
            errs = EarthSciAST.validate_structural(file)
            paths = String[e.path for e in errs if e.error_type == "undefined_variable"]
            @test "/models/M/variables/v/update/0/from/unit_conversion" in paths

            # `validate_model_references` walks `when` / `expression`;
            # `unit_conversion` is the separate `_check_update_unit_conversions!`
            # pass asserted just above. Both index off the same helper.
            @test undef_paths(file, model) ==
                ["/models/M/variables/v/update/1/expression"]
        end

        @testset "unit findings use the same pointers" begin
            # A dimensional mismatch inside an update `expression`: `k` is "1"
            # and `y` is "s", so `k + y` is provably inconsistent.
            variables = Dict(
                "y" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; units = "s"),
                "k" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "1", default = 1.0
                ),
                "v" => EarthSciAST.ModelVariable(
                    EarthSciAST.ParameterVariable;
                    units = "1", default = 0.0
                )
            )
            bad = EarthSciAST.OpExpr(
                "+", EarthSciAST.ASTExpr[
                    EarthSciAST.VarExpr("k"), EarthSciAST.VarExpr("y"),
                ]
            )
            eq = EarthSciAST.Equation(
                EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("y")]; wrt = "t"),
                EarthSciAST.NumExpr(1.0)
            )

            scalar_vars = copy(variables)
            scalar_vars["v"] = EarthSciAST.reconstruct(
                variables["v"];
                update = cond_rule(bad)
            )
            scalar_model = EarthSciAST.Model(scalar_vars, EarthSciAST.Equation[eq])
            scalar_paths = String[f.subpath for f in EarthSciAST.model_unit_findings(scalar_model)]
            @test "variables/v/update/expression" in scalar_paths
            @test !any(p -> occursin("/update/0/", p), scalar_paths)
            # The message drops the meaningless "update rule 0" too.
            @test !any(
                f -> occursin("update rule", f.message),
                EarthSciAST.model_unit_findings(scalar_model)
            )

            array_vars = copy(variables)
            array_vars["v"] = EarthSciAST.reconstruct(
                variables["v"];
                update = [cond_rule(bad), cond_rule(bad)]
            )
            array_model = EarthSciAST.Model(array_vars, EarthSciAST.Equation[eq])
            array_paths = String[f.subpath for f in EarthSciAST.model_unit_findings(array_model)]
            @test "variables/v/update/0/expression" in array_paths
            @test "variables/v/update/1/expression" in array_paths
            @test any(
                f -> occursin("update rule 1", f.message),
                EarthSciAST.model_unit_findings(array_model)
            )
        end

        @testset "the pointer and the emitted document agree" begin
            # One predicate decides both, so a round trip cannot land the rule
            # somewhere the diagnostic did not point.
            for (update, key) in (
                    (data_rule(_bad_expr()), "object"),
                    ([data_rule(_bad_expr()), cond_rule(_bad_expr())], "array"),
                )
                file, _ = _file(update)
                emitted = EarthSciAST.serialize_esm_file(file)
                wire = emitted["models"]["M"]["variables"]["v"]["update"]
                @test (wire isa AbstractVector) == (key == "array")
            end
        end

        @testset "a one-element array is not a document Julia must represent" begin
            # The length rule is exact only because the schema forbids `[{...}]`.
            # If this ever relaxes, `_update_is_scalar_form` needs a real marker.
            schema = EarthSciAST.JSON3.read(
                read(
                    joinpath(TESTUTILS_REPO_ROOT, "esm-schema.json"), String
                )
            )
            spec = schema[Symbol("\$defs")][:ParameterUpdateSpec]
            array_branch = only(filter(b -> get(b, :type, nothing) == "array", spec[:oneOf]))
            @test array_branch[:minItems] == 2
            @test isfile(
                joinpath(
                    TESTUTILS_REPO_ROOT, "tests", "invalid",
                    "parameter_update_singleton_array.esm"
                )
            )
        end
    end

    # esm-spec §4.9.1.1 — a DECLARATION may not spell a globally-scoped name.
    #
    # esm-spec §6.3 — inline array data is only a SHAPED variable's value. On a
    # variable with no `shape` there is nothing for the array to fill.
    @testset "array_default_without_shape (§6.3)" begin
        fixture_path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "invalid",
            "array_default_without_shape.esm"
        )
        if _require_fixture(fixture_path)
            result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
            @test !result.is_valid
            found = sort(
                [
                    (e.path, e.details["variable_type"]) for e in result.structural_errors
                        if e.error_type == "array_default_without_shape"
                ]
            )
            # The shaped control `w` carries the same data legally and is not reported.
            @test found == [
                ("/models/Decay/subsystems/Inner/variables/x/default", "unknown"),
                ("/models/Decay/variables/k/default", "parameter"),
            ]
        end
    end

    # CONFORMANCE_SPEC §7.2: a message names a component's variable by its
    # qualified name.
    @testset "qualified names in messages (§7.2)" begin
        q = EarthSciAST._qualified_name
        @test q("/models/M/equations/0/rhs", "x") == "M.x"
        @test q("/models/A/subsystems/B/subsystems/C/variables/x", "x") == "A.B.C.x"
        @test q("/reaction_systems/R/reactions/0/rate", "k") == "R.k"
        # A key is unescaped; a variable called `subsystems` is not a component.
        @test q("/models/a~1b/variables/subsystems/default", "subsystems") == "a/b.subsystems"
        # A dotted name is below the component only through a local subsystem.
        @test q("/models/A/equations/0/lhs", "B.x", ("B",)) == "A.B.x"
        @test q("/models/A/equations/0/lhs", "A.B.x", ("B",)) == "A.B.x"
        @test q("/models/A/variables/v/ub", "Other.x", ("B",)) == "Other.x"
        # Outside every component a name stays as written.
        @test q("/coupling/0/transform", "x") == "x"

        # A finding in a subsystem names the subsystem, and flatten refuses with
        # the same name, not a doubly prefixed one.
        x = ModelVariable(UnknownVariable, default = 1.0)
        lhs = OpExpr("D", ASTExpr[VarExpr("x")]; wrt = "t")
        inner = Model(Dict("x" => x), [Equation(lhs, VarExpr("missing"))])
        root = Model(Dict{String, ModelVariable}(), Equation[]; subsystems = Dict("Inner" => inner))
        file = EsmFile("2.6.0", EarthSciAST.Metadata("qualified"); models = Dict("Top" => root))
        found = only(e for e in EarthSciAST.validate_structural(file) if e.error_type == "undefined_variable")
        @test occursin("'Top.Inner.missing'", found.message)
        @test found.details["variable"] == "missing"
        err = try
            flatten(file)
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal && occursin("'Top.Inner.missing'", err.message)

        # A dotted name is read by its first segment: below the component when
        # that is a local subsystem, else as written, whether or not it resolves.
        for (written, shown) in ("Inner.missing" => "M.Inner.missing", "Other.missing" => "Other.missing")
            bounded = ModelVariable(UnknownVariable; default = 1.0, ub = written)
            event = EarthSciAST.ContinuousEvent(
                ASTExpr[VarExpr("x")], [EarthSciAST.AffectEquation(written, NumExpr(0.0))]
            )
            m = Model(
                Dict("x" => bounded), [Equation(lhs, NumExpr(0.0))];
                continuous_events = [event],
                subsystems = Dict("Inner" => Model(Dict{String, ModelVariable}(), Equation[]))
            )
            file = EsmFile("2.6.0", EarthSciAST.Metadata("dotted"); models = Dict("M" => m))
            messages = Dict(e.error_type => e.message for e in EarthSciAST.validate_structural(file))
            @test occursin("\"$shown\" referenced as the ub of 'M.x'", messages["undefined_variable"])
            @test occursin("'$shown' in event affects", messages["event_var_undeclared"])
        end
    end

    # Ragged inline array data loads as authored, is reported by `validate()`
    # as `inline_array_shape_mismatch` at the `default`, and emits verbatim.
    @testset "ragged inline array data (§6.3)" begin
        doc = """{"esm": "1.0.0", "metadata": {"name": "ragged"},
        "index_sets": {"x": {"kind": "interval", "size": 2},
                       "y": {"kind": "interval", "size": 2}},
        "models": {"M": {"variables": {
            "k": {"type": "parameter", "shape": ["x", "y"],
                  "default": [[1.0, 2.0], [3.0]]}},
            "equations": []}}}"""
        file = EarthSciAST.load_string(doc)
        errs = filter(
            e -> e.error_type == "inline_array_shape_mismatch",
            EarthSciAST.validate(file).structural_errors
        )
        @test [e.path for e in errs] == ["/models/M/variables/k/default"]
        @test occursin("ragged", errs[1].message)
        @test errs[1].details["extents"] == [2, 2]
        @test EarthSciAST.serialize_esm_file(file)["models"]["M"]["variables"]["k"]["default"] ==
            Any[Any[1.0, 2.0], Any[3.0]]
        # A shape with an axis sized only at build is left to the build.
        derived = replace(doc, "\"y\": {\"kind\": \"interval\", \"size\": 2}" => "\"y\": {\"kind\": \"derived\", \"from_faq\": \"n\"}")
        @test derived != doc
        @test !any(
            e -> e.error_type == "inline_array_shape_mismatch",
            EarthSciAST.validate(EarthSciAST.load_string(derived)).structural_errors
        )
    end

    # esm-spec §6.3: an interval a data source's `extent` sizes (§8.9.4) has
    # its extent only at build, though its metaparameter has a default, so
    # `validate()` leaves inline array data on it to the build.
    @testset "extent-sized interval is not a load-time extent (§6.3)" begin
        doc = Dict{String, Any}(
            "esm" => "2.4.0", "metadata" => Dict("name" => "extent_sized"),
            "metaparameters" => Dict("N_REC" => Dict("type" => "integer", "default" => 3)),
            "index_sets" => Dict("rec" => Dict("kind" => "interval", "size" => "N_REC")),
            "data_sources" => Dict(
                "Records" => Dict(
                    "kind" => "points",
                    "source" => Dict("url_template" => "file://./records.csv"),
                    "extent" => Dict("metaparameter" => "N_REC"),
                ),
            ),
            "models" => Dict(
                "M" => Dict(
                    "variables" => Dict(
                        "k" => Dict(
                            "type" => "parameter", "units" => "1", "shape" => ["rec"],
                            "default" => [1.0, 2.0],
                        ),
                    ),
                    "equations" => Any[],
                ),
            ),
        )
        mismatches(d) = [
            e.path for e in EarthSciAST.validate(EarthSciAST.load_string(JSON3.write(d))).structural_errors
                if e.error_type == "inline_array_shape_mismatch"
        ]
        file = EarthSciAST.load_string(JSON3.write(doc))
        @test file.extent_sized_index_sets == Set(["rec"])
        @test isempty(mismatches(doc))
        delete!(doc, "data_sources")
        @test mismatches(doc) == ["/models/M/variables/k/default"]
    end

    # The independent variable and the §6.4 `_var` placeholder are implicitly
    # declared in every component's expression scope (§4.9.1) and are resolved BY
    # NAME ahead of the declaration maps, so a declaration spelled with one of
    # them is unreachable: the implicit symbol shadows it, not the other way
    # round.
    @testset "reserved_variable_name (§4.9.1.1)" begin
        _reserved(result) = filter(
            e -> e.error_type == "reserved_variable_name",
            result.structural_errors
        )

        @testset "an observed named after the independent variable is rejected" begin
            fixture_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "invalid",
                "reserved_variable_name_observed.esm"
            )
            if _require_fixture(fixture_path)
                result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                @test !result.is_valid
                errs = _reserved(result)
                @test length(errs) == 1
                @test errs[1].path == "/models/FuelMoisture/variables/t"
                @test errs[1].details["reserved_as"] == "independent_variable"
            end
        end

        @testset "both globally-scoped names, and both reaction maps" begin
            for (fixture, want) in (
                    (
                        "reserved_variable_name_parameter.esm",
                        ["/models/Ingest/variables/_var", "/models/Ingest/variables/t"],
                    ),
                    (
                        "reserved_variable_name_species.esm",
                        [
                            "/reaction_systems/RateConstants/parameters/t",
                            "/reaction_systems/TracerDecay/species/t",
                        ],
                    ),
                )
                fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", fixture)
                if _require_fixture(fixture_path)
                    result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                    @test !result.is_valid
                    @test sort(map(e -> e.path, _reserved(result))) == want
                end
            end
        end

        # The reserved set FOLLOWS `domain.independent_variable`, exactly as
        # the sibling `reserved_index_symbol` rule does. A binding that hard-codes the
        # literal "t" fails one of these two halves.
        @testset "the rule follows domain.independent_variable" begin
            invalid_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "invalid",
                "reserved_variable_name_renamed_independent.esm"
            )
            valid_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "valid",
                "independent_variable_renamed.esm"
            )
            if _require_fixture(invalid_path)
                result = EarthSciAST.validate(EarthSciAST.load_path(invalid_path))
                @test map(e -> e.path, _reserved(result)) == ["/models/Renamed/variables/s"]
            end
            if _require_fixture(valid_path)
                # The same rename FREES `t`, which is then an ordinary name.
                result = EarthSciAST.validate(EarthSciAST.load_path(valid_path))
                @test result.is_valid
            end
        end

        # A subsystem is a model, so §4.9.1.1 applies to its `variables` map
        # unchanged — and a MOUNTED subsystem is the exact shape issue #200 was
        # reported in. A binding that walks only top-level `models` accepts it.
        @testset "an inline subsystem's declarations are covered" begin
            fixture_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "invalid",
                "reserved_variable_name_subsystem.esm"
            )
            if _require_fixture(fixture_path)
                result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                @test !result.is_valid
                @test map(e -> e.path, _reserved(result)) ==
                    ["/models/Column/subsystems/Fuel/variables/t"]
            end
        end

        # `x`/`y`/`lon` are coordinates only in a coordinate POSITION (§11.4), so
        # a variable may be named after one — tests/valid/units_dimensional_analysis.esm
        # declares `x` as a position.
        @testset "spatial coordinate names are not reserved" begin
            fixture_path = joinpath(
                TESTUTILS_REPO_ROOT, "tests", "valid",
                "units_dimensional_analysis.esm"
            )
            if _require_fixture(fixture_path)
                result = EarthSciAST.validate(EarthSciAST.load_path(fixture_path))
                @test isempty(_reserved(result))
                @test result.is_valid
            end
        end
    end

    # A scoped reference is split on `.` and walked one segment at a time, so a
    # component or declaration key containing `.` is unreachable (esm-spec
    # §4.9.1.3). The schema refuses the key too; the load refuses it with this
    # rule's code first, and `validate` reports every such key.
    @testset "dotted_declaration_key (§4.9.1.3)" begin
        _dotted(errors) = [
            (e.path, e.details["name"]) for e in errors
                if e.error_type == "dotted_declaration_key"
        ]

        @testset "the load refuses a dotted model or variable key with the code" begin
            for (fixture, at, name) in (
                    ("dotted_declaration_key_model.esm", "/models/A.B", "A.B"),
                    ("dotted_declaration_key_variable.esm", "/models/M/variables/x.y", "x.y"),
                )
                fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", fixture)
                _require_fixture(fixture_path) || continue
                err = try
                    EarthSciAST.load_path(fixture_path); nothing
                catch e
                    e
                end
                serr = EarthSciAST.load_failure_structural_error(err)
                @test serr !== nothing
                @test (serr.error_type, serr.path, serr.details["name"]) ==
                    ("dotted_declaration_key", at, name)
            end
        end

        # Every container the rule names, at any subsystem depth; index sets and
        # data sources keep their dotted (import-prefixed) names.
        @testset "every component and declaration map, nested subsystems included" begin
            doc = Dict{String, Any}(
                "models" => Dict{String, Any}(
                    "M" => Dict{String, Any}(
                        "variables" => Dict{String, Any}("u" => Dict{String, Any}()),
                        "subsystems" => Dict{String, Any}(
                            "S" => Dict{String, Any}(
                                "variables" => Dict{String, Any}("a.b" => Dict{String, Any}()),
                                "subsystems" => Dict{String, Any}(
                                    "Deep" => Dict{String, Any}(
                                        "variables" => Dict{String, Any}("c.d" => Dict{String, Any}())
                                    ),
                                ),
                            ),
                            "T.U" => Dict{String, Any}("variables" => Dict{String, Any}()),
                        ),
                    ),
                    "A.B" => Dict{String, Any}("variables" => Dict{String, Any}()),
                ),
                "reaction_systems" => Dict{String, Any}(
                    "R" => Dict{String, Any}(
                        "species" => Dict{String, Any}("x.y" => Dict{String, Any}()),
                        "parameters" => Dict{String, Any}("k.1" => Dict{String, Any}()),
                    ),
                ),
                "coupling_roles" => Dict{String, Any}("role.a" => Dict{String, Any}()),
                "index_sets" => Dict{String, Any}("coarse.x" => Dict{String, Any}()),
                "data_sources" => Dict{String, Any}("src.a" => Dict{String, Any}()),
            )
            @test _dotted(EarthSciAST._declaration_key_errors(doc)) == [
                ("/models/A.B", "A.B"),
                ("/models/M/subsystems/T.U", "T.U"),
                ("/models/M/subsystems/S/variables/a.b", "a.b"),
                ("/models/M/subsystems/S/subsystems/Deep/variables/c.d", "c.d"),
                ("/reaction_systems/R/species/x.y", "x.y"),
                ("/reaction_systems/R/parameters/k.1", "k.1"),
                ("/coupling_roles/role.a", "role.a"),
            ]
        end

        # A document built in memory never passes the loader; `validate` reports
        # its dotted keys from the serialized form.
        @testset "validate reports a dotted key of a document built in memory" begin
            model = EarthSciAST.Model(
                Dict{String, EarthSciAST.ModelVariable}(
                    "x.y" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = 1.0)
                ),
                EarthSciAST.Equation[]
            )
            file = EarthSciAST.EsmFile(
                "2.6.0", EarthSciAST.Metadata("dotted"); models = Dict("M" => model)
            )
            result = EarthSciAST.validate(file)
            @test !result.is_valid
            @test _dotted(result.structural_errors) == [("/models/M/variables/x.y", "x.y")]
        end
    end

    # The first segment of a scoped reference is looked up in `models` or
    # `reaction_systems`, so the two maps share one namespace: a key in both
    # is refused at load, reported by `validate`, and refused by `flatten`.
    @testset "duplicate_component_key (§4.9.1.4)" begin
        _dup(errors) = [
            (e.path, e.details["name"]) for e in errors
                if e.error_type == "duplicate_component_key"
        ]

        fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "duplicate_component_key.esm")
        if _require_fixture(fixture_path)
            err = try
                EarthSciAST.load_path(fixture_path); nothing
            catch e
                e
            end
            serr = EarthSciAST.load_failure_structural_error(err)
            @test serr !== nothing
            @test (serr.error_type, serr.path, serr.details["name"]) ==
                ("duplicate_component_key", "/reaction_systems/X", "X")
        end

        # Every shared key, in sorted order, at the reaction system's pointer;
        # a key in only one map is not a finding.
        doc = Dict{String, Any}(
            "models" => Dict{String, Any}("B" => Dict{String, Any}(), "A" => Dict{String, Any}(), "M" => Dict{String, Any}()),
            "reaction_systems" => Dict{String, Any}("B" => Dict{String, Any}(), "A" => Dict{String, Any}(), "R" => Dict{String, Any}()),
        )
        @test _dup(EarthSciAST._component_key_errors(doc)) ==
            [("/reaction_systems/A", "A"), ("/reaction_systems/B", "B")]
        @test isempty(EarthSciAST._component_key_errors(Dict{String, Any}("models" => doc["models"])))

        # A document built in memory never passes the loader.
        model = EarthSciAST.Model(
            Dict{String, EarthSciAST.ModelVariable}(
                "u" => EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = 1.0)
            ),
            EarthSciAST.Equation[]
        )
        rs = EarthSciAST.ReactionSystem(
            [EarthSciAST.Species("c")], EarthSciAST.Reaction[];
            parameters = EarthSciAST.Parameter[]
        )
        file = EarthSciAST.EsmFile(
            "2.6.0", EarthSciAST.Metadata("duplicate");
            models = Dict("X" => model), reaction_systems = Dict("X" => rs)
        )
        result = EarthSciAST.validate(file)
        @test !result.is_valid
        @test _dup(result.structural_errors) == [("/reaction_systems/X", "X")]
        err = try
            EarthSciAST.flatten(file); nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal && err.code == "duplicate_component_key"
    end

    # The empty string is not a usable scoped path segment (esm-spec §4.9.1.6):
    # the same maps as `dotted_declaration_key`, walked by the same walk.
    @testset "empty_declaration_key (§4.9.1.6)" begin
        _empty(errors) = [
            (e.path, e.details["name"]) for e in errors
                if e.error_type == "empty_declaration_key"
        ]
        fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "empty_declaration_key.esm")
        if _require_fixture(fixture_path)
            err = try
                EarthSciAST.load_path(fixture_path); nothing
            catch e
                e
            end
            serr = EarthSciAST.load_failure_structural_error(err)
            @test serr !== nothing
            @test (serr.error_type, serr.path, serr.details["name"]) ==
                ("empty_declaration_key", "/models/", "")
        end

        doc = Dict{String, Any}(
            "models" => Dict{String, Any}(
                "" => Dict{String, Any}(),
                "M" => Dict{String, Any}(
                    "variables" => Dict{String, Any}("" => Dict{String, Any}(), "a.b" => Dict{String, Any}()),
                    "subsystems" => Dict{String, Any}(
                        "S" => Dict{String, Any}("subsystems" => Dict{String, Any}("" => Dict{String, Any}())),
                    ),
                ),
            ),
            "reaction_systems" => Dict{String, Any}(
                "R" => Dict{String, Any}("species" => Dict{String, Any}("" => Dict{String, Any}())),
            ),
            "coupling_roles" => Dict{String, Any}("" => Dict{String, Any}()),
        )
        errors = EarthSciAST._component_key_errors(doc)
        @test _empty(errors) == [
            ("/models/", ""),
            ("/models/M/variables/", ""),
            ("/models/M/subsystems/S/subsystems/", ""),
            ("/reaction_systems/R/species/", ""),
            ("/coupling_roles/", ""),
        ]
        # One walk, two predicates: the dotted key is still reported.
        @test any(e -> e.error_type == "dotted_declaration_key" && e.path == "/models/M/variables/a.b", errors)

        # A document built in memory: `validate` reports it, the build refuses.
        decay = EarthSciAST.Model(
            Dict{String, EarthSciAST.ModelVariable}(
                "c" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; default = 1.0)
            ),
            [
                EarthSciAST.Equation(
                    EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("c")]; wrt = "t"),
                    EarthSciAST.NumExpr(0.0)
                ),
            ]
        )
        file = EarthSciAST.EsmFile(
            "2.6.0", EarthSciAST.Metadata("empty"); models = Dict("" => decay)
        )
        result = EarthSciAST.validate(file)
        @test !result.is_valid
        @test _empty(result.structural_errors) == [("/models/", "")]
        msg = try
            EarthSciAST.esm_problem(file, (0.0, 1.0); compiler = :interpreter); "BUILT"
        catch e
            sprint(showerror, e)
        end
        @test occursin("empty_declaration_key", msg)
    end

    # Every flat name of a declared variable contains a `.`, so a dotted
    # independent variable could spell one (esm-spec §4.9.1.5).
    @testset "dotted_independent_variable (§4.9.1.5)" begin
        fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "dotted_independent_variable.esm")
        if _require_fixture(fixture_path)
            err = try
                EarthSciAST.load_path(fixture_path); nothing
            catch e
                e
            end
            serr = EarthSciAST.load_failure_structural_error(err)
            @test serr !== nothing
            @test (serr.error_type, serr.path, serr.details["name"]) ==
                ("dotted_independent_variable", "/domain/independent_variable", "A.x")
        end

        model = EarthSciAST.Model(
            Dict{String, EarthSciAST.ModelVariable}(
                "x" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; default = 1.0)
            ),
            [
                EarthSciAST.Equation(
                    EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x")]; wrt = "A.x"),
                    EarthSciAST.NumExpr(0.0)
                ),
            ]
        )
        file = EarthSciAST.EsmFile(
            "2.6.0", EarthSciAST.Metadata("dotted_time"); models = Dict("A" => model),
            domain = EarthSciAST.Domain(; independent_variable = "A.x")
        )
        result = EarthSciAST.validate(file)
        @test !result.is_valid
        @test [
            (e.path, e.details["name"]) for e in result.structural_errors
                if e.error_type == "dotted_independent_variable"
        ] == [("/domain/independent_variable", "A.x")]
        err = try
            EarthSciAST.flatten(file); nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal && err.code == "dotted_independent_variable"
    end

    # A dotted reference whose first segment is a key of the component's own
    # `subsystems` map is relative to the component and never falls back to
    # the top level (esm-spec §4.6, "References inside a component").
    @testset "owner-relative references (§4.6)" begin
        _unresolved(errors) = [
            (e.path, e.details["variable"]) for e in errors
                if e.error_type == "unresolved_scoped_ref"
        ]
        fixture_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", "scoped_ref_local_head_no_fallback.esm")
        if _require_fixture(fixture_path)
            doc = EarthSciAST.load_path(fixture_path)
            result = EarthSciAST.validate(doc)
            @test _unresolved(result.structural_errors) == [("/models/A/equations/0/rhs", "B.k")]
            err = try
                EarthSciAST.flatten(doc); nothing
            catch e
                e
            end
            @test err isa EarthSciAST.FlattenRefusal && err.code == "unresolved_scoped_ref"
        end

        param(v) = EarthSciAST.ModelVariable(EarthSciAST.ParameterVariable; default = v)
        unknown() = EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; default = 0.0)
        dy(rhs) = EarthSciAST.Equation(
            EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("y")]; wrt = "t"),
            EarthSciAST.VarExpr(rhs)
        )
        deep = EarthSciAST.Model(Dict("q" => param(1.0)), EarthSciAST.Equation[])
        sub = EarthSciAST.Model(
            Dict("m" => param(2.0)), EarthSciAST.Equation[]; subsystems = Dict("C" => deep)
        )
        top_b = EarthSciAST.Model(Dict("k" => param(3.0)), EarthSciAST.Equation[])
        mk(ref) = EarthSciAST.EsmFile(
            "2.6.0", EarthSciAST.Metadata("relative");
            models = Dict(
                "A" => EarthSciAST.Model(
                    Dict("y" => unknown()), [dy(ref)]; subsystems = Dict("B" => sub)
                ),
                "B" => top_b,
            )
        )
        # Below the component, at any depth: resolved.
        for ok in ("B.m", "B.C.q")
            @test isempty(_unresolved(EarthSciAST.validate(mk(ok)).structural_errors))
        end
        # Not declared below: unresolved, whatever the top level declares.
        for bad in ("B.k", "B.C.k", "B.D.q")
            @test _unresolved(EarthSciAST.validate(mk(bad)).structural_errors) ==
                [("/models/A/equations/0/rhs", bad)]
        end

        # The one resolver the scoped checks share: the first segment decides.
        ix = EarthSciAST._scoped_index(mk("B.m"))
        resolve(from, ref) = EarthSciAST._resolve_scoped(ix.members, ix.components, from, ref)
        @test resolve("A", "B.m") == "A.B.m"
        @test resolve("A", "B.k") === nothing   # no fallback to the top-level `B.k`
        @test resolve("A.B", "C.q") == "A.B.C.q"
        @test resolve("A.B", "B.k") == "B.k"    # `B` is not a subsystem of `A.B`
        @test resolve("A", "y") == "A.y"
        @test resolve("A", "k") === nothing     # a bare name is local only
    end

    # esm-spec §10.3: a `couple` connector expression follows the §10.4
    # variable_map-transform rule. Only the loop symbols it binds and the
    # independent variable may be bare; any other bare name is
    # `undefined_variable` at the expression.
    @testset "connector expression names (§10.3)" begin
        invalid = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "invalid", "undefined_variable_in_connector_expression.esm"
        )
        if _require_fixture(invalid)
            result = EarthSciAST.validate(EarthSciAST.load_path(invalid))
            @test [(e.error_type, e.path, e.details["variable"]) for e in result.structural_errors] ==
                [("undefined_variable", "/coupling/0/connector/equations/0/expression", "k")]
        end
        valid = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "valid", "coupling_connector_independent_variable.esm"
        )
        _require_fixture(valid) && @test EarthSciAST.validate(EarthSciAST.load_path(valid)).is_valid

        # A loop symbol the expression binds is not a bare read.
        if _require_fixture(valid)
            raw = JSON3.read(read(valid, String), Dict{String, Any})
            raw["coupling"][1]["connector"]["equations"][1]["expression"] = Dict{String, Any}(
                "op" => "integral",
                "args" => Any[Dict{String, Any}("op" => "*", "args" => Any["A.u", "s"])],
                "var" => "s",
                "lower" => 0, "upper" => 1,
            )
            ok = EarthSciAST.validate(EarthSciAST.load_string(JSON3.write(raw)))
            @test !any(e -> e.error_type == "undefined_variable", ok.structural_errors)
        end
    end

    # esm-spec §4.9.1 clause (iii): a coordinate symbol is in scope in ANY
    # equation that mentions `ic`, on either side, not only in an explicit
    # `ic(u) ~ …`; the deprecated `initialization_equations` field is read as
    # `ic(u) ~ …`. An undeclared name that is no coordinate stays
    # `undefined_variable` there (tests/invalid/undefined_variable_in_initialization_equation.esm).
    @testset "coordinate symbols in initialization equations (§4.9.1 (iii))" begin
        fixture = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "valid", "initial_conditions",
            "coordinate_in_initialization_equation.esm"
        )
        _require_fixture(fixture) && @test EarthSciAST.validate(EarthSciAST.load_path(fixture)).is_valid
        deprecated = Dict{String, Any}(
            "esm" => "2.6.0", "metadata" => Dict{String, Any}("name" => "DeprecatedIc"),
            "models" => Dict{String, Any}(
                "M" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "u" => Dict{String, Any}("type" => "unknown", "units" => "1")
                    ),
                    "equations" => Any[
                        Dict{String, Any}(
                            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["u"], "wrt" => "t"),
                            "rhs" => 0.0
                        ),
                    ],
                    "initialization_equations" => Any[
                        Dict{String, Any}(
                            "lhs" => "u",
                            "rhs" => Dict{String, Any}("op" => "*", "args" => Any[2, "lon"])
                        ),
                    ],
                )
            ),
        )
        @test EarthSciAST.validate(EarthSciAST.load_string(JSON3.write(deprecated))).is_valid
    end

    # esm-spec §4.9.7: the graph is over OBSERVED unknowns by full scoped name,
    # not over models. A cycle crossing a model or subsystem boundary is
    # `circular_dependency`; reads of states, parameters and undefined unknowns
    # are never edges, so models that read each other need not cycle.
    @testset "circular_dependency is a cycle among observeds" begin
        _cycle(r) = [e for e in r.structural_errors if e.error_type == "circular_dependency"]
        for (name, want) in (
                "circular_coupling.esm" => ["ModelA.a", "ModelB.b", "ModelA.a"],
                "circular_coupling_subsystem.esm" => ["ModelN.Sub.c", "ModelN.a", "ModelN.Sub.c"],
            )
            p = joinpath(TESTUTILS_REPO_ROOT, "tests", "invalid", name)
            _require_fixture(p) || continue
            errs = _cycle(EarthSciAST.validate(EarthSciAST.load_path(p)))
            @test length(errs) == 1
            @test errs[1].path == "/models"
            @test errs[1].details["cycle"] == want
        end
        for name in (
                "cross_model_state_reads.esm",
                "cross_model_mixing_observed_state_cycle.esm",
                "cross_model_observed_reads_no_loop.esm",
            )
            p = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", name)
            _require_fixture(p) || continue
            @test isempty(_cycle(EarthSciAST.validate(EarthSciAST.load_path(p))))
        end

        # A derivative of an EXPRESSION credits no variable as a state
        # (esm-spec §6.3.1), so `D(a + b) ~ 3` leaves `a` the observed its
        # `a ~ 0.1 * N.c` makes it, and the cross-model loop through it is found.
        doc = """
        {"esm": "2.0.0", "metadata": {"name": "DOfSum", "authors": ["Test"]},
         "models": {
          "M": {"variables": {"a": {"type": "unknown"}, "b": {"type": "unknown"}},
                "equations": [
                  {"lhs": {"op": "D", "args": [{"op": "+", "args": ["a", "b"]}], "wrt": "t"}, "rhs": 3.0},
                  {"lhs": "a", "rhs": {"op": "*", "args": [0.1, "N.c"]}}]},
          "N": {"variables": {"c": {"type": "unknown"}},
                "equations": [{"lhs": "c", "rhs": {"op": "*", "args": [0.1, "M.a"]}}]}}}
        """
        errs = _cycle(EarthSciAST.validate(EarthSciAST.load_string(doc)))
        @test length(errs) == 1
        @test errs[1].details["cycle"] == ["M.a", "N.c", "M.a"]

        # An unknown no equation defines (here supplied by nothing at all, as a
        # `variable_map` alias would supply it) is not a node: no cycle.
        doc2 = """
        {"esm": "2.0.0", "metadata": {"name": "NoDef", "authors": ["Test"]},
         "models": {
          "M": {"variables": {"a": {"type": "unknown"}, "u": {"type": "unknown"}},
                "equations": [{"lhs": "a", "rhs": {"op": "*", "args": [0.1, "N.c"]}}]},
          "N": {"variables": {"c": {"type": "unknown"}},
                "equations": [{"lhs": "c", "rhs": {"op": "*", "args": [0.1, "M.u"]}}]}}}
        """
        @test isempty(_cycle(EarthSciAST.validate(EarthSciAST.load_string(doc2))))

        # A dotted reference resolves relative to the reading scope's own
        # subsystems before the top level (esm-spec §4.8.4 precedence): `N.a`
        # reads `Sub.Inner.v`, which is `N.Sub.Inner.v`. Inside `N.Sub`,
        # `D(Inner.v)` makes that variable a state, so the loop is gone.
        nested(sub_eqs) = """
        {"esm": "2.0.0", "metadata": {"name": "Nested", "authors": ["Test"]},
         "models": {
          "N": {"variables": {"a": {"type": "unknown"}},
                "equations": [{"lhs": "a", "rhs": {"op": "*", "args": [0.1, "Sub.Inner.v"]}}],
                "subsystems": {"Sub": {"variables": {}, "equations": [$sub_eqs],
                  "subsystems": {"Inner": {"variables": {"v": {"type": "unknown"}},
                    "equations": [{"lhs": "v", "rhs": {"op": "*", "args": [0.1, "N.a"]}}]}}}}}}}
        """
        errs = _cycle(EarthSciAST.validate(EarthSciAST.load_string(nested(""))))
        @test length(errs) == 1
        @test errs[1].details["cycle"] == ["N.Sub.Inner.v", "N.a", "N.Sub.Inner.v"]
        d_inner = """{"lhs": {"op": "D", "args": ["Inner.v"], "wrt": "t"}, "rhs": 1.0}"""
        @test isempty(_cycle(EarthSciAST.validate(EarthSciAST.load_string(nested(d_inner)))))
    end

    @testset "expression-field walker reports pointers as written" begin
        # A single update rule is written in object form (`/update/...`); a
        # condition trigger's expression sits under `/trigger/expression`.
        x = VarExpr("x")
        single = ModelVariable(
            ParameterVariable; default = 0.0,
            update = ParameterUpdate("condition"; when = x, expression = NumExpr(1.0))
        )
        double = ModelVariable(
            ParameterVariable; default = 0.0,
            update = ParameterUpdate[
                ParameterUpdate("condition"; when = x, expression = NumExpr(1.0)),
                ParameterUpdate("condition"; when = x, expression = NumExpr(2.0)),
            ]
        )
        model = Model(
            Dict{String, ModelVariable}(
                "x" => ModelVariable(UnknownVariable; default = 0.0),
                "p" => single, "q" => double
            ),
            Equation[Equation(OpExpr("D", ASTExpr[x]; wrt = "t"), NumExpr(1.0))];
            discrete_events = DiscreteEvent[
                DiscreteEvent(ConditionTrigger(x), AffectEquation[]),
            ]
        )
        paths = String[]
        EarthSciAST.foreach_expression(model, "/models/M") do _, p, _
            push!(paths, p)
            nothing
        end
        @test "/models/M/variables/p/update/when" in paths
        @test "/models/M/variables/p/update/expression" in paths
        @test "/models/M/variables/q/update/1/when" in paths
        @test "/models/M/discrete_events/0/trigger/expression" in paths
        @test !any(p -> occursin("/p/update/0", p), paths)
    end

    @testset "a reaction system's parameter update rules are reference-checked" begin
        gt(e) = OpExpr(">", ASTExpr[e, NumExpr(0.0)])
        rs = ReactionSystem(
            [Species("A")], [Reaction("r", [EarthSciAST.StoichiometryEntry("A", 1)], nothing, VarExpr("k"))];
            parameters = [
                Parameter(
                    "k", 1.0;
                    update = ParameterUpdate("condition"; when = gt(VarExpr("ghost")), expression = VarExpr("A"))
                ),
            ]
        )
        file = EsmFile("2.0.0", Metadata("R"); reaction_systems = Dict("R" => rs))
        errs = EarthSciAST.validate_reference_integrity(file)
        @test [(e.error_type, e.path) for e in errs] ==
            [("undefined_variable", "/reaction_systems/R/parameters/k/update/when")]
    end

    @testset "a spatial derivative in a subsystem or reaction system names a coordinate" begin
        D(v, w) = OpExpr("D", ASTExpr[VarExpr(v)]; wrt = w)
        sub = Model(
            Dict("y" => ModelVariable(UnknownVariable; default = 0.0)),
            Equation[Equation(D("y", "t"), D("y", "xi"))]
        )
        m = Model(Dict("x" => ModelVariable(UnknownVariable; default = 0.0)), Equation[]; subsystems = Dict("S" => sub))
        rs = ReactionSystem(
            [Species("A")], [Reaction("r", [EarthSciAST.StoichiometryEntry("A", 1)], nothing, D("A", "eta"))]
        )
        file = EsmFile("2.0.0", Metadata("C"); models = Dict("M" => m), reaction_systems = Dict("R" => rs))
        coords = EarthSciAST._coordinate_names(file)
        @test "xi" in coords && "eta" in coords && !("t" in coords)
    end

    @testset "a subsystem of a coupled model resolves with the coupled scope" begin
        D(v) = OpExpr("D", ASTExpr[VarExpr(v)]; wrt = "t")
        sub = Model(
            Dict{String, ModelVariable}("y" => ModelVariable(UnknownVariable; default = 0.0)),
            Equation[Equation(D("y"), VarExpr("z"))]
        )
        a = Model(
            Dict{String, ModelVariable}("x" => ModelVariable(UnknownVariable; default = 0.0)),
            Equation[Equation(D("x"), NumExpr(0.0))];
            subsystems = Dict("S" => sub)
        )
        b = Model(
            Dict{String, ModelVariable}("z" => ModelVariable(UnknownVariable; default = 0.0)),
            Equation[Equation(D("z"), NumExpr(0.0))]
        )
        file = EsmFile(
            "1.0.0", Metadata("coupled_sub");
            models = Dict("A" => a, "B" => b),
            coupling = CouplingEntry[CouplingOperatorCompose(["A", "B"])]
        )
        undefined = filter(
            e -> e.error_type == "undefined_variable" && startswith(e.path, "/models/A/subsystems/S"),
            EarthSciAST.validate_structural(file)
        )
        @test isempty(undefined)
    end

    @testset "an unresolvable unit on a reaction-system species or parameter" begin
        rs = ReactionSystem(
            Species[Species("A"; units = "not_a_unit")], Reaction[];
            parameters = Parameter[Parameter("k", 1.0; units = "1/s"), Parameter("q", 1.0; units = "m/s2x")]
        )
        file = EsmFile("1.0.0", Metadata("rs_units"); reaction_systems = Dict("R" => rs))
        found = sort!(
            [
                e.path for e in EarthSciAST.validate_structural(file)
                    if e.error_type == "unit_parse_error"
            ]
        )
        @test found == ["/reaction_systems/R/parameters/q", "/reaction_systems/R/species/A"]
    end

end

@testset "Solved initialization shape" begin
    file = EarthSciAST.load_path(
        joinpath(
            TESTUTILS_REPO_ROOT, "tests", "conformance", "declared_shape_cover",
            "fixtures", "initial_condition_solved_long.esm"
        )
    )
    errors = EarthSciAST.validate(file).structural_errors
    @test any(
        e -> e.error_type == "array_shape_mismatch" &&
            e.path == "/models/InitialConditionSolvedLong/equations/3/rhs", errors
    )
end
