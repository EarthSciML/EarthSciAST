using Test
using EarthSciAST
using EarthSciAST: serialize_esm_file, expand_document
using JSON3

# esm-spec §4.7 item 3: a mounted component lifted with `lift_over` denotes
# the lift of its definition references' expansions. The lift keeps each
# reference as a reference (a definition that reads a column gets a lifted
# twin taking the cell), so the lifted document keeps the definition graph,
# and it must denote exactly what lifting the expansion denotes.

const _LIFTREF_COLUMN = Dict{String, Any}(
    "esm" => "2.4.0",
    "metadata" => Dict("name" => "lift_ref_column"),
    "metaparameters" => Dict("NLEV" => Dict("type" => "integer", "default" => 3)),
    "index_sets" => Dict("lev" => Dict("kind" => "interval", "size" => "NLEV")),
    "models" => Dict(
        "Col" => Dict(
            "operators" => Dict(
                # A value-only definition: called as it stands.
                "face" => Dict(
                    "params" => ["a", "b"],
                    "body" => Dict("op" => "*", "args" => [0.5, Dict("op" => "+", "args" => ["a", "b"])])
                ),
                # An array-valued body with array parameters and a free read
                # of `dz`, read positionally where it is used.
                "flux" => Dict(
                    "params" => ["q", "W"],
                    "body" => Dict(
                        "op" => "makearray", "args" => [],
                        "regions" => [[[1, 1]], [[2, "NLEV"]]],
                        "values" => [
                            Dict(
                                "op" => "faq", "args" => [], "output_idx" => ["k"], "ranges" => Dict("k" => [1, 1]),
                                "expr" => Dict(
                                    "op" => "/", "args" => [
                                        Dict(
                                            "op" => "*", "args" => [
                                                Dict("op" => "index", "args" => ["q", "k"]),
                                                Dict("op" => "index", "args" => ["W", "k"]),
                                            ]
                                        ),
                                        Dict("op" => "index", "args" => ["dz", "k"]),
                                    ]
                                )
                            ),
                            Dict(
                                "op" => "faq", "args" => [], "output_idx" => ["k"], "ranges" => Dict("k" => [2, "NLEV"]),
                                "expr" => Dict(
                                    "op" => "/", "args" => [
                                        Dict(
                                            "op" => "*", "args" => [
                                                Dict(
                                                    "op" => "apply_operator", "args" => [], "name" => "face",
                                                    "bindings" => Dict(
                                                        "a" => Dict("op" => "index", "args" => ["q", "k"]),
                                                        "b" => Dict("op" => "index", "args" => ["q", Dict("op" => "-", "args" => ["k", 1])]),
                                                    )
                                                ),
                                                Dict("op" => "index", "args" => ["W", "k"]),
                                            ]
                                        ),
                                        Dict("op" => "index", "args" => ["dz", "k"]),
                                    ]
                                )
                            ),
                        ]
                    )
                ),
                # An array-valued body read through `index` by another body.
                "fall" => Dict(
                    "params" => ["W"],
                    "body" => Dict(
                        "op" => "faq", "args" => ["W"], "output_idx" => ["j"], "ranges" => Dict("j" => [1, "NLEV"]),
                        "expr" => Dict(
                            "op" => "+", "args" => [
                                Dict("op" => "*", "args" => [2.0, Dict("op" => "index", "args" => ["W", "j"])]),
                                Dict("op" => "index", "args" => ["dz", "j"]),
                            ]
                        )
                    )
                ),
                # Reads its caller's loop `kn` by free name (dynamic scope).
                "above" => Dict(
                    "params" => ["f"],
                    "body" => Dict("op" => "index", "args" => ["f", Dict("op" => "min", "args" => ["kn", "NLEV"])])
                ),
                "spacing" => Dict(
                    "params" => ["zc"],
                    "body" => Dict(
                        "op" => "makearray", "args" => [],
                        "regions" => [[[1, 1]], [[2, "NLEV"]]],
                        "values" => [
                            0.0,
                            Dict(
                                "op" => "faq", "args" => [], "output_idx" => ["kn"], "ranges" => Dict("kn" => [2, "NLEV"]),
                                "expr" => Dict(
                                    "op" => "-", "args" => [
                                        Dict("op" => "apply_operator", "args" => [], "name" => "above", "bindings" => Dict("f" => "zc")),
                                        Dict("op" => "index", "args" => ["zc", Dict("op" => "-", "args" => ["kn", 1])]),
                                    ]
                                )
                            ),
                        ]
                    )
                ),
                # An array body whose element is a filtered max-plus scan:
                # read in a call through `index` (an array `faq` inside a body).
                "scan" => Dict(
                    "params" => ["W"],
                    "body" => Dict(
                        "op" => "faq", "args" => ["W"], "output_idx" => ["j"], "ranges" => Dict("j" => [1, "NLEV"]),
                        "expr" => Dict(
                            "op" => "index", "args" => [
                                Dict(
                                    "op" => "faq", "args" => ["W"], "output_idx" => ["k"], "semiring" => "max_sum",
                                    "ranges" => Dict("k" => [1, "NLEV"], "i" => [1, "NLEV"]),
                                    "filter" => Dict("op" => ">=", "args" => ["i", "k"]),
                                    "expr" => Dict("op" => "*", "args" => [-1.0, Dict("op" => "index", "args" => ["W", "i"])])
                                ),
                                "j",
                            ]
                        )
                    )
                ),
                # An array body that also reduces (a contracted range).
                "cum" => Dict(
                    "params" => ["q"],
                    "body" => Dict(
                        "op" => "faq", "args" => ["q"], "output_idx" => ["j"], "reduce" => "+",
                        "ranges" => Dict("j" => [1, "NLEV"], "m" => [1, "NLEV"]),
                        "expr" => Dict(
                            "op" => "*", "args" => [
                                Dict("op" => "index", "args" => ["q", "m"]),
                                Dict("op" => "ifelse", "args" => [Dict("op" => "<=", "args" => ["m", "j"]), 1.0, 0.0]),
                            ]
                        )
                    )
                ),
                "both" => Dict(
                    "params" => ["W", "q", "n"],
                    "body" => Dict(
                        "op" => "+", "args" => [
                            Dict("op" => "index", "args" => [Dict("op" => "apply_operator", "args" => [], "name" => "scan", "bindings" => Dict("W" => "W")), "n"]),
                            Dict("op" => "index", "args" => [Dict("op" => "apply_operator", "args" => [], "name" => "cum", "bindings" => Dict("q" => "q")), "n"]),
                        ]
                    )
                ),
                "arrive" => Dict(
                    "params" => ["W", "m"],
                    "body" => Dict(
                        "op" => "+", "args" => [
                            Dict(
                                "op" => "index", "args" => [
                                    Dict("op" => "apply_operator", "args" => [], "name" => "fall", "bindings" => Dict("W" => "W")),
                                    "m",
                                ]
                            ),
                            "T0",
                        ]
                    )
                ),
            ),
            "variables" => Dict(
                "q" => Dict("type" => "parameter", "units" => "1", "shape" => ["lev"], "default" => 1.0),
                "W" => Dict("type" => "parameter", "units" => "1", "shape" => ["lev"], "default" => 1.0),
                "dz" => Dict("type" => "parameter", "units" => "1", "shape" => ["lev"], "default" => 1.0),
                "rho" => Dict("type" => "parameter", "units" => "1", "shape" => ["lev"], "default" => 1.0),
                "T0" => Dict("type" => "parameter", "units" => "1", "default" => 0.25),
                "tq" => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"]),
                "v" => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"]),
                "h" => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"]),
                "sp" => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"]),
                "sc" => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"]),
            ),
            "equations" => [
                Dict(
                    "lhs" => "tq", "rhs" => Dict(
                        "op" => "/", "args" => [
                            Dict(
                                "op" => "-", "args" => [
                                    Dict("op" => "apply_operator", "args" => [], "name" => "flux", "bindings" => Dict("q" => "q", "W" => "W")),
                                ]
                            ),
                            "rho",
                        ]
                    )
                ),
                Dict(
                    "lhs" => "v", "rhs" => Dict(
                        "op" => "faq", "args" => [], "output_idx" => ["k"], "ranges" => Dict("k" => Dict("from" => "lev")),
                        "expr" => Dict("op" => "apply_operator", "args" => [], "name" => "arrive", "bindings" => Dict("W" => "W", "m" => "k"))
                    )
                ),
                Dict(
                    "lhs" => "sp", "rhs" => Dict(
                        "op" => "*", "args" => [2.0, Dict("op" => "apply_operator", "args" => [], "name" => "spacing", "bindings" => Dict("zc" => "q"))]
                    )
                ),
                Dict(
                    "lhs" => "sc", "rhs" => Dict(
                        "op" => "faq", "args" => [], "output_idx" => ["k"], "ranges" => Dict("k" => Dict("from" => "lev")),
                        "expr" => Dict("op" => "apply_operator", "args" => [], "name" => "both", "bindings" => Dict("W" => "W", "q" => "q", "n" => "k"))
                    )
                ),
                # §9.6.11: applied elementwise.
                Dict("lhs" => "h", "rhs" => Dict("op" => "apply_operator", "args" => [], "name" => "face", "bindings" => Dict("a" => "q", "b" => "W"))),
            ],
        )
    ),
)

