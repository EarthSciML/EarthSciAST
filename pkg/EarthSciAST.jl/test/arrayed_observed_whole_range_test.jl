# An arrayed observed is evaluated over its whole range (esm-spec §4.3.3).
#
# A read in an arrayed observed's definition happens at every element of its
# range, whether or not a consumer reads the element: a guard in a consumer
# protects only the reads in its own expression.
using Test
using JSON3
using EarthSciAST
using SpecialFunctions: loggamma
const ESM_AOW = EarthSciAST
import OrdinaryDiffEqTsit5
include("testutils.jl")

const _AOW_DIR = joinpath(
    pkgdir(ESM_AOW), "..", "..", "tests", "conformance", "const_array_gather_bounds", "fixtures"
)

# `y` of the guard-in-definition case at its initial state, from its
# definition: the table read where the guard admits it, 0 elsewhere.
const _AOW_Y_DEFINITION = [20.0, 30.0, 40.0, 0.0]

function _aow_du(path, compiler)
    b = ESM_AOW.Internal.build(path; compiler)
    du = similar(b.u0)
    b.f!(du, b.u0, b.p, 0.0)
    return b, du
end

@testset "an arrayed observed faults over its whole range" begin
    for compiler in (:native, :interpreter)
        @testset "$compiler" begin
            for name in ("guard_in_consumer_data", "guard_in_consumer_shifted")
                path = joinpath(_AOW_DIR, "$name.esm")
                err = try
                    _aow_du(path, compiler)
                    nothing
                catch e
                    e
                end
                @test err isa ESM_AOW.TreeWalkError
                @test err !== nothing && err.code == "E_TREEWALK_CONSTARRAY_OOB"
                # The same through the inline-test runner.
                r = only(
                    ESM_AOW.run_inline_tests(
                        path; model_name = "M", compiler,
                        alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14
                    )
                )
                @test r.status == ESM_AOW.ERROR
                @test occursin("E_TREEWALK_CONSTARRAY_OOB", r.message)
            end
            # The guard written in the observed's own definition protects it.
            path = joinpath(_AOW_DIR, "guard_in_definition_data.esm")
            r = only(
                ESM_AOW.run_inline_tests(
                    path; model_name = "M", compiler,
                    alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14
                )
            )
            @test r.status == ESM_AOW.PASS
        end
    end

    @testset "a fault in an elementwise definition that no reader reads" begin
        # `y = f(x)` over 4 nodes; the reader takes nodes 1 to 3 and the fault
        # is at node 4. An operation outside its domain raises here for the
        # operations below (esm-spec §4.2 leaves that to the binding).
        nodes = Dict("i" => Dict("from" => "nodes"))
        function doc(def, last)
            vars = Dict(
                "s" => Dict("type" => "unknown", "shape" => ["nodes"], "default" => 0.0),
                "x" => Dict("type" => "parameter", "shape" => ["nodes"], "default" => [0.25, 0.5, 0.75, last]),
                "tbl" => Dict("type" => "parameter", "shape" => ["nodes"], "default" => [0.1, 0.2, 0.3, 0.4]),
                "m" => Dict("type" => "parameter", "shape" => ["nodes"], "default" => [1.0, 2.0, 3.0, last]),
                "y" => Dict("type" => "unknown", "shape" => ["nodes"])
            )
            read = jfaq(jop("ifelse", jop("<=", "i", 3), jidx("y", "i"), 0.0), ("i",), nodes)
            eqs = [
                Dict("lhs" => "y", "rhs" => def),
                Dict("lhs" => jfaq(jD(jidx("s", "i")), ("i",), nodes), "rhs" => read),
            ]
            return jdoc(vars, eqs; index_sets = Dict("nodes" => Dict("kind" => "interval", "size" => 4)))
        end
        x = [0.25, 0.5, 0.75]
        table = jfaq(jidx("tbl", jidx("m", "i")), ("i",), nodes)
        above = jop(">", "x", table)
        for compiler in (:native, :interpreter)
            for (def, f, good, bad, fault) in (
                    (jop("acosh", jop("+", "x", 1.0)), v -> acosh(v + 1), 1.0, -0.5, DomainError),
                    (jop("atanh", "x"), atanh, 0.5, 2.0, DomainError),
                    (jop("loggamma", "x"), loggamma, 1.0, -0.5, DomainError),
                    (above, v -> 1.0, 4.0, 5.0, "E_TREEWALK_CONSTARRAY_OOB"),
                    (jop("ifelse", above, 2.0, 3.0), v -> 2.0, 4.0, 5.0, "E_TREEWALK_CONSTARRAY_OOB"),
                )
                @test _aow_du(doc(def, good), compiler)[2] ≈ [f.(x); 0.0]
                @test_throws fault _aow_du(doc(def, bad), compiler)
            end
            # A pole of `loggamma` is the value Inf, not a fault.
            @test _aow_du(doc(jop("loggamma", "x"), 0.0), compiler)[2] ≈ [loggamma.(x); 0.0]
        end
    end

    @testset "the producer's own guard protects the read" begin
        path = joinpath(_AOW_DIR, "guard_in_definition_data.esm")
        _, du_native = _aow_du(path, :native)
        _, du_interp = _aow_du(path, :interpreter)
        @test du_interp == _AOW_Y_DEFINITION
        @test reinterpret(UInt64, du_interp) == reinterpret(UInt64, du_native)
        for compiler in (:native, :interpreter)
            prob = ESM_AOW.esm_problem(path, (0.0, 1.0); compiler)
            @test ESM_AOW.observed_field(prob, "y") == _AOW_Y_DEFINITION
        end
    end

    @testset "observed output follows the same rule" begin
        doc = JSON3.read(read(joinpath(_AOW_DIR, "guard_in_consumer_data.esm"), String), Dict{String, Any})
        model = doc["models"]["M"]
        model["equations"][1]["rhs"]["expr"]["args"][2]["args"][1] = "s"
        for compiler in (:native, :interpreter)
            prob = ESM_AOW.esm_problem(doc, (0.0, 1.0); compiler)
            good = copy(prob.u0)
            for i in 1:4
                good[prob.var_map["M.s[$i]"]] = min(i + 1, 4)
            end
            @test ESM_AOW.observed_field(prob, "y"; u = good, t = 0.0) == _AOW_Y_DEFINITION
            bad = copy(good)
            bad[prob.var_map["M.s[4]"]] = 5.0
            @test_throws "E_TREEWALK_CONSTARRAY_OOB" ESM_AOW.observed_field(
                prob, "y"; u = bad, t = 0.0
            )
        end
    end

    @testset "an observed used as a structural subscript still fills" begin
        doc = JSON3.read(read(joinpath(_AOW_DIR, "guard_in_consumer_shifted.esm"), String), Dict{String, Any})
        model = doc["models"]["M"]
        model["variables"]["tbl2"] = deepcopy(model["variables"]["tbl"])
        model["variables"]["tbl"]["default"] = [1.0, 2.0, 3.0, 4.0]
        branch = model["equations"][2]["rhs"]["expr"]["args"]
        branch[2] = jidx("tbl2", branch[2])
        for compiler in (:native, :interpreter)
            @test_throws "E_TREEWALK_CONSTARRAY_OOB" _aow_du(doc, compiler)
        end
    end

    @testset "the interpreter walks the grid reduction in one producer fill" begin
        has_exp(node) = node.op === :exp || any(has_exp, node.children)
        for n in (16, 64)
            vars = Dict(
                "u" => Dict("type" => "unknown", "shape" => ["nodes"], "default" => 0.5),
                "a" => Dict("type" => "unknown", "shape" => ["one"]),
                "b" => Dict("type" => "unknown", "shape" => ["nodes"])
            )
            nodes = Dict("i" => Dict("from" => "nodes"))
            total = jfaq(jop("exp", jidx("u", "j")), (), Dict("j" => Dict("from" => "nodes")))
            eqs = [
                Dict("lhs" => "a", "rhs" => jfaq(total, ("k",), Dict("k" => Dict("from" => "one")))),
                Dict("lhs" => "b", "rhs" => jfaq(jop("*", jidx("u", "i"), jidx("a", 1)), ("i",), nodes)),
                Dict(
                    "lhs" => jfaq(jD(jidx("u", "i")), ("i",), nodes),
                    "rhs" => jfaq(jop("ifelse", jop("==", "i", 1), jidx("b", "i"), 0.0), ("i",), nodes)
                ),
            ]
            doc = jdoc(
                vars, eqs; index_sets = Dict(
                    "nodes" => Dict("kind" => "interval", "size" => n),
                    "one" => Dict("kind" => "interval", "size" => 1)
                )
            )
            b, du = _aow_du(doc, :interpreter)
            @test du ≈ [0.5 * n * exp(0.5); zeros(n - 1)]
            @test b.report.stats.n_mat_array_obs == 2
            @test b.report.stats.n_fill_only_array_obs == 0
            fills = [entry[2] for level in b.f!.observed.levels for entry in level.scalars]
            # One reduction walk and one cheap fill per grid cell, at both sizes.
            @test length(fills) == n + 1
            @test count(has_exp, fills) == 1
        end
    end

    @testset "the interpreter shares scan terms in whole-range fills" begin
        reduction_terms(node) =
            (node.op === :* ? 1 : 0) + sum(reduction_terms, node.children; init = 0)
        for n in (16, 64), inclusive in (true, false), descending in (false, true), structural in (false, true)
            weights = [1.0, 1.0e16, -1.0e16, 2.0, fill(3.0, n - 4)...]
            descending && reverse!(weights, 1, n - Int(!inclusive))
            vars = Dict(
                "s" => Dict("type" => "unknown", "default" => 0.0),
                "prefix" => Dict("type" => "unknown", "shape" => ["nodes"]),
                "p" => Dict("type" => "parameter", "default" => 2.0),
                "weights" => Dict(
                    "type" => "parameter", "shape" => ["nodes"],
                    "default" => weights
                ),
                "tbl" => Dict("type" => "parameter", "shape" => ["rows"], "default" => [10.0, 20.0])
            )
            cmp = descending ? (inclusive ? ">=" : ">") : (inclusive ? "<=" : "<")
            # A strict suffix never reads j = 1, where this subscript would fault.
            weight_index = descending && !inclusive ? jop("-", "j", 1) : "j"
            prefix = jfaq(
                jop("*", "p", jidx("weights", weight_index)), ("i",),
                Dict("i" => Dict("from" => "nodes"), "j" => Dict("from" => "nodes"));
                filter = jop(cmp, "j", "i")
            )
            cell = descending ? (inclusive ? n : n - 1) : (inclusive ? 1 : 2)
            read_prefix = jidx("prefix", cell)
            rhs = structural ? jidx("tbl", read_prefix) : read_prefix
            doc = jdoc(
                vars, [
                    Dict("lhs" => "prefix", "rhs" => prefix),
                    Dict("lhs" => jD("s"), "rhs" => rhs),
                ]; index_sets = Dict(
                    "nodes" => Dict("kind" => "interval", "size" => n),
                    "rows" => Dict("kind" => "interval", "size" => 2)
                )
            )
            b, du = _aow_du(doc, :interpreter)
            @test du == [structural ? 20.0 : 2.0]
            @test b.report.stats.n_mat_array_obs == Int(!structural)
            @test b.report.stats.n_fill_only_array_obs == Int(structural)
            expected = [2.0, 2.0e16, 0.0, (4.0 + 6.0 * k for k in 0:(n - 4))...]
            inclusive || (expected = [0.0; expected[1:(end - 1)]])
            descending && reverse!(expected)
            @test bitsame(b.f!.observed.ext.f64, expected)
            fills = [entry[2] for level in b.f!.observed.levels for entry in level.scalars]
            @test sum(reduction_terms, fills) == (inclusive ? n : n - 1)
        end
    end
end
