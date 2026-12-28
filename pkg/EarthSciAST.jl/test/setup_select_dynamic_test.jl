# Which array observeds the native build materializes once at setup
# (`_geometry_setup_vars`, tree_walk/setup_select.jl), for candidates that move
# with a state or with `t`, or that read an observed setup cannot evaluate:
#
#   * a join reduction (an `overlap`-gated `faq`) reading an observed that reads
#     the state stays out of setup, as does everything that reads it;
#   * an observed reading a setup table and `t` directly stays out of setup;
#   * a loop index named `t` is not a read of time: a reduction binding it is
#     still a build-once table;
#   * a join reduction reading an array observed that reads a computed scalar
#     observed (never in the setup environment) stays out of setup;
#   * a sum over an observed of a scalar parameter, and an observed that reads a
#     setup table and a scalar parameter, stay out of setup: a call may change
#     the parameter after the build;
#   * a `join` reduction reading a scalar parameter holds the build's value, and
#     `rhs!` refuses another one.

using Test
import SciMLBase: remake
include("testutils.jl")

const _SD = EarthSciAST

_sd_op(o, a...; kw...) = Dict{String, Any}("op" => o, "args" => Any[a...], (String(k) => v for (k, v) in kw)...)
_sd_ix(a, s...) = _sd_op("index", a, s...)
_sd_faq(e, out, ranges; kw...) = Dict{String, Any}(
    "op" => "faq", "args" => Any[], "output_idx" => Any[out...],
    "ranges" => Dict{String, Any}(String(k) => Dict("from" => v) for (k, v) in ranges),
    "expr" => e, (String(k) => v for (k, v) in kw)...
)
_sd_arr(set) = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => [set])
_sd_par(shape...; default = 1.0) = Dict{String, Any}(
    "type" => "parameter", "units" => "1", "default" => default, "shape" => Any[shape...]
)

# A row sum over `y` of P, bound by `k`: a build-once nested parameter reduction.
_sd_rowsum(k) = _sd_faq(_sd_op("*", 2.0, _sd_faq(_sd_ix("P", "i", k), [], (k => "y",); reduce = "+")), ["i"], (:i => "x",))

# An `overlap`-gated reduction over cells `c` for records `r`, whose body nests
# a `faq` (so it is a setup join reduction) and multiplies by `f[c]`.
_sd_join(f) = _sd_faq(
    _sd_op(
        "*", _sd_ix(f, "c"),
        _sd_faq(_sd_ix("Q", "c", "k"), [], (:k => "y",); reduce = "+")
    ),
    ["r"], (:c => "x", :r => "recs");
    reduce = "+",
    join = Any[Dict("overlap" => Dict("src_env" => ["X", "Y"], "tgt_env" => ["Wb", "Sb", "Eb", "Nb"], "eps" => 0.0))]
)

function _sd_setup(equations, variables)
    vars = merge(
        Dict{String, Any}(
            "P" => _sd_par("x", "y"), "Q" => _sd_par("x", "y"),
            "X" => _sd_par("recs"), "Y" => _sd_par("recs"),
            "Wb" => _sd_par("x"), "Sb" => _sd_par("x"), "Eb" => _sd_par("x"), "Nb" => _sd_par("x"),
            "p" => Dict{String, Any}("type" => "parameter", "units" => "1", "default" => 1.0),
            "s" => Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 0.5),
        ), variables
    )
    dlhs = _sd_faq(_sd_op("D", _sd_ix("s", "i"); wrt = "t"), ["i"], (:i => "x",))
    doc = Dict{String, Any}(
        "esm" => "1.2.0",
        "metadata" => Dict("name" => "setup_select_dynamic"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => 3),
            "y" => Dict("kind" => "interval", "size" => 2),
            "recs" => Dict("kind" => "interval", "size" => 2),
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => vars,
                "equations" => Any[
                    equations...,
                    Dict("lhs" => dlhs, "rhs" => _sd_faq(_sd_op("-", _sd_ix("s", "i")), ["i"], (:i => "x",))),
                ],
            )
        ),
    )
    file = _SD.load_string(JSON3.write(doc))
    model = file.models["M"]
    g = _SD._DefGraph(model.equations)
    setup, _, _ = _SD._geometry_setup_vars(
        model, g, Set(["s"]), Set{String}(); index_sets = file.index_sets
    )
    return setup, _SD._dynamic_names(g, Set(["s"]))