function _liftref_host(column_file)
    vals(f) = [[f(i, k) for k in 1:3] for i in 1:2]
    return Dict{String, Any}(
        "esm" => "2.4.0",
        "metadata" => Dict("name" => "lift_ref_host"),
        "metaparameters" => Dict("NX" => Dict("type" => "integer", "default" => 2), "NLEV" => Dict("type" => "integer", "default" => 3)),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => "NX"), "lev" => Dict("kind" => "interval", "size" => "NLEV")),
        "models" => Dict(
            "Col" => Dict("ref" => column_file, "bindings" => Dict("NLEV" => "NLEV"), "lift_over" => ["x"]),
            "Host" => Dict(
                "variables" => Dict(
                    "Q" => Dict("type" => "parameter", "units" => "1", "shape" => ["x", "lev"], "default" => vals((i, k) -> 0.5 * i + k^2)),
                    "WW" => Dict("type" => "parameter", "units" => "1", "shape" => ["x", "lev"], "default" => vals((i, k) -> -(1.0 + 0.3 * k * i))),
                    "DZ" => Dict("type" => "parameter", "units" => "1", "shape" => ["x", "lev"], "default" => vals((i, k) -> 100.0 + 7.0 * k + i)),
                    "R" => Dict("type" => "parameter", "units" => "1", "shape" => ["x", "lev"], "default" => vals((i, k) -> 1.2 - 0.1 * k + 0.05 * i)),
                    "St" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "lev"], "default" => 0.0),
                    "Sv" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "lev"], "default" => 0.0),
                    "Sh" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "lev"], "default" => 0.0),
                    "Ss" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "lev"], "default" => 0.0),
                    "Sc" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "lev"], "default" => 0.0),
                ),
                "equations" => [
                    Dict("lhs" => Dict("op" => "D", "args" => ["St"], "wrt" => "t"), "rhs" => "Col.tq"),
                    Dict("lhs" => Dict("op" => "D", "args" => ["Sv"], "wrt" => "t"), "rhs" => "Col.v"),
                    Dict("lhs" => Dict("op" => "D", "args" => ["Sh"], "wrt" => "t"), "rhs" => "Col.h"),
                    Dict("lhs" => Dict("op" => "D", "args" => ["Ss"], "wrt" => "t"), "rhs" => "Col.sp"),
                    Dict("lhs" => Dict("op" => "D", "args" => ["Sc"], "wrt" => "t"), "rhs" => "Col.sc"),
                ],
            ),
        ),
        "coupling" => [
            Dict("type" => "variable_map", "from" => "Host.Q", "to" => "Col.q", "transform" => "param_to_var"),
            Dict("type" => "variable_map", "from" => "Host.WW", "to" => "Col.W", "transform" => "param_to_var"),
            Dict("type" => "variable_map", "from" => "Host.DZ", "to" => "Col.dz", "transform" => "param_to_var"),
            Dict("type" => "variable_map", "from" => "Host.R", "to" => "Col.rho", "transform" => "param_to_var"),
        ],
    )
