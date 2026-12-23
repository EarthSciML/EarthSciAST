# Per-term provenance through flatten (esm-libraries-spec §4.7.5, CONFORMANCE_SPEC
# §5.48, issue #539).
#
# The flatten corpus (`flatten_conformance_test.jl`) pins the rendered
# contribution lists of every case. This file checks what a rendering cannot:
#
#   * the INVARIANT, by evaluation: `body(eq)` evaluates BIT FOR BIT to the
#     left-fold sum of its contributions' values, at sampled non-default states,
#     for every equation of the term_provenance fixtures and of the rest of the
#     corpus where the evaluator can;
#   * the systems-order pair, non-vacuity, and every contribution flatten makes
#     having an author;
#   * the passes over a flattened system (template expansion, table-lookup
#     lowering) keeping the list, and the keyword copy constructor resetting it.

using Test
using JSON3
using EarthSciAST

if !isdefined(Main, :ESM_TESTUTILS_LOADED)
    include("testutils.jl")
end

const _TP_TESTS = joinpath(TESTUTILS_REPO_ROOT, "tests")
const _TP_DIR = joinpath(_TP_TESTS, "conformance", "term_provenance", "fixtures")
const _TP_FIXTURES = sort(filter(f -> endswith(f, ".esm"), readdir(_TP_DIR)))
const _TP_CORPUS = JSON3.read(
    read(
        joinpath(_TP_TESTS, "conformance", "flatten", "cases.json"),
        String
    )
).cases

_tp_flatten(path) = flatten(load_path(path))
_tp_origins(c::Contribution) = [
    o.component === nothing ? (:coupling, o.coupling) :
        (:component, o.component) for o in c.origins
]

# The one equation whose left-hand side is `lhs`, a typed expression (`_D(name)`
# for a tendency, `_v(name)` for a bare definition), compared as canonical JSON.
function _tp_equation(flat, lhs::ASTExpr)
    want = canonical_expr_json(lhs)
    hits = [i for (i, eq) in enumerate(flat.equations) if canonical_expr_json(eq.lhs) == want]
    @assert length(hits) == 1 "expected one equation $(lhs), got $(length(hits))"
    return flat.equations[hits[1]], equation_contributions(flat)[hits[1]]
end

# ── the invariant, by evaluation ─────────────────────────────────────────────

# Independent sampled states per equation: one state can sum to the same bits in
# every association by chance; several make that vanishingly unlikely.
const _TP_SAMPLES = 8

# A deterministic, non-default value for `name` in sample `salt`. The magnitudes
# spread over many decades, so that summing in another association rounds
# differently — which is what lets a bit comparison see the order.
function _tp_sample(name::AbstractString, salt::Integer)
    h = hash(string(salt, ":", name)) % UInt64(2)^40
    return (1.0 + (h % 100003) / 100003.0) * 10.0^(Int((h >> 17) % 13) - 6)
end

struct _TPUnevaluable <: Exception end

_tp_left_fold(parts) = foldl(+, parts)
_tp_right_fold(parts) = foldr(+, parts)

# Scalar equations: `evaluate_expr` over sampled bindings of every free name.
function _tp_scalar_values(flat, eq, cs, salt)
    names = Set{String}()
    for c in cs
        union!(names, free_variables(c.expr))
    end
    bindings = Dict{String, Float64}()
    for n in names
        n == "t" && continue
        v = get(flat.state_variables, n, get(flat.parameters, n, nothing))
        (v !== nothing && v.shape !== nothing && !isempty(v.shape)) && throw(_TPUnevaluable())
        bindings[n] = _tp_sample(n, salt)
    end
    bindings["t"] = 0.75
    body = evaluate_expr(eq.rhs, bindings)
    parts = Float64[evaluate_expr(c.expr, bindings) for c in cs]
    return [body], [parts]
end