end

@testset "setup selection: state, time and blocked reads" begin
    @testset "a join reduction reading a state-dependent observed stays out" begin
        setup, dynamic = _sd_setup(
            Any[
                Dict("lhs" => "C", "rhs" => _sd_rowsum("j")),
                Dict("lhs" => "Ws", "rhs" => _sd_faq(_sd_op("*", 2.0, _sd_ix("s", "i")), ["i"], (:i => "x",))),
                Dict("lhs" => "Nd", "rhs" => _sd_join("Ws")),
                Dict("lhs" => "Nc", "rhs" => _sd_join("C")),
            ],
            Dict("C" => _sd_arr("x"), "Ws" => _sd_arr("x"), "Nd" => _sd_arr("recs"), "Nc" => _sd_arr("recs")),
        )
        @test "Nd" in dynamic
        @test !("Nd" in setup)
        @test !("Ws" in setup)
        # The same gate over a build-once table is still a setup var.
        @test "C" in setup
        @test "Nc" in setup
    end

    @testset "an observed reading a setup table and `t` stays out" begin
        setup, dynamic = _sd_setup(
            Any[
                Dict("lhs" => "C", "rhs" => _sd_rowsum("j")),
                Dict("lhs" => "T", "rhs" => _sd_faq(_sd_op("*", _sd_ix("C", "i"), "t"), ["i"], (:i => "x",))),
                Dict("lhs" => "T2", "rhs" => _sd_faq(_sd_op("+", _sd_ix("T", "i"), _sd_ix("C", "i")), ["i"], (:i => "x",))),
            ],
            Dict("C" => _sd_arr("x"), "T" => _sd_arr("x"), "T2" => _sd_arr("x")),
        )
        @test "C" in setup
        @test "T" in dynamic && "T2" in dynamic
        @test !("T" in setup)
        @test !("T2" in setup)
    end

    @testset "a loop index named `t` is not a read of time" begin
        setup, dynamic = _sd_setup(
            Any[
                Dict("lhs" => "Ct", "rhs" => _sd_rowsum("t")),
                Dict(
                    "lhs" => "Nt", "rhs" => _sd_faq(
                        _sd_op("*", _sd_ix("Wb", "c"), _sd_faq(_sd_ix("Q", "c", "t"), [], (:t => "y",); reduce = "+")),
                        ["r"], (:c => "x", :r => "recs");
                        reduce = "+",
                        join = Any[Dict("overlap" => Dict("src_env" => ["X", "Y"], "tgt_env" => ["Wb", "Sb", "Eb", "Nb"], "eps" => 0.0))]
                    )
                ),
            ],
            Dict("Ct" => _sd_arr("x"), "Nt" => _sd_arr("recs")),
        )
        @test !("Ct" in dynamic) && !("Nt" in dynamic)
        @test "Ct" in setup
        @test "Nt" in setup
    end

    @testset "a join reduction reading a blocked observed stays out" begin
        setup, _ = _sd_setup(
            Any[
                Dict("lhs" => "k", "rhs" => _sd_op("*", 2.0, "p")),
                Dict("lhs" => "R", "rhs" => _sd_faq(_sd_op("*", _sd_ix("Wb", "i"), "k"), ["i"], (:i => "x",))),
                Dict("lhs" => "Nb2", "rhs" => _sd_join("R")),
            ],
            Dict(
                "k" => Dict{String, Any}("type" => "unknown", "units" => "1"),
                "R" => _sd_arr("x"), "Nb2" => _sd_arr("recs"),
            ),
        )
        @test !("R" in setup)
        @test !("Nb2" in setup)
    end
end