end

function _liftref_rates(doc, compiler)
    prob = esm_problem(doc, (0.0, 1.0); compiler)
    du = similar(prob.u0)
    prob.f!(du, prob.u0, prob.p, 0.0)
    return du
end

# Counts of `apply_operator` nodes under `x`.
_liftref_calls(x) = x isa AbstractDict ? (get(x, "op", nothing) == "apply_operator") + sum(_liftref_calls, values(x); init = 0) :
    x isa AbstractVector ? sum(_liftref_calls, x; init = 0) : 0

@testset "lift_over keeps definition references (esm-spec §4.7, §9.6.4)" begin
    mktempdir() do dir
        write(joinpath(dir, "column.esm"), JSON3.write(_LIFTREF_COLUMN))
        write(joinpath(dir, "expanded-column.esm"), JSON3.write(expand_document(_LIFTREF_COLUMN)))
        write(joinpath(dir, "host.esm"), JSON3.write(_liftref_host("column.esm")))
        write(joinpath(dir, "expanded-host.esm"), JSON3.write(_liftref_host("expanded-column.esm")))
        kept = load_path(joinpath(dir, "host.esm"))
        expanded = load_path(joinpath(dir, "expanded-host.esm"))

        col = serialize_esm_file(kept)["models"]["Col"]
        ops = col["operators"]
        # Each definition that reads a column has a lifted twin; `face`,
        # which reads only its arguments, is called as it stands.
        @test haskey(ops, "flux__lift")
        @test haskey(ops, "arrive__lift")
        # `fall`, an array read by element in `arrive`'s twin with arguments
        # that do not depend on the element, is a column parameter of that
        # twin, bound at the equation to `fall` lifted over every column.
        @test haskey(ops, "fall__liftall")
        @test any(p -> startswith(string(p), "__col"), ops["arrive__lift"]["params"])
        @test !any(k -> startswith(k, "face__"), keys(ops))
        # `above` reads `spacing`'s loop `kn` by its free name: its call in
        # `spacing`'s twin passes the loop explicitly.
        @test haskey(ops, "spacing__lift")
        @test any(k -> startswith(k, "above__close"), keys(ops))
        # `both`'s twin reads elements of the column twins of `scan` (a
        # filtered max-plus scan) and `cum` (an array body that reduces).
        @test haskey(ops, "both__lift")
        # The same for `scan` and `cum`, and for the array `scan` writes in
        # its body and reads by element (a definition of its own, `__arr`).
        @test haskey(ops, "scan__liftall")
        @test haskey(ops, "cum__liftall")
        @test haskey(ops, "__arr__liftall")
        eqs = Dict(string(eq["lhs"]) => eq["rhs"] for eq in col["equations"] if eq["lhs"] isa AbstractString)
        @test _liftref_calls(eqs["tq"]) == 1
        @test _liftref_calls(eqs["v"]) == 2   # `arrive`'s twin, and the column it is passed
        @test _liftref_calls(eqs["h"]) == 1
        # The twin of `flux` still calls `face`; `arrive`'s twin reads its
        # column parameter.
        @test _liftref_calls(ops["flux__lift"]["body"]) == 1
        @test _liftref_calls(ops["arrive__lift"]["body"]) == 0
        @test _liftref_calls(serialize_esm_file(expanded)["models"]["Col"]) == 0

        for compiler in (:native, :interpreter)
            @testset "$compiler" begin
                a = _liftref_rates(kept, compiler)
                b = _liftref_rates(expanded, compiler)
                @test length(a) == 30
                @test all(isfinite, a)
                @test a == b
            end
        end
        # The emitted lifted document round-trips.
        emitted = serialize_esm_file(kept)
        @test serialize_esm_file(load_string(JSON3.write(emitted))) == emitted
    end