# Lifted equations: each contribution is evaluated per cell inside the lift's
# own `faq` shell, the body as the right-hand side itself.
function _tp_lifted_values(flat, eq, cs, salt)
    rhs = eq.rhs::OpExpr
    arrays = Dict{String, Any}()
    params = Dict{String, Float64}()
    for c in cs, n in free_variables(c.expr)
        n in rhs.output_idx && continue
        n == "t" && continue
        shape = get(flat.lifted_shapes, n, nothing)
        if shape === nothing
            params[n] = _tp_sample(n, salt)
        else
            arrays[n] = reshape(
                [_tp_sample("$(n)[$k]", salt) for k in 1:prod(shape)],
                Tuple(shape)
            )
        end
    end
    species = only(keys(flat.lifted_shapes))
    cells = [collect(Tuple(ci)) for ci in CartesianIndices(Tuple(flat.lifted_shapes[species]))]
    ev(e) = evaluate_cellwise(e, cells; const_arrays = arrays, params = params, t = 0.75)
    body = ev(rhs)
    per_c = [ev(EarthSciAST.reconstruct(rhs; expr_body = c.expr)) for c in cs]
    return body, [Float64[p[k] for p in per_c] for k in eachindex(cells)]
end

"""
Check the invariant for one equation at `_TP_SAMPLES` states. Returns
`(evaluated, discriminating)`: `evaluated` is false when the evaluator cannot
evaluate the equation (an undiscretized spatial operator, an arrayed operand
outside the lift); `discriminating` is true when some sample sums the
contributions to different bits in the right-nested association.
"""
function _tp_check_invariant(flat, eq, cs; label = "")
    lifted = EarthSciAST._is_lifted(eq, flat.lifted_shapes)
    discriminating = false
    for salt in 1:_TP_SAMPLES
        bodies, partss = try
            lifted ? _tp_lifted_values(flat, eq, cs, salt) :
                _tp_scalar_values(flat, eq, cs, salt)
        catch err
            err isa InterruptException && rethrow()
            return false, false
        end
        for (body, parts) in zip(bodies, partss)
            fold = _tp_left_fold(parts)
            @test (label, string(eq.lhs), salt, reinterpret(UInt64, body)) ==
                (label, string(eq.lhs), salt, reinterpret(UInt64, fold))
            discriminating |= reinterpret(UInt64, _tp_right_fold(parts)) !=
                reinterpret(UInt64, fold)
        end
    end
    return true, discriminating
end