# A table filled once holds for every parameter vector a call may bring, so
# nothing that reads a scalar parameter, itself or through other observeds, may
# be one. The values are checked at the parameter's default and at another value,
# of the whole-domain program and of the cell program, against the interpreter.
@testset "a table is filled once only if no scalar parameter reaches it" begin
    # sums[i] = sum_m gain[m] * c[i]^2, a nested reduction of `gain`.
    total(a) = _sd_faq(
        _sd_faq(_sd_op("*", _sd_ix(a, "m"), _sd_op("^", _sd_ix("c", "i"), 2)), [], (:m => "x",); reduce = "+"),
        ["i"], (:i => "x",)
    )
    each(e) = _sd_faq(e, ["i"], (:i => "x",))
    scaled(a) = each(_sd_op("*", "dt", _sd_ix(a, "i")))
    # sums[i] = sum_m c[m] * sum_n (c[m] + c[i]) * e(n), nested two deep.
    deep(e) = each(
        _sd_faq(
            _sd_op("*", _sd_ix("c", "m"), _sd_faq(_sd_op("*", _sd_op("+", _sd_ix("c", "m"), _sd_ix("c", "i")), e), [], (:n => "x",); reduce = "+")),
            [], (:m => "x",); reduce = "+"
        )
    )
    dt = Dict{String, Any}("type" => "parameter", "units" => "1", "default" => 1.0)
    c = Dict{String, Any}("type" => "parameter", "units" => "1", "shape" => ["x"], "default" => [0.5, 1.25, 3.0])
    cases = (
        ("through another observed", ["gain" => scaled("c"), "sums" => total("gain"), "r" => each(_sd_ix("sums", "i"))], String[]),
        (
            "through two observeds",
            ["g0" => scaled("c"), "gain" => each(_sd_op("+", _sd_ix("g0", "i"), 1.0)), "sums" => total("gain"), "r" => each(_sd_ix("sums", "i"))],
            String[],
        ),
        ("beside a table", ["sums" => total("c"), "r" => scaled("sums")], ["sums"]),
        (
            "beside a table, through another observed",
            ["sums" => total("c"), "gain" => scaled("c"), "r" => each(_sd_op("*", _sd_ix("sums", "i"), _sd_ix("gain", "i")))],
            ["sums"],
        ),
        ("nested two deep", ["sums" => deep(_sd_op("*", "dt", _sd_ix("c", "n"))), "r" => each(_sd_ix("sums", "i"))], String[]),
        (
            "nested two deep, through another observed",
            ["gain" => scaled("c"), "sums" => deep(_sd_ix("gain", "n")), "r" => each(_sd_ix("sums", "i"))], String[],
        ),
        ("beside a table nested two deep", ["sums" => deep(_sd_ix("c", "n")), "r" => scaled("sums")], ["sums"]),
    )
    for (what, defs, tables) in cases
        @testset "$what" begin
            variables = merge(
                Dict{String, Any}("dt" => dt, "c" => c), Dict{String, Any}(n => _sd_arr("x") for (n, _) in defs)
            )
            equations = Any[Dict("lhs" => n, "rhs" => e) for (n, e) in defs]
            setup, _ = _sd_setup(equations, variables)
            @test setup == Set(tables)
            doc = Dict{String, Any}(
                "esm" => "2.0.0", "metadata" => Dict("name" => "setup_table_parameter"),
                "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => 3)),
                "models" => Dict(
                    "M" => Dict(
                        "variables" => merge(
                            variables,
                            Dict("u" => Dict("type" => "unknown", "units" => "1", "shape" => ["x"], "default" => 1.0))
                        ),
                        "equations" => [
                            equations;
                            Dict(
                                "lhs" => each(_sd_op("D", _sd_ix("u", "i"); wrt = "t")),
                                "rhs" => each(_sd_op("*", _sd_ix("r", "i"), _sd_ix("u", "i")))
                            )
                        ]
                    )
                )
            )
            insp = BuildInspection()
            prob = esm_problem(doc, (0.0, 1.0); compiler = :native, inspect = insp)
            @test haskey(insp.setup_arrays, "M.sums")
            @test parameter_classes(prob)["M.dt"] === :numeric
            native = rhs_program(prob)
            interpreter = rhs_program(esm_problem(doc, (0.0, 1.0); compiler = :interpreter))
            u = [0.75, 1.5, 0.3]
            function du(prog, p, cells...)
                at = isempty(cells) ? prog : cell_program(prog, ["x"]; chunk = 2)
                out = fill(NaN, 3)
                return rhs!(out, at, rhs_workspace(at), u, Float64[], [p], 0.0, default_forcing_set(prog), cells...)
            end
            for p in (1.0, 2.5)
                expected = du(interpreter, p)
                @test du(native, p) ≈ expected rtol = 1.0e-14
                @test du(native, p, Int32[3 1 2]) == du(native, p)
            end
            @test !(du(interpreter, 1.0) ≈ du(interpreter, 2.5))
        end
    end