end

_liftref_op(op, args...) = Dict{String, Any}("op" => op, "args" => Any[args...])
_liftref_call(name; bindings...) = merge(
    _liftref_op("apply_operator"), Dict("name" => name, "bindings" => Dict(string(k) => v for (k, v) in bindings))
)
_liftref_faq(expr) = merge(
    _liftref_op("faq"), Dict("output_idx" => ["k"], "ranges" => Dict("k" => Dict("from" => "lev")), "expr" => expr)
)

function _liftref_mount(
        operators, variables, equations;
        index_sets = Dict("lev" => Dict("kind" => "interval", "size" => 3))
    )
    column = Dict(
        "esm" => "2.4.0", "metadata" => Dict("name" => "Column"),
        "index_sets" => index_sets,
        "models" => Dict("Col" => Dict("operators" => operators, "variables" => variables, "equations" => equations))
    )
    host = Dict(
        "esm" => "2.4.0", "metadata" => Dict("name" => "Host"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => 2)),
        "models" => Dict("Col" => Dict("ref" => "column.esm", "lift_over" => ["x"]))
    )
    return mktempdir() do dir
        write(joinpath(dir, "column.esm"), JSON3.write(column))
        write(joinpath(dir, "host.esm"), JSON3.write(host))
        load_path(joinpath(dir, "host.esm"))
    end