@testset "per-term provenance" begin

    @testset "invariant: $(f)" for f in _TP_FIXTURES
        flat = _tp_flatten(joinpath(_TP_DIR, f))
        isempty(flat.template_registry) || (flat = expand_flattened_refs(flat))
        results = [
            _tp_check_invariant(flat, eq, cs; label = f)
                for (eq, cs) in zip(flat.equations, equation_contributions(flat))
        ]
        # Out of the evaluator's reach: `grad` without a discretization, and an
        # equation over whole arrays.
        f in ("placeholder_expansion.esm", "couple_replacement_indexed.esm") || @test (f, all(first, results)) == (f, true)
        # With three or more contributions the check must be able to see the order.
        for ((ok, disc), cs) in zip(results, equation_contributions(flat))
            (ok && length(cs) >= 3) || continue
            @test (f, "discriminating", disc) == (f, "discriminating", true)
        end
    end

    @testset "invariant over the corpus, where it evaluates" begin
        evaluated = 0
        for case in _TP_CORPUS
            flat = try
                _tp_flatten(joinpath(_TP_TESTS, String(case.fixture)))
            catch
                continue
            end
            isempty(flat.template_registry) || (flat = expand_flattened_refs(flat))
            for (eq, cs) in zip(flat.equations, equation_contributions(flat))
                ok, _ = _tp_check_invariant(flat, eq, cs; label = String(case.id))
                evaluated += ok
            end
        end
        # Guard against a harness that silently evaluates nothing.
        @test evaluated > 50
    end

    @testset "every contribution flatten makes has an author" begin
        for case in _TP_CORPUS
            flat = _tp_flatten(joinpath(_TP_TESTS, String(case.fixture)))
            id = String(case.id)
            @test (id, length(equation_contributions(flat))) == (id, length(flat.equations))
            for (eq, cs) in zip(flat.equations, equation_contributions(flat))
                @test (id, string(eq.lhs), isempty(cs)) == (id, string(eq.lhs), false)
                for c in cs
                    @test (id, string(eq.lhs), isempty(c.origins), allunique(c.origins)) ==
                        (id, string(eq.lhs), false, true)
                end
            end
        end
    end

    # ── the step table, row by row ───────────────────────────────────────────

    @testset "the systems order changes the order, not the origins" begin
        _, ab = _tp_equation(_tp_flatten(joinpath(_TP_DIR, "systems_order_ab.esm")), _D("Chem.O3"))
        _, ba = _tp_equation(_tp_flatten(joinpath(_TP_DIR, "systems_order_ba.esm")), _D("Chem.O3"))
        pairs(cs) = [(canonical_expr_json(c.expr), _tp_origins(c)) for c in cs]
        @test sort(pairs(ab), by = string) == sort(pairs(ba), by = string)
        @test [_tp_origins(c) for c in ab] == [[(:component, "Chem")], [(:component, "Sink")]]
        @test [_tp_origins(c) for c in ba] == [[(:component, "Sink")], [(:component, "Chem")]]
    end

    @testset "structurally identical contributions stay two" begin
        _, cs = _tp_equation(_tp_flatten(joinpath(_TP_DIR, "non_vacuity.esm")), _D("Chem.O3"))
        @test [canonical_expr_json(c.expr) for c in cs[2:end]] ==
            [canonical_expr_json("Emis.flux"), canonical_expr_json("Emis.flux")]
        @test [_tp_origins(c) for c in cs[2:end]] ==
            [[(:component, "OpA")], [(:component, "OpB")]]
    end

    @testset "a chained compose names every author" begin
        flat = _tp_flatten(joinpath(_TP_TESTS, "coupling", "chained_operator_compose.esm"))
        eq, cs = _tp_equation(flat, _D("Chem.O3"))
        @test [_tp_origins(c) for c in cs] ==
            [[(:component, c)] for c in ("Src", "Sink", "Chem", "Adv")]
        # The right-hand side is built from the list: the left fold of the four,
        # `+(+(+(c1, c2), c3), c4)` (esm-libraries-spec §4.7.5).
        fold = foldl((a, c) -> OpExpr("+", ASTExpr[a, c.expr]), cs[2:end]; init = cs[1].expr)
        @test canonical_expr_json(eq.rhs) == canonical_expr_json(fold)
        @test eq.rhs isa OpExpr && eq.rhs.op == "+" && length(eq.rhs.args) == 2
    end

    @testset "an additive couple appends with the coupling index" begin
        flat = _tp_flatten(joinpath(_TP_DIR, "couple_additive_tendency.esm"))
        _, co2 = _tp_equation(flat, _D("Atm.CO2"))
        @test [_tp_origins(c) for c in co2] == [[(:component, "Atm")], [(:coupling, 1)]]
        # The variable_map that ran afterwards rewrote the input, not the author.
        @test canonical_expr_json(co2[2].expr) == canonical_expr_json("Ocean.Fref")
    end

    @testset "a connector targets a wrapped tendency" begin
        source = read(joinpath(_TP_TESTS, "coupling", "couple_wrapped_tendency.esm"), String)
        flat = flatten(load_string(source))
        @test length(flat.equations) == 1
        @test canonical_expr_json(flat.equations[1].rhs) ==
            canonical_expr_json(OpExpr("+", ASTExpr[IntExpr(1), VarExpr("B.source")]))
        @test_throws CoupleReplacementNotAlgebraicError flatten(
            load_string(replace(source, "\"additive\"" => "\"replacement\""))
        )
    end

    @testset "a connector without an expression uses its scoped source" begin
        flat = _tp_flatten(joinpath(_TP_TESTS, "valid", "scoped_refs_coupling.esm"))
        _, cs = _tp_equation(flat, _D("AtmosphericChemistry.Aerosols.PM25"))
        @test canonical_expr_json(last(cs).expr) ==
            canonical_expr_json("EmissionSources.Biogenic.Forest.isoprene_flux")
        @test _tp_origins(last(cs)) == [(:coupling, 2)]
    end

    @testset "an unresolved default connector source is reported at from" begin
        source = read(joinpath(_TP_TESTS, "coupling", "couple_wrapped_tendency.esm"), String)
        file = load_string(replace(source, "B.source" => "B.missing"))
        path = "/coupling/0/connector/equations/0/from"
        result = EarthSciAST.validate(file)
        @test any(e -> e.error_type == "unresolved_scoped_ref" && e.path == path, result.structural_errors)

        err = try
            flatten(file); nothing
        catch e
            e
        end
        @test err isa EarthSciAST.FlattenRefusal && error_code(err) == "unresolved_scoped_ref"
        @test err isa EarthSciAST.FlattenRefusal &&
            occursin(path, sprint(showerror, err)) && occursin("B.missing", sprint(showerror, err))
    end

    @testset "default connector sources in a reaction subsystem" begin
        species = ["s$i" for i in 1:128]
        sources = ["Chem.Gas.$name" for name in [species; "rate"; "missing"]]
        reaction = Dict(
            "id" => "sink", "substrates" => [Dict("species" => "s1", "stoichiometry" => 1)],
            "products" => nothing, "rate" => "rate",
        )
        doc = Dict(
            "esm" => "2.6.0", "metadata" => Dict("name" => "Reaction connectors"),
            "models" => Dict(
                "Receiver" => Dict(
                    "variables" => Dict("u" => Dict("type" => "unknown", "default" => 0.0)),
                    "equations" => [Dict("lhs" => Dict("op" => "D", "args" => ["u"], "wrt" => "t"), "rhs" => 0)],
                )
            ),
            "reaction_systems" => Dict(
                "Chem" => Dict(
                    "species" => Dict("s1" => Dict("default" => 1.0)),
                    "parameters" => Dict("rate" => Dict("default" => 1.0)),
                    "reactions" => [reaction],
                    "subsystems" => Dict(
                        "Gas" => Dict(
                            "species" => Dict(name => Dict("default" => 1.0) for name in species),
                            "parameters" => Dict("rate" => Dict("default" => 1.0)),
                            "reactions" => [reaction],
                        )
                    ),
                )
            ),
            "coupling" => [
                Dict(
                    "type" => "couple", "systems" => ["Chem.Gas", "Receiver"],
                    "connector" => Dict(
                        "equations" => [
                            Dict("from" => source, "to" => "Receiver.u", "transform" => "additive")
                                for source in batch
                        ]
                    ),
                ) for batch in (sources[1:64], sources[65:end])
            ],
        )
        errors = EarthSciAST.validate_structural(load_string(JSON3.write(doc)))
        refs = filter(e -> e.error_type == "unresolved_scoped_ref", errors)
        @test length(refs) == 1
        @test only(refs).path == "/coupling/1/connector/equations/65/from"
        @test only(refs).message ==
            "Cannot resolve connector source 'Chem.Gas.missing': Variable 'missing' not found in system"
    end

    # esm-spec §10.3: an additive term needs an existing `D(to)`; it never
    # creates one (`Atm.O2`, an unknown with no equation) and never lands on an
    # observed's definition (`Atm.ratio`).
    @testset "an additive couple without a tendency is refused" begin
        for (fixture, target) in (
                ("couple_additive_unknown_no_tendency.esm", "Atm.O2"),
                ("couple_additive_no_tendency.esm", "Atm.ratio"),
            )
            err = try
                _tp_flatten(joinpath(_TP_TESTS, "coupling", fixture)); nothing
            catch e
                e
            end
            @test err isa CoupleAdditiveNoTendencyError
            @test err isa CoupleAdditiveNoTendencyError && err.target == target
            @test err isa CoupleAdditiveNoTendencyError &&
                error_code(err) == "couple_additive_no_tendency" &&
                occursin(target, sprint(showerror, err))
        end
    end

    @testset "a replacement couple replaces the algebraic value" begin
        flat = _tp_flatten(joinpath(_TP_DIR, "couple_replacement.esm"))
        # An observed's definition is replaced, authored by the coupling alone.
        ratio, rcs = _tp_equation(flat, _v("Atm.ratio"))
        @test [_tp_origins(c) for c in rcs] == [[(:coupling, 0)]]
        @test canonical_expr_json(ratio.rhs) == canonical_expr_json("Ocean.R")
        # An unknown with no equation takes `to ~ expression` and becomes an
        # observed (a scalar one, so it leaves the solved-for vector).
        _, mcs = _tp_equation(flat, _v("Atm.mix"))
        @test [_tp_origins(c) for c in mcs] == [[(:coupling, 0)]]
        @test haskey(flat.observed_variables, "Atm.mix")
        @test !haskey(flat.state_variables, "Atm.mix")
        # A state's value is the integrator's: nothing algebraic to replace.
        err = try
            _tp_flatten(joinpath(_TP_TESTS, "coupling", "couple_replacement_not_algebraic.esm"))
            nothing
        catch e
            e
        end
        @test err isa CoupleReplacementNotAlgebraicError
        @test err isa CoupleReplacementNotAlgebraicError && err.target == "Atm.CO2" &&
            error_code(err) == "couple_replacement_not_algebraic" &&
            occursin("Atm.CO2", sprint(showerror, err))
        # An unknown in an implicit equation (`0 ~ c - k`) may already be
        # determined by it, so replacing it could define it twice.
        err = try
            _tp_flatten(joinpath(_TP_TESTS, "coupling", "couple_replacement_implicit.esm"))
            nothing
        catch e
            e
        end
        @test err isa CoupleReplacementNotAlgebraicError && err.target == "Atm.c" &&
            error_code(err) == "couple_replacement_not_algebraic"
        # Which left-hand sides make an equation implicit.
        implicit = EarthSciAST._implicit_lhs
        @test implicit(NumExpr(0.0))
        @test implicit(OpExpr("-", ASTExpr[VarExpr("A.x"), VarExpr("A.y")]))
        @test !implicit(VarExpr("A.x"))
        @test !implicit(OpExpr("D", ASTExpr[OpExpr("*", ASTExpr[NumExpr(2.0), VarExpr("A.x")])]))
        @test !implicit(OpExpr("index", ASTExpr[VarExpr("A.x"), IntExpr(1)]))
    end

    @testset "replacement definitions enter their component blocks once per batch" begin
        x = VarExpr("A.x")
        FE = EarthSciAST._FlatEq
        pool = FE[
            FE(Equation(_D("A.u"), x), Contribution[], "A"),
            FE(Equation(_D("B.v"), NumExpr(0)), Contribution[], "B"),
        ]
        arrayed = ModelVariable(UnknownVariable; shape = ["i"])
        states = Dict{String, ModelVariable}(
            "A.x" => arrayed, "A.u" => arrayed, "B.y" => ModelVariable(UnknownVariable)
        )
        observeds = Dict{String, ModelVariable}("B.z" => ModelVariable(UnknownVariable))
        replacement(to, expr) =
            Dict("from" => "B.p", "to" => to, "transform" => "replacement", "expression" => expr)
        function apply(items)
            entry = CouplingCouple(["A", "B"], Dict{String, Any}("equations" => items))
            return EarthSciAST._apply_couple!(
                pool, entry, String[]; index = 0, states = states, params = Dict(),
                observeds = observeds, components = ["A", "B"]
            )
        end
        apply(
            Any[
                replacement("B.y", NumExpr(1)),
                Equation(VarExpr("B.z"), NumExpr(0)),
                replacement("A.x", NumExpr(2)),
                replacement("A.x", NumExpr(3)),
                replacement("B.z", NumExpr(4)),
            ]
        )
        @test !haskey(states, "A.x") && haskey(observeds, "A.x")
        @test [fe.owner for fe in pool] == ["A", "A", "B", "B", ""]
        @test canonical_expr_json(pool[2].eq.lhs) == canonical_expr_json(x)
        @test canonical_expr_json(pool[2].eq.rhs) == canonical_expr_json(NumExpr(3))
        @test canonical_expr_json(pool[4].eq.lhs) == canonical_expr_json(VarExpr("B.y"))
        @test canonical_expr_json(pool[5].eq.lhs) == canonical_expr_json(VarExpr("B.z"))
        @test canonical_expr_json(pool[5].eq.rhs) == canonical_expr_json(NumExpr(4))
        # An explicit connector may append an implicit equation after the lookup is built.
        @test_throws CoupleReplacementNotAlgebraicError apply(
            Any[replacement("B.z", NumExpr(5)), Equation(NumExpr(0), x), replacement("A.x", NumExpr(6))]
        )
        # A parameter, an undeclared name and a state with a tendency are refused.
        for target in ("B.p", "A.nope", "A.u")
            @test_throws CoupleReplacementNotAlgebraicError apply([replacement(target, VarExpr("B.p"))])
        end
    end

    @testset "a multiplicative couple collapses to the union" begin
        _, cs = _tp_equation(
            _tp_flatten(joinpath(_TP_DIR, "couple_multiplicative.esm")),
            _D("Chem.O3")
        )
        @test length(cs) == 1
        @test _tp_origins(cs[1]) ==
            [(:component, "Chem"), (:component, "Sink"), (:coupling, 1)]
    end

    @testset "a translate factor collapses only a multi-contribution B" begin
        flat = _tp_flatten(joinpath(_TP_DIR, "translate_factor.esm"))
        _, y = _tp_equation(flat, _D("Host.Y"))
        @test [_tp_origins(c) for c in y] ==
            [[(:component, "Host")], [(:component, "Chem"), (:component, "Sink")]]
        _, w = _tp_equation(flat, _D("Host.W"))
        @test [_tp_origins(c) for c in w] == [[(:component, "Host")], [(:component, "Chem")]]
    end

    @testset "an expression transform's observed is authored by the coupling" begin
        flat = _tp_flatten(joinpath(_TP_DIR, "variable_map.esm"))
        _, e = _tp_equation(flat, _v("Chem.e"))
        @test [_tp_origins(c) for c in e] == [[(:coupling, 1)]]
        _, o3 = _tp_equation(flat, _D("Chem.O3"))
        @test [_tp_origins(c) for c in o3] == [[(:component, "Chem")]]
    end

    @testset "a resolved time derivative keeps the referencing origin" begin
        eq, cs = _tp_equation(
            _tp_flatten(joinpath(_TP_DIR, "rhs_time_derivative.esm")),
            _v("Diag.rate")
        )
        @test [_tp_origins(c) for c in cs] == [[(:component, "Diag")]]
        @test !occursin("\"op\":\"D\"", canonical_expr_json(eq.rhs))
    end

    @testset "the lift indexes inside each contribution and wraps their sum" begin
        flat = _tp_flatten(joinpath(_TP_DIR, "pointwise_lift.esm"))
        lifted = [
            (eq, cs) for (eq, cs) in zip(flat.equations, equation_contributions(flat))
                if EarthSciAST._is_lifted(eq, flat.lifted_shapes)
        ]
        @test length(lifted) == 1
        eq, cs = only(lifted)
        @test eq.rhs isa OpExpr && eq.rhs.op == "faq"
        @test [_tp_origins(c) for c in cs] == [[(:component, c)] for c in ("Chem", "Src", "Adv")]
        @test canonical_expr_json(eq.rhs.expr_body) ==
            canonical_expr_json(EarthSciAST._fold_contributions(cs))
    end

    @testset "template expansion rewrites inside the contribution" begin
        flat = _tp_flatten(joinpath(_TP_DIR, "template_reference.esm"))
        _, before = _tp_equation(flat, _D("Chem.O3"))
        _, after = _tp_equation(expand_flattened_refs(flat), _D("Chem.O3"))
        @test [_tp_origins(c) for c in after] == [_tp_origins(c) for c in before]
        @test !occursin("apply_operator", canonical_expr_json(after[1].expr))
    end

    @testset "a couple scales or adds to the tendency, not a later bare definition" begin
        # `D(x) ~ f` then `x ~ g`: the factor goes to the LAST `D(x)` equation,
        # never to the bare one even though it comes later.
        f, g, m = VarExpr("A.f"), VarExpr("A.g"), VarExpr("B.m")
        A = TermOrigin(component = "A")
        FE = EarthSciAST._FlatEq
        pool = [
            FE(Equation(_D("A.x"), f), Contribution[Contribution(f, [A])], "A"),
            FE(Equation(VarExpr("A.x"), g), Contribution[Contribution(g, [A])], "A"),
        ]
        function apply_transform(pool, transform)
            connector = Dict{String, Any}(
                "equations" => [Dict("to" => "A.x", "from" => "B.m", "transform" => transform)]
            )
            return EarthSciAST._apply_couple!(
                pool, CouplingCouple(["A", "B"], connector), String[];
                index = 0, states = Dict(), params = Dict("B.m" => ModelVariable(ParameterVariable)),
                observeds = Dict(), components = ["A", "B"]
            )
        end
        apply_transform(pool, "multiplicative")
        @test canonical_expr_json(pool[1].eq.rhs) == canonical_expr_json(OpExpr("*", ASTExpr[f, m]))
        @test [_tp_origins(c) for c in pool[1].contribs] == [[(:component, "A"), (:coupling, 0)]]
        @test pool[2].eq.rhs === g
        @test [_tp_origins(c) for c in pool[2].contribs] == [[(:component, "A")]]
        # With only the bare definition there is no tendency to scale.
        bare = [pool[2]]
        @test_throws CoupleMultiplicativeNoTendencyError apply_transform(bare, "multiplicative")
        # Nor one to add to: an additive term never becomes the tendency.
        @test_throws CoupleAdditiveNoTendencyError apply_transform(bare, "additive")
    end

    # ── a caller's edits between flatten and a public pass ───────────────────

    _tp_template_flat() = _tp_flatten(joinpath(_TP_DIR, "template_reference.esm"))
    _tp_index(flat, lhs) = only(
        i for (i, eq) in enumerate(flat.equations)
            if canonical_expr_json(eq.lhs) == canonical_expr_json(lhs)
    )

    @testset "an edited right-hand side survives a pass that rebuilds from the list" begin
        flat = _tp_template_flat()
        i = _tp_index(flat, _D("Chem.O3"))
        authors = _tp_origins(
            Contribution(
                flat.equations[i].rhs,
                EarthSciAST._union_origins(flat.equation_contributions[i])
            )
        )
        eq = flat.equations[i]
        flat.equations[i] = Equation(eq.lhs, OpExpr("+", ASTExpr[eq.rhs, NumExpr(2.5)]))
        expanded = expand_flattened_refs(flat)
        rhs = canonical_expr_json(expanded.equations[i].rhs)
        @test occursin("2.5", rhs)
        @test !occursin("apply_operator", rhs)
        cs = equation_contributions(expanded)[i]
        # The stale list collapses to the current body, keeping its authors.
        @test length(cs) == 1
        @test _tp_origins(cs[1]) == authors
        @test canonical_expr_json(cs[1].expr) == rhs
    end

    @testset "an emptied list is one contribution with no author" begin
        flat = _tp_template_flat()
        i = _tp_index(flat, _D("Chem.O3"))
        empty!(flat.equation_contributions[i])
        expanded = expand_flattened_refs(flat)
        cs = equation_contributions(expanded)[i]
        @test length(cs) == 1
        @test isempty(cs[1].origins)
        @test cs[1].expr === expanded.equations[i].rhs
    end

    @testset "equations and lists out of step are an error, not a truncation" begin
        flat = _tp_template_flat()
        push!(flat.equations, Equation(VarExpr("M.extra"), NumExpr(1.0)))
        @test_throws ArgumentError EarthSciAST._flat_contributions(flat)
        tflat = _tp_flatten(joinpath(_TP_DIR, "template_reference.esm"))
        pop!(tflat.equation_contributions)
        @test_throws ArgumentError expand_flattened_refs(tflat)
    end

    # ── the types and the copy constructor ───────────────────────────────────

    @testset "a TermOrigin names exactly one author" begin
        @test TermOrigin(component = "A.B").component == "A.B"
        @test TermOrigin(coupling = 0).coupling == 0
        @test_throws ArgumentError TermOrigin()
        @test_throws ArgumentError TermOrigin(component = "A", coupling = 0)
        @test_throws ArgumentError TermOrigin(coupling = -1)
        @test TermOrigin(component = "A") == TermOrigin(component = "A")
    end

    @testset "replacing the equations alone resets the list to unknown authors" begin
        flat = _tp_flatten(joinpath(_TP_TESTS, "coupling", "chained_operator_compose.esm"))
        # Copying any other field keeps the list.
        same = FlattenedSystem(flat; domain = flat.domain)
        @test equation_contributions(same) == equation_contributions(flat)
        eqs = copy(flat.equations)
        reset = FlattenedSystem(flat; equations = eqs)
        @test length(equation_contributions(reset)) == length(eqs)
        for (eq, cs) in zip(eqs, equation_contributions(reset))
            @test length(cs) == 1
            @test cs[1].expr === eq.rhs
            @test isempty(cs[1].origins)
        end
        # A list that does not match the equations is refused.
        @test_throws ArgumentError FlattenedSystem(
            flat; equations = eqs[1:(end - 1)],
            equation_contributions = equation_contributions(flat)
        )
    end
end