end

# No right-hand-side tier takes a reduction gated by a `join`, so the build fills
# it with its own value of every parameter it reads. Another value of one is
# refused by name, in both compilers. A parameter only the initial state reads is
# free: it moves the initial state, not the right-hand side.
@testset "another value of a parameter the program holds is refused" begin
    fixed(shape, v) = Dict{String, Any}("type" => "parameter", "units" => "1", "shape" => shape, "default" => v)
    each(e, set) = _sd_faq(e, ["i"], (:i => set,))
    scalar(v) = Dict{String, Any}("type" => "parameter", "units" => "1", "default" => v)
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "setup_join_parameter"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => 3), "y" => Dict("kind" => "interval", "size" => 2),
            "recs" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "dt" => scalar(1.0), "k" => scalar(3.0), "start" => scalar(0.5),
                    "c" => fixed(["x"], [0.5, 1.25, 3.0]), "Q" => fixed(["x", "y"], [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]),
                    "X" => fixed(["recs"], [0.5, 2.5]), "Y" => fixed(["recs"], [0.5, 0.5]),
                    "Wb" => fixed(["x"], [0.0, 1.0, 2.0]), "Eb" => fixed(["x"], [1.0, 2.0, 3.0]),
                    "Sb" => fixed(["x"], [0.0, 0.0, 0.0]), "Nb" => fixed(["x"], [1.0, 1.0, 1.0]),
                    "f" => _sd_arr("x"), "A" => _sd_arr("recs"), "r" => _sd_arr("recs"),
                    "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["recs"])
                ),
                "equations" => [
                    Dict("lhs" => "f", "rhs" => each(_sd_op("*", "dt", _sd_ix("c", "i")), "x")),
                    Dict("lhs" => "A", "rhs" => _sd_join("f")),
                    Dict("lhs" => "r", "rhs" => each(_sd_op("*", "k", _sd_ix("A", "i")), "recs")),
                    Dict("lhs" => _sd_op("ic", "u"), "rhs" => "start"),
                    Dict(
                        "lhs" => each(_sd_op("D", _sd_ix("u", "i"); wrt = "t"), "recs"),
                        "rhs" => each(_sd_op("*", _sd_ix("r", "i"), _sd_ix("u", "i")), "recs")
                    ),
                ]
            )
        )
    )
    for compiler in (:native, :interpreter)
        insp = BuildInspection()
        prob = esm_problem(doc, (0.0, 1.0); compiler, inspect = insp)
        # The record has `r` at the build's `k`, though the right-hand side
        # computes it from each call's, as an output read at a state does.
        @test insp.setup_arrays["M.A"] == [0.5 * 3.0, 3.0 * 11.0]
        @test insp.setup_arrays["M.r"] == 3.0 .* insp.setup_arrays["M.A"]
        @test !haskey(insp.const_arrays, "M.r")
        moved = remake(prob; p = Dict("M.k" => 6.0))
        read(q) = observed_field(q, "M.r"; u = q.u0, t = 0.0)
        @test read(prob) == insp.setup_arrays["M.r"] && read(moved) == 2 .* read(prob)
        # A record says which value it was filled at. Another value given to a
        # build is another record's, and this one refuses a second build.
        @test insp.params["M.k"] == 3.0
        doubled = BuildInspection()
        esm_problem(doc, (0.0, 1.0); compiler, p = Dict("M.k" => 6.0), inspect = doubled)
        @test doubled.params["M.k"] == 6.0
        @test doubled.setup_arrays["M.r"] == 2 .* insp.setup_arrays["M.r"]
        @test_throws ArgumentError esm_problem(doc, (0.0, 1.0); compiler, p = Dict("M.k" => 6.0), inspect = insp)
        classes = parameter_classes(prob)
        @test classes["M.dt"] === :structural && classes["M.start"] === :structural && classes["M.k"] === :numeric
        prog = rhs_program(prob)
        at = Dict(s.name => i for (i, s) in enumerate(parameters(prog)))
        fs = default_forcing_set(prog)
        function du(; cells = false, kw...)
            p = Float64[s.default for s in parameters(prog)]
            for (n, v) in kw
                p[at["M.$n"]] = v
            end
            out = zeros(2)
            cells || return rhs!(out, prog, rhs_workspace(prog), [1.0, 1.0], Float64[], p, 0.0, fs)
            cp = cell_program(prog, ["recs"]; chunk = 2)
            return rhs!(out, cp, rhs_workspace(cp), [1.0, 1.0], Float64[], p, 0.0, fs, Int32[1 2])
        end
        @test du() == 3.0 .* [0.5 * 3.0, 3.0 * 11.0]
        @test du(; k = 6.0, start = 2.0) == 2 .* du()
        @test_throws r"'M.dt' the value 2.0, but this program was built with 1.0" du(; dt = 2.0)
        @test_throws "'M.dt'" du(; dt = NaN)
        changed = merge(prob.p, (; var"M.dt" = 2.0))
        @test_throws "'M.dt'" rhs!(zeros(2), prog, rhs_workspace(prog), [1.0, 1.0], Float64[], changed, 0.0, fs)
        if compiler === :native
            @test du(; cells = true) == du()
            @test_throws "'M.dt'" du(; cells = true, dt = 2.0)
            # Nor may cells of one call differ in it; they may in the others.
            @test_throws "'M.dt', but the build read its value" cell_program(prog, ["recs"]; inputs = ["M.dt"])
            cp = cell_program(prog, ["recs"]; chunk = 2, inputs = ["M.k"])
            p = Float64[s.name == "M.k" ? NaN : s.default for s in parameters(prog)]
            own = rhs!(zeros(2), cp, rhs_workspace(cp), [1.0, 1.0], Float64[], p, 0.0, fs, Int32[1 2]; inputs = [3.0 6.0])
            @test own == du() .* [1.0, 2.0]
        end
        again = rhs_program(esm_problem(doc, (0.0, 1.0); compiler, p = Dict("M.dt" => 2.0)))
        p = Float64[s.name == "M.dt" ? 2.0 : s.default for s in parameters(again)]
        @test rhs!(zeros(2), again, rhs_workspace(again), [1.0, 1.0], Float64[], p, 0.0, default_forcing_set(again)) == 2 .* du()
    end