end

@testset "lifted operator gathers use the caller's state storage (clamped = $clamped)" for clamped in (false, true)
    shifted = _liftref_op("-", "s", 1)
    subscript = clamped ? _liftref_op("max", 1, shifted) : 1
    body = _liftref_op("index", _liftref_op("+", "a", _liftref_op("index", "y", subscript)), shifted)
    operators = Dict("shifted" => Dict("params" => ["s"], "body" => body))
    variables = Dict(
        "a" => Dict("type" => "parameter", "shape" => ["lev"], "default" => [2, 4, 8]),
        "y" => Dict("type" => "unknown", "shape" => ["lev"], "default" => [10, 20, 30])
    )
    rate = Dict(
        "lhs" => Dict("op" => "D", "args" => ["y"], "wrt" => "t"),
        "rhs" => _liftref_faq(_liftref_call("shifted"; s = "k"))
    )
    doc = _liftref_mount(operators, variables, [rate])
    for compiler in (:native, :interpreter)
        prob = esm_problem(doc, (0.0, 1.0); compiler)
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        last_rate = clamped ? 24 : 14
        @test [du[prob.var_map["Col.y[$x,$k]"]] for x in 1:2, k in 1:3] == [0 12 last_rate; 0 12 last_rate]
    end

    variables["z"] = Dict("type" => "unknown", "shape" => ["lev"], "default" => 0)
    init = Dict("lhs" => _liftref_op("ic", "z"), "rhs" => _liftref_call("shifted"; s = 2))
    model = serialize_esm_file(_liftref_mount(operators, variables, [init, rate]))["models"]["Col"]
    init_call, rate_call = (eq["rhs"]["expr"] for eq in model["equations"])
    @test model["operators"][init_call["name"]]["body"]["op"] == "index"
    @test model["operators"][rate_call["name"]]["body"]["op"] == "ifelse"

    if clamped
        # Both calls use live state storage. Only the first has a proven subscript.
        other_rate = Dict(
            "lhs" => Dict("op" => "D", "args" => ["z"], "wrt" => "t"),
            "rhs" => _liftref_faq(_liftref_call("shifted"; s = 5))
        )
        model = serialize_esm_file(_liftref_mount(operators, variables, [rate, other_rate]))["models"]["Col"]
        rate_call, other_call = (eq["rhs"]["expr"] for eq in model["equations"])
        @test model["operators"][rate_call["name"]]["body"]["op"] == "ifelse"
        @test model["operators"][other_call["name"]]["body"]["op"] == "index"
    end
