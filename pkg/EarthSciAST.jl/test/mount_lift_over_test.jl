using Test
using EarthSciAST
using EarthSciAST: coerce_esm_file, resolve_subsystem_refs!, serialize_esm_file
using JSON3
using OrdinaryDiffEqTsit5: Tsit5
import SciMLBase

include("testutils.jl")

# The rates of `file` at its initial state, by element name.
function _mlo_rates(file, compiler)
    prob = esm_problem(file, (0.0, 1.0); compiler)
    du = similar(prob.u0)
    prob.f!(du, prob.u0, prob.p, 0.0)
    return Dict(name => du[slot] for (name, slot) in prob.var_map)
end

# The rates of the column document `name` in `dir` alone, its parameters'
# defaults replaced by `inputs`. The interpreter's: a lifted column equals them
# under either compiler.
function _mlo_column_alone(dir, name, inputs)
    column = JSON3.read(read(joinpath(dir, name), String), Dict{String, Any})
    for (parameter, value) in inputs
        column["models"]["Col"]["variables"][parameter]["default"] = value
    end
    path = joinpath(mktempdir(), "column.esm")
    write(path, JSON3.write(column))
    return _mlo_rates(load_path(path), :interpreter)
end

@testset "Mount-edge lift_over (esm-spec §4.7)" begin
    host_path = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "lift_over", "host.esm")
    host = load_path(host_path)
    @test host.models["Col"].variables["a"].shape == ["x", "y", "lev"]
    @test host.models["Col"].variables["T0"].shape == ["x", "y"]
    @test host.models["Col"].subsystems["par"].variables["kfac"].shape == ["x", "y"]

    for compiler in (:native, :interpreter)
        @testset "$compiler" begin
            results = run_inline_tests(host; model_name = "Host", compiler, alg = Tsit5())
            @test length(results) == 96
            @test all(r -> r.passed, results)
        end
    end

    @testset "computed FAQ operands keep their column and output indices" begin
        computed = load_path(joinpath(dirname(host_path), "computed-host.esm"))
        rhs = serialize_esm_file(computed)["models"]["Col"]["equations"][1]["rhs"]
        @test rhs["args"][1] == rhs["expr"]["args"][1]
        @test rhs["args"][1]["args"] == ["u", "scale"]
        @test rhs["args"][1]["ranges"]["i"] == [0, 2]
        function check_column_rates(mounted)
            for compiler in (:native, :interpreter)
                prob = esm_problem(mounted, (0.0, 1.0); compiler)
                du = similar(prob.u0)
                prob.f!(du, prob.u0, prob.p, 0.0)
                @test du == [2.0, 3.0, 4.0, 6.0, 6.0, 9.0]
            end
        end
        check_column_rates(computed)

        mktempdir() do dir
            fixture_dir = dirname(host_path)
            mounted_path = joinpath(dir, "computed-host.esm")
            cp(joinpath(fixture_dir, "computed-host.esm"), mounted_path)
            column_path = joinpath(fixture_dir, "computed-column.esm")
            for mode in (:shadowed_singleton, :strided)
                column = JSON3.read(read(column_path, String), Dict{String, Any})
                model = column["models"]["Col"]
                column_rhs = model["equations"][1]["rhs"]
                for input in (column_rhs["args"][1], column_rhs["expr"]["args"][1])
                    u_index = input["expr"]["args"][1]["args"]
                    if mode == :shadowed_singleton
                        # The output index j shadows the parameter.
                        model["variables"]["j"] = Dict("type" => "parameter", "default" => 2)
                        input["output_idx"] = Any["j", 1]
                        input["ranges"] = Dict("j" => Dict("from" => "lev"))
                        u_index[2] = "j"
                    else
                        input["ranges"]["i"] = [0, 2, 4]
                        u_index[2] = Dict("op" => "+", "args" => Any[Dict("op" => "/", "args" => Any["i", 2]), 1])
                    end
                end
                mode == :shadowed_singleton && push!(column_rhs["expr"]["args"], 1)
                write(joinpath(dir, "computed-column.esm"), JSON3.write(column))
                mounted = load_path(mounted_path)
                if mode == :shadowed_singleton
                    actual = serialize_esm_file(mounted)["models"]["Col"]["equations"][1]["rhs"]["args"][1]
                    @test actual["output_idx"] == ["j", 1]
                    @test actual["expr"]["args"][1]["args"][end] == "j"
                end
                check_column_rates(mounted)
            end
        end
    end

    emitted = serialize_esm_file(host)
    @test !haskey(emitted["models"]["Col"], "lift_over")
    @test serialize_esm_file(load_string(JSON3.write(emitted))) == emitted

    mktempdir() do dir
        leaf_path = joinpath(dir, "leaf.esm")
        nested_host_path = joinpath(dir, "host.esm")
        leaf = Dict{String, Any}(
            "esm" => "2.4.0", "metadata" => Dict("name" => "column"),
            "index_sets" => Dict("lev" => Dict("kind" => "interval", "size" => 3)),
            "models" => Dict(
                "Column" => Dict{String, Any}(
                    "variables" => Dict(
                        "a" => Dict{String, Any}("type" => "parameter", "shape" => ["lev"], "default" => [1, 2, 3]),
                        "b" => Dict{String, Any}("type" => "unknown")
                    ),
                    "equations" => [Dict{String, Any}("lhs" => "b", "rhs" => "a")]
                )
            )
        )
        write(leaf_path, JSON3.write(leaf))

        edge = Dict{String, Any}(
            "ref" => "leaf.esm",
            "index_set_rename" => Dict("lev" => "column_lev"),
            "lift_over" => ["y", "lev"]
        )
        host_raw = Dict{String, Any}(
            "esm" => "2.4.0", "metadata" => Dict("name" => "host"),
            "metaparameters" => Dict("N" => Dict("type" => "integer", "default" => 2)),
            "index_sets" => Dict(
                "lev" => Dict{String, Any}("kind" => "interval", "size" => "N"),
                "y" => Dict{String, Any}("kind" => "interval", "size" => 1)
            ),
            "models" => Dict(
                "Host" => Dict{String, Any}(
                    "variables" => Dict(),
                    "equations" => [],
                    "subsystems" => Dict("C" => edge)
                )
            )
        )

        # Both resolving front doors must lift after renaming, infer the
        # column output shape, and replicate array defaults in edge order.
        loaded = load_string(JSON3.write(host_raw); base_path = dir)
        typed_raw = deepcopy(host_raw)
        typed_raw["index_sets"]["lev"]["size"] = 2
        delete!(typed_raw, "metaparameters")
        unresolved = coerce_esm_file(typed_raw)
        typed_edge = serialize_esm_file(unresolved)["models"]["Host"]["subsystems"]["C"]
        @test typed_edge["lift_over"] == ["y", "lev"]
        resolved = resolve_subsystem_refs!(unresolved, dir)
        for file in (loaded, resolved)
            component = file.models["Host"].subsystems["C"]
            @test component.variables["b"].shape == ["y", "lev", "column_lev"]
            @test size(component.variables["a"].default) == (1, 2, 3)
            @test component.variables["a"].default[1, 1, :] == [1, 2, 3]
            @test component.variables["a"].default[1, 2, :] == [1, 2, 3]
            @test !haskey(serialize_esm_file(file)["models"]["Host"]["subsystems"]["C"], "lift_over")
        end

        for axes in (nothing, [], "y", ["y", "y"], [""], ["column_lev"])
            edge["lift_over"] = axes
            @test_throws EarthSciAST.SubsystemRefError load_string(JSON3.write(host_raw); base_path = dir)
            write(nested_host_path, JSON3.write(host_raw))
            failure = validate_path(nested_host_path)
            @test any(e -> e.error_type == "lift_over_invalid", failure.structural_errors)
        end

        edge["lift_over"] = ["undeclared"]
        write(nested_host_path, JSON3.write(host_raw))
        failure = validate_path(nested_host_path)
        @test any(e -> e.error_type == "undefined_index_set", failure.structural_errors)

        edge["lift_over"] = ["y"]
        leaf["models"]["Column"]["equations"][1]["rhs"] = Dict(
            "op" => "transpose", "args" => ["a"]
        )
        write(leaf_path, JSON3.write(leaf))
        write(nested_host_path, JSON3.write(host_raw))
        failure = validate_path(nested_host_path)
        @test any(e -> e.error_type == "lift_over_unsupported", failure.structural_errors)

        # Gathering the nested output k at the enclosing output j must
        # retain that coordinate through the innermost FAQ's shadowing j.
        faq(expr, output, ranges) = Dict{String, Any}(
            "op" => "faq", "args" => [], "expr" => expr, "output_idx" => output, "ranges" => ranges
        )
        axis(loop) = Dict(loop => Dict("from" => "lev"))
        column = leaf["models"]["Column"]
        leaf["index_sets"]["lev"]["size"] = 2
        empty!(column["variables"])
        column["variables"]["b"] = Dict{String, Any}("type" => "unknown", "shape" => ["lev"], "default" => 0)
        inner = faq(Dict("op" => "+", "args" => ["k", "j"]), [], Dict("j" => [1, 2]))
        column["equations"][1] = Dict(
            "lhs" => Dict("op" => "D", "args" => ["b"], "wrt" => "t"),
            "rhs" => faq(faq(inner, ["k"], axis("k")), ["j"], axis("j"))
        )
        write(leaf_path, JSON3.write(leaf))
        captured = load_string(JSON3.write(host_raw); base_path = dir)
        for compiler in (:native, :interpreter)
            problem = esm_problem(captured, (0.0, 1.0); compiler)
            du = similar(problem.u0)
            problem.f!(du, problem.u0, problem.p, 0.0)
            @test du[problem.var_map["Host.C.b[1,1]"]] == 5.0
            @test du[problem.var_map["Host.C.b[1,2]"]] == 7.0
        end
    end

    # esm-spec §4.3.2: a `makearray` region value of lower rank than its region
    # covers the region's non-singleton axes; one with a literal output index
    # counts it. Both, and both in one variable, lifted over 1 and 3 columns
    # each fed its own `a`: each column is the column alone on its input.
    @testset "region values of both §4.3.2 forms, $columns column(s)" for columns in (1, 3)
        dir = dirname(host_path)
        lifted = load_path(joinpath(dir, "region-forms-host-$columns.esm"))
        equations = serialize_esm_file(lifted)["models"]["Col"]["equations"]
        mixing = only(eq["rhs"] for eq in equations if eq["lhs"] == "m")
        first_species, second_species = mixing["values"]
        @test first_species["output_idx"][3] == second_species["output_idx"][3]
        inputs = JSON3.read(read(joinpath(dir, "region-forms-host-$columns.esm"), String), Dict{String, Any})["models"]["Host"]["variables"]["A"]["default"]
        alone = [_mlo_column_alone(dir, "region-forms-column.esm", ["a" => inputs[x]]) for x in 1:columns]
        for compiler in (:native, :interpreter)
            # Native's own run of the assertions at the larger host only: at one
            # column its rates, compared below, are the asserted values.
            if compiler === :interpreter || columns == 3
                results = run_inline_tests(lifted; model_name = "Host", compiler, alg = Tsit5())
                @test length(results) == 4 * 6 * columns
                @test all(r -> r.passed, results)
            end
            rates = _mlo_rates(lifted, compiler)
            for x in 1:columns, v in ("ym", "yf", "yc", "yg"), k in 1:3, s in 1:2
                @test rates["Col.$v[$x,$k,$s]"] === alone[x]["Col.$v[$k,$s]"]
            end
        end
    end

    @testset "literal output in a single-species boundary region" begin
        lifted = load_path(joinpath(dirname(host_path), "region-forms-single-species-host.esm"))
        for compiler in (:native, :interpreter)
            results = run_inline_tests(lifted; model_name = "Host", compiler, alg = Tsit5())
            @test length(results) == 12
            @test all(r -> r.passed, results)
        end
    end

    @testset "region values that do not fit are refused ($name)" for (name, reason) in (
            ("higher-rank", "rank-3 array but the region has 2 non-singleton"),
            ("count-mismatch", "rank-1 array but the region has 2 non-singleton"),
        )
        failure = validate_path(joinpath(dirname(host_path), "region-forms-refused-$name-host.esm"))
        @test any(
            e -> e.error_type == "lift_over_unsupported" && occursin(reason, e.message),
            failure.structural_errors
        )
    end

    # esm-spec §4.7 item 2: `index(E, s…)` at a lifted cell is `E` with that
    # cell's inputs, indexed on `E`'s own axes. Lifted over 1 and 3 columns
    # each fed its own `a` and `b`: each column is the column alone.
    @testset "an index into an expression, $columns column(s)" for columns in (1, 3)
        dir = dirname(host_path)
        lifted = load_path(joinpath(dir, "index-forms-host-$columns.esm"))
        host_vars = JSON3.read(read(joinpath(dir, "index-forms-host-$columns.esm"), String), Dict{String, Any})["models"]["Host"]["variables"]
        alone = [_mlo_column_alone(dir, "index-forms-column.esm", ["a" => host_vars["A"]["default"][x], "b" => host_vars["B"]["default"][x]]) for x in 1:columns]
        for compiler in (:native, :interpreter)
            # Native's own run of the assertions at the larger host only: at one
            # column its rates, compared below, are the asserted values.
            if compiler === :interpreter || columns == 3
                results = run_inline_tests(lifted; model_name = "Host", compiler, alg = Tsit5())
                @test length(results) == 4 * 6 * columns
                @test all(r -> r.passed, results)
            end
            rates = _mlo_rates(lifted, compiler)
            for x in 1:columns, v in ("yp", "ye", "yw", "yq"), k in 1:3, s in 1:2
                @test rates["Col.$v[$x,$k,$s]"] === alone[x]["Col.$v[$k,$s]"]
            end
        end
    end

    @testset "a shifted gather reads the computed array's zero ghost" begin
        dir = dirname(host_path)
        rhs_of(file) = serialize_esm_file(file)["models"]["Col"]["equations"][1]["rhs"]["expr"]
        shifted = load_path(joinpath(dir, "index-shift-host.esm"))
        @test rhs_of(shifted)["op"] == "ifelse"
        for compiler in (:native, :interpreter)
            prob = esm_problem(shifted, (0.0, 1.0); compiler)
            du = similar(prob.u0)
            prob.f!(du, prob.u0, prob.p, 0.0)
            @test [du[prob.var_map["Col.y[1,$k]"]] for k in 1:3] == [0.0, 3.0, 5.0]
        end

        tmp = mktempdir()
        column = JSON3.read(read(joinpath(dir, "index-shift-column.esm"), String), Dict{String, Any})
        rhs = column["models"]["Col"]["equations"][1]["rhs"]
        cp(joinpath(dir, "index-shift-host.esm"), joinpath(tmp, "host.esm"))
        @testset "a full scalar lookup preserves the zero ghost" begin
            lookup_column = deepcopy(column)
            model = lookup_column["models"]["Col"]
            model["variables"]["b"] = Dict("type" => "parameter", "shape" => ["lev"], "default" => [10, 20, 30])
            operands = model["equations"][1]["rhs"]["expr"]["args"][1]["args"]
            operands[2] = Dict("op" => "index", "args" => ["b", "k"])
            write(joinpath(tmp, "index-shift-column.esm"), JSON3.write(lookup_column))
            lifted = load_path(joinpath(tmp, "host.esm"))
            @test rhs_of(lifted)["op"] == "ifelse"
            for compiler in (:native, :interpreter)
                prob = esm_problem(lifted, (0.0, 1.0); compiler)
                du = similar(prob.u0)
                prob.f!(du, prob.u0, prob.p, 0.0)
                @test [du[prob.var_map["Col.y[1,$k]"]] for k in 1:3] == [0.0, 22.0, 34.0]
            end
            operands[2] = Dict("op" => "index", "args" => ["b", 0])
            write(joinpath(tmp, "index-shift-column.esm"), JSON3.write(lookup_column))
            @test rhs_of(load_path(joinpath(tmp, "host.esm")))["op"] == "index"
        end
        @testset "an in-bounds ODE state lookup preserves the $offset zero ghost" for (offset, clamp_op, limit, expected) in
            (("-", "max", 1, [0.0, 12.0, 24.0]), ("+", "min", 3, [24.0, 38.0, 0.0]))
            state_column = deepcopy(column)
            model = state_column["models"]["Col"]
            model["variables"]["y"]["default"] = [10, 20, 30]
            gather = model["equations"][1]["rhs"]["expr"]["args"]
            gather[2] = jop(offset, "k", 1)
            gather[1]["args"][2] = jidx("y", jop(clamp_op, limit, gather[2]))
            write(joinpath(tmp, "index-shift-column.esm"), JSON3.write(state_column))
            lifted = load_path(joinpath(tmp, "host.esm"))
            @test rhs_of(lifted)["op"] == "ifelse"
            for compiler in (:native, :interpreter)
                prob = esm_problem(lifted, (0.0, 1.0); compiler)
                du = similar(prob.u0)
                prob.f!(du, prob.u0, prob.p, 0.0)
                @test [du[prob.var_map["Col.y[1,$k]"]] for k in 1:3] == expected
            end
        end
        rhs["expr"]["args"][2] = "k"
        write(joinpath(tmp, "index-shift-column.esm"), JSON3.write(column))
        direct = rhs_of(load_path(joinpath(tmp, "host.esm")))
        @test direct["op"] == "+"
        @test direct["args"][1]["op"] == "index" && direct["args"][1]["args"][1] == "a"

        @testset "bounds proof uses the inline loop's values" begin
            # Use an observed so the inline output range does not also index the derivative LHS.
            model = column["models"]["Col"]
            model["variables"]["p"] = Dict("type" => "unknown", "shape" => ["lev"])
            model["equations"][1]["rhs"] = "p"
            pushfirst!(model["equations"], Dict("lhs" => "p", "rhs" => rhs))
            for (range, op) in (([0, 2], "ifelse"), ([1, 2, 5], "ifelse"), ([1, 1, 3], "+"))
                rhs["ranges"]["k"] = range
                write(joinpath(tmp, "index-shift-column.esm"), JSON3.write(column))
                @test rhs_of(load_path(joinpath(tmp, "host.esm")))["op"] == op
            end
        end
    end

    @testset "a computed gather aligns reordered operand axes by name" begin
        dir = dirname(host_path)
        tmp = mktempdir()
        column = JSON3.read(read(joinpath(dir, "index-shift-column.esm"), String), Dict{String, Any})
        column["index_sets"] = Dict(axis => Dict("kind" => "interval", "size" => 2) for axis in ("row", "col"))
        model = column["models"]["Col"]
        model["variables"]["a"]["shape"] = ["row", "col"]
        model["variables"]["a"]["default"] = [[1, 2], [3, 4]]
        model["variables"]["b"] = Dict("type" => "parameter", "shape" => ["col", "row"], "default" => [[10, 20], [30, 40]])
        model["variables"]["y"]["shape"] = ["row", "col"]
        rhs = model["equations"][1]["rhs"]
        rhs["output_idx"] = ["i", "j"]
        rhs["ranges"] = Dict("i" => Dict("from" => "row"), "j" => Dict("from" => "col"))
        cp(joinpath(dir, "index-shift-host.esm"), joinpath(tmp, "host.esm"))
        # The lookup is scalar even when its loop is over a different named axis.
        model["variables"]["c"] = Dict("type" => "parameter", "shape" => ["col"], "default" => [100, 200])
        lookup = Dict("op" => "index", "args" => ["c", "i"])
        clamped_lookup = jidx("c", jop("max", 1, jop("-", "i", 1)))
        cases = (
            (["a", "b"], [11.0 32.0; 23.0 44.0]),
            (Any["a", "b", lookup], [111.0 132.0; 223.0 244.0]),
            (Any["a", "b", clamped_lookup], [111.0 132.0; 123.0 144.0]),
        )
        for (operands, expected) in cases
            rhs["expr"] = Dict("op" => "index", "args" => Any[Dict("op" => "+", "args" => operands), "i", "j"])
            write(joinpath(tmp, "index-shift-column.esm"), JSON3.write(column))
            lifted = load_path(joinpath(tmp, "host.esm"))
            for compiler in (:native, :interpreter)
                prob = esm_problem(lifted, (0.0, 1.0); compiler)
                du = similar(prob.u0)
                prob.f!(du, prob.u0, prob.p, 0.0)
                @test [du[prob.var_map["Col.y[1,$i,$j]"]] for i in 1:2, j in 1:2] == expected
            end
        end
    end

    @testset "$name, which the lifted equations cannot express, is refused" for name in
        ("per-cell-only", "reactions", "const", "siblings", "siblings-refused-axes", "siblings-bare-array", "siblings-nested", "siblings-subsystem")
        failure = validate_path(joinpath(dirname(host_path), "$name-host.esm"))
        @test any(e -> e.error_type == "lift_over_unsupported", failure.structural_errors)
    end

    @testset "shared operator operands read a scalar sibling" begin
        call = "Shared.c"
        for _ in 1:30
            call = Dict("op" => "apply_operator", "name" => "dup", "args" => [], "bindings" => Dict("p" => call))
        end
        models = Dict(
            "Reader" => Dict(
                "operators" => Dict("dup" => Dict("params" => ["p"], "body" => Dict("op" => "+", "args" => ["p", "p"]))),
                "variables" => Dict("y" => Dict("type" => "unknown", "shape" => ["x"])),
                "equations" => [Dict("lhs" => "y", "rhs" => call)],
            ),
            "Shared" => Dict("variables" => Dict("c" => Dict("type" => "parameter", "default" => 1))),
        )
        @test EarthSciAST._refuse_sibling_reads(models, Set(["Reader"])) === nothing
    end

    @testset "a sibling that is not lifted is read by name ($compiler)" for compiler in
        (:native, :interpreter)
        unlifted = load_path(joinpath(dirname(host_path), "siblings-unlifted-host.esm"))
        prob = esm_problem(unlifted, (0.0, 1.0); compiler)
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        # F[x,k] prof[k] + c, by hand.
        @test [du[prob.var_map["Reader.y[$x,$k]"]] for x in 1:2, k in 1:3] ==
            [1.5 20.5 300.5; 4.5 50.5 700.5]
    end

    @testset "a nested makearray of another rank is still refused" begin
        failure = validate_path(joinpath(dirname(host_path), "index-forms-refused-nested-rank-host.esm"))
        @test any(e -> e.error_type == "lift_over_unsupported", failure.structural_errors)
    end
end

@testset "dotted location on a lifted sibling" begin
    directory = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "lift_over")
    @test load_path(joinpath(directory, "siblings-location-host.esm")) isa EsmFile
end