end

# `D(n_pairs)` is the size of a derived index set: the pairs of cells that share
# a bin of width `dx`, found when the program is built.
@testset "another value of a parameter that sized a derived index set is refused" begin
    fixture = joinpath(
        @__DIR__, "..", "..", "..", "tests", "conformance", "value_invention_geometry",
        "fixtures", "bin_skolem_count_ode.esm"
    )
    for compiler in (:native, :interpreter), (built, other, pairs) in ((1.0, 2.0, 5.0), (2.0, 1.0, 9.0))
        prob = esm_problem(fixture, (0.0, 1.0); compiler, p = Dict("BinSkolemCountODE.dx" => built))
        prog = rhs_program(prob)
        ws, fs = rhs_workspace(prog), default_forcing_set(prog)
        p = Float64[s.name == "BinSkolemCountODE.dx" ? built : s.default for s in parameters(prog)]
        @test rhs!(zeros(1), prog, ws, [0.0], Float64[], p, 0.0, fs) == [pairs]
        p[findfirst(s -> s.name == "BinSkolemCountODE.dx", parameters(prog))] = other
        @test_throws "'BinSkolemCountODE.dx' the value $other, but this program was built with $built" rhs!(
            zeros(1), prog, ws, [0.0], Float64[], p, 0.0, fs
        )
    end
end