end

@testset "lifted calls respect indexed definitions and caller scope" begin
    q = Dict("type" => "parameter", "shape" => ["lev"], "default" => [10.0, 20.0, 30.0])
    state = Dict("type" => "unknown", "shape" => ["lev"], "default" => 0.0)
    rate = Dict("op" => "D", "args" => ["u"], "wrt" => "t")
    @testset "indexed definition with a referenced FAQ" begin
        doc = _liftref_mount(
            Dict("profile" => Dict("params" => [], "body" => _liftref_faq(_liftref_op("index", "q", "k")))),
            Dict("q" => q, "out" => Dict("type" => "unknown"), "u" => state),
            [
                Dict("lhs" => _liftref_op("index", "out", "k"), "rhs" => _liftref_call("profile")),
                Dict("lhs" => rate, "rhs" => "out"),
            ]
        )
        rhs = first(serialize_esm_file(doc)["models"]["Col"]["equations"])["rhs"]
        @test rhs["ranges"]["k"] == Dict("from" => "lev")
        @test _liftref_calls(rhs) == 1
        @test _liftref_rates(doc, :native) == repeat([10, 20, 30]; inner = 2)
    end
    @testset "indexed definition with a joined FAQ (shadowed = $shadowed)" for shadowed in (false, true)
        axes = Dict(axis => Dict("kind" => "interval", "size" => 3) for axis in ("row", "col"))
        reduction = merge(
            _liftref_op("faq", "u"), Dict(
                "output_idx" => [], "ranges" => Dict("i" => [1, 2]),
                "expr" => _liftref_op("*", "i", _liftref_op("index", "u", "i", "j")),
            )
        )
        clause = Dict{String, Any}("on" => [["i", "j"]])
        shadowed && (clause["syms"] = ["i", "j"])
        profile = merge(
            _liftref_op("faq"), Dict(
                "output_idx" => ["i", "j"],
                "ranges" => Dict("i" => Dict("from" => "row"), "j" => Dict("from" => "col")),
                "join" => [clause], "expr" => (shadowed ? reduction : 1.0),
            )
        )
        doc = _liftref_mount(
            Dict("profile" => Dict("params" => [], "body" => profile)),
            Dict("out" => Dict("type" => "unknown"), "u" => merge(state, Dict("shape" => ["row", "col"], "default" => 1.0))),
            [
                Dict("lhs" => _liftref_op("index", "out", "i", "j"), "rhs" => _liftref_call("profile")),
                Dict("lhs" => rate, "rhs" => "out"),
            ]; index_sets = axes
        )
        if shadowed
            rhs = first(serialize_esm_file(doc)["models"]["Col"]["equations"])["rhs"]
            keys = rhs["output_idx"][2:end]
            @test first(keys) != "i"
            @test only(rhs["join"]) == Dict("on" => [keys], "syms" => keys)
        end
        expected = shadowed ? 3.0 : 1.0
        @test reshape(_liftref_rates(doc, :native), 2, 3, 3) ==
            [expected * (i == j) for x in 1:2, i in 1:3, j in 1:3]
    end
    @testset "many lifted array parameters and one scalar" begin
        arrays = ["a$i" for i in 1:64]
        reads = [_liftref_op("index", a, "pos") for a in arrays]
        op = Dict("params" => [arrays; "pos"], "body" => _liftref_op("+", reads...))
        bindings = Dict(Symbol(a) => "q" for a in arrays)
        doc = _liftref_mount(
            Dict("total" => op),
            Dict("q" => q, "u" => Dict("type" => "unknown", "default" => 0.0)),
            [Dict("lhs" => rate, "rhs" => _liftref_call("total"; bindings..., pos = 2))]
        )
        @test _liftref_rates(doc, :native) == fill(20 * length(arrays), 2)
    end
    @testset "index into an array alias" begin
        doc = _liftref_mount(
            Dict("alias" => Dict("params" => ["a"], "body" => "a")),
            Dict("q" => q, "u" => Dict("type" => "unknown", "default" => 0.0)),
            [Dict("lhs" => rate, "rhs" => _liftref_op("index", _liftref_call("alias"; a = "q"), 1))]
        )
        @test _liftref_rates(doc, :native) == [10, 10]
    end
    @testset "free name at calls with and without a shadowing loop" begin
        doc = _liftref_mount(
            Dict("level" => Dict("params" => [], "body" => _liftref_op("+", "k", _liftref_op("index", "q", 1)))),
            Dict(
                "q" => q, "k" => Dict("type" => "parameter", "default" => 10.0),
                "other" => Dict("type" => "unknown"), "u" => state
            ),
            [
                Dict("lhs" => "other", "rhs" => _liftref_call("level")),
                Dict("lhs" => rate, "rhs" => _liftref_faq(_liftref_op("+", _liftref_call("level"), "other"))),
            ]
        )
        @test _liftref_rates(doc, :native) == repeat([31, 32, 33]; inner = 2)
    end
    @testset "closing a caller loop preserves a nested reduction index" begin
        reduction = merge(
            _liftref_op("faq"), Dict("output_idx" => [], "ranges" => Dict("k" => [1, 2]), "reduce" => "+", "expr" => "k")
        )
        doc = _liftref_mount(
            Dict("helper" => Dict("params" => [], "body" => _liftref_op("+", "k", reduction))),
            Dict("k" => q, "u" => state),
            [Dict("lhs" => rate, "rhs" => _liftref_faq(_liftref_call("helper")))]
        )
        @test _liftref_rates(doc, :native) == repeat([4, 5, 6]; inner = 2)
    end
    @testset "element positions of offset and strided profiles" begin
        for (bounds, coordinate) in (([0, 2], _liftref_op("+", "j", 1)), ([1, 2, 5], _liftref_op("/", _liftref_op("+", "j", 1), 2)))
            profile = merge(
                _liftref_op("faq", "a"), Dict(
                    "output_idx" => ["j"], "ranges" => Dict("j" => bounds),
                    "expr" => _liftref_op("index", "a", coordinate),
                )
            )
            doc = _liftref_mount(
                Dict(
                    "profile" => Dict("params" => ["a"], "body" => profile),
                    "sample" => Dict(
                        "params" => ["a", "pos"],
                        "body" => _liftref_op("index", _liftref_call("profile"; a = "a"), "pos")
                    ),
                ),
                Dict("q" => q, "u" => state),
                [Dict("lhs" => rate, "rhs" => _liftref_faq(_liftref_call("sample"; a = "q", pos = "k")))]
            )
            @test _liftref_rates(doc, :native) == repeat([10, 20, 30]; inner = 2)
        end
    end
    @testset "a strided read at a loop index stays affine" begin
        rounded(x) = EarthSciAST._rounded_subscript(x; integer_compatible = true)
        k = EarthSciAST.VarExpr("k")
        sub = EarthSciAST._faq_coordinate(Dict("j" => [1, 2, 5]), "j", k; normalize_stride = true)
        @test EarthSciAST._rounded_operand(sub.args[2].args[1].args[1]) == k
        rc = EarthSciAST._ResolveCtx(Dict{String, Tuple{Vector{Int}, Vector{Int}}}(), Dict{String, Int}())
        # Bound: `k` is an integer loop index, so the rounding is dropped.
        @test EarthSciAST._expr_equal(
            EarthSciAST._unround_bound_subscript(sub, EarthSciAST._derive(rc; bound = Set(["k"]))),
            EarthSciAST._faq_coordinate(Dict("j" => [1, 2, 5]), "j", k)
        )
        # Free: `k` may be fractional, so it is still rounded.
        @test EarthSciAST._unround_bound_subscript(sub, rc) === sub
        @test EarthSciAST._unround_bound_subscript(rounded(EarthSciAST.IntExpr(3)), rc) == EarthSciAST.IntExpr(3)
    end
    @testset "a column profile reads its caller's shadowing loop" begin
        profile = _liftref_faq(1)
        profile["output_idx"] = ["j"]
        profile["ranges"] = Dict("j" => Dict("from" => "lev"))
        profile["expr"] = _liftref_op("+", _liftref_op("index", "a", "j"), "k")
        reduction = merge(
            _liftref_op("faq"), Dict(
                "output_idx" => [], "ranges" => Dict("k" => [1, 2]),
                "expr" => _liftref_op("index", _liftref_call("profile"; a = "a"), 1),
            )
        )
        doc = _liftref_mount(
            Dict(
                "profile" => Dict("params" => ["a"], "body" => profile),
                "sample" => Dict("params" => ["a"], "body" => reduction),
            ),
            Dict("q" => q, "k" => Dict("type" => "parameter", "default" => 7.0), "u" => Dict("type" => "unknown", "default" => 0.0)),
            [Dict("lhs" => rate, "rhs" => _liftref_call("sample"; a = "q"))]
        )
        @test _liftref_rates(doc, :native) == [23, 23]
    end
    @testset "a profile offset reads a hoisted column" begin
        doc = _liftref_mount(
            Dict(
                "base" => Dict("params" => ["a"], "body" => _liftref_faq(_liftref_op("*", 2, _liftref_op("index", "a", "k")))),
                "adjusted" => Dict(
                    "params" => ["a", "offset"], "body" => _liftref_faq(_liftref_op("+", _liftref_op("index", "a", "k"), "offset"))
                ),
                "sample" => Dict(
                    "params" => ["a", "pos"], "body" => _liftref_op(
                        "index", _liftref_call("adjusted"; a = "a", offset = _liftref_op("index", _liftref_call("base"; a = "a"), 1)), "pos"
                    )
                ),
            ),
            Dict("q" => q, "u" => state),
            [Dict("lhs" => rate, "rhs" => _liftref_faq(_liftref_call("sample"; a = "q", pos = "k")))]
        )
        @test haskey(serialize_esm_file(doc)["models"]["Col"]["operators"], "base__liftall")
        @test _liftref_rates(doc, :native) == repeat([30, 40, 50]; inner = 2)
    end
    @testset "a column over an axis named by a parameter is buffered" begin
        profile = _liftref_faq(_liftref_op("*", 2, _liftref_op("index", "a", "j")))
        profile["output_idx"] = ["j"]
        profile["ranges"] = Dict("j" => Dict("from" => "axis"))
        doc = _liftref_mount(
            Dict(
                "profile" => Dict("params" => ["a", "axis"], "body" => profile),
                "sample" => Dict(
                    "params" => ["a", "pos"],
                    "body" => _liftref_op("index", _liftref_call("profile"; a = "a", axis = "lev"), "pos")
                ),
            ),
            Dict("q" => q, "u" => state),
            [Dict("lhs" => rate, "rhs" => _liftref_faq(_liftref_call("sample"; a = "q", pos = "k")))]
        )
        @test haskey(serialize_esm_file(doc)["models"]["Col"]["operators"], "profile__liftall")
        @test _liftref_rates(doc, :native) == repeat([20, 40, 60]; inner = 2)
    end
end
