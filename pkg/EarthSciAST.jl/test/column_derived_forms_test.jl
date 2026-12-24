# Forms EarthSciIntegrator's planner writes in the derived documents of a
# single-column model (EqWeFiC's WRF column), each of which the Julia build
# refused under every compiler:
#
#   * an array observed defined as a bare alias of a state or of another
#     observed over the same index sets (`Cor.u = EqWeatherScm.u`), read
#     elementwise, gathered, or bound to a reference;
#   * an operator whose body is a reference binding inline literal arrays to
#     another operator's array parameters (`T_std(p) = linear(table = [...],
#     axis = [...], n = 60, x = p)`);
#   * a `makearray`-valued reference read at a subscript that is itself a
#     reference (`p_e[model_level_index(j)]`, `model_level_index(j) = min(j, n)`);
#   * a `makearray`-valued reference whose region holds a scalar reduction (a
#     reference to a scalar operator), read at a state-dependent subscript;
#   * an elementwise array observed whose body holds a `makearray` (filled once
#     rather than spliced into its readers), read at a run-time subscript;
#   * an elementwise array observed reading a surface value (`u[1]`) and a
#     constant with units, bound by name to a reference.
#
# `native` must match the interpreter bit for bit, with and without
# `program_build`, and both must give the expected right-hand side.

using Test
import EarthSciAST as E

_cdf_idx(v, i...) = Dict("op" => "index", "args" => [v, i...])
_cdf_over(body, i = "k", set = "lev") = Dict(
    "op" => "faq", "args" => [], "output_idx" => [i], "ranges" => Dict(i => Dict("from" => set)), "expr" => body
)
_cdf_ddt(v) = _cdf_over(Dict("op" => "D", "args" => [_cdf_idx(v, "k")], "wrt" => "t"))
_cdf_ref(n; b...) = Dict("op" => "apply_operator", "args" => [], "name" => n, "bindings" => Dict(String(k) => v for (k, v) in b))
_cdf_doc(models; sets = Dict("lev" => 2)) = Dict(
    "esm" => "2.4.0", "metadata" => Dict("name" => "ColumnDerivedForms"),
    "index_sets" => Dict(k => Dict("kind" => "interval", "size" => n) for (k, n) in sets), "models" => models
)

# The right-hand side at the initial state and at a perturbed one.
function _cdf_du(doc, compiler, program_build)
    prob = E.esm_problem(doc, (0.0, 1.0); compiler, program_build)
    return map((0.0, 0.5)) do s
        u = prob.u0 .+ s
        du = fill(NaN, length(u))
        prob.f!(du, u, prob.p, 0.0)
        (u, du)
    end
end

function _cdf_check(doc, @nospecialize(expected))
    for program_build in (false, true)
        native = _cdf_du(doc, :native, program_build)
        interp = _cdf_du(doc, :interpreter, program_build)
        for ((u, a), (_, b)) in zip(native, interp)
            @test reinterpret(UInt64, a) == reinterpret(UInt64, b)
            @test a ≈ expected(u) rtol = 1.0e-14
        end
    end
    return
end

@testset "column derived-document forms" begin
    @testset "an alias of a state, read elementwise" begin
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "a" => Dict("type" => "unknown", "shape" => ["lev"]),
                    ),
                    "equations" => [
                        Dict("lhs" => "a", "rhs" => "u"),
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(Dict("op" => "-", "args" => [_cdf_idx("a", "k")]))),
                    ],
                )
            )
        )
        _cdf_check(doc, u -> -u)
    end

    @testset "aliases across components, in an elementwise observed and through a reference" begin
        # B.u aliases A.u, B.v aliases the observed B.w; B.p = B.u - b is
        # elementwise, and B.v is bound whole to `twice`.
        twice = Dict(
            "params" => ["f"], "body" => _cdf_over(Dict("op" => "*", "args" => [2.0, _cdf_idx("f", "k")]))
        )
        doc = _cdf_doc(
            Dict(
                "A" => Dict(
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "du" => Dict("type" => "parameter", "shape" => ["lev"], "default" => 0.0),
                    ),
                    "equations" => [Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(_cdf_idx("du", "k")))],
                ),
                "B" => Dict(
                    "operators" => Dict("twice" => twice),
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"]),
                        "w" => Dict("type" => "unknown", "shape" => ["lev"]),
                        "v" => Dict("type" => "unknown", "shape" => ["lev"]),
                        "b" => Dict("type" => "parameter", "default" => 2.0),
                        "p" => Dict("type" => "unknown", "shape" => ["lev"]),
                        "out" => Dict("type" => "unknown", "shape" => ["lev"]),
                    ),
                    "equations" => [
                        Dict("lhs" => "u", "rhs" => "A.u"),
                        Dict("lhs" => "w", "rhs" => _cdf_over(Dict("op" => "*", "args" => [3.0, _cdf_idx("u", "k")]))),
                        Dict("lhs" => "v", "rhs" => "w"),
                        Dict("lhs" => "p", "rhs" => Dict("op" => "-", "args" => ["u", "b"])),
                        Dict(
                            "lhs" => "out", "rhs" => _cdf_over(
                                Dict(
                                    "op" => "-", "args" => [
                                        _cdf_idx(_cdf_ref("twice"; f = "v"), "k"), _cdf_idx("p", "k"),
                                    ]
                                )
                            )
                        ),
                    ],
                ),
            )
        )
        doc["coupling"] = [Dict("type" => "variable_map", "from" => "B.out", "to" => "A.du", "transform" => "param_to_var")]
        _cdf_check(doc, u -> 6 .* u .- (u .- 2.0))
    end

    @testset "a reference binding inline literal arrays to array parameters" begin
        lin = Dict(
            "params" => ["table", "axis", "n", "x"], "body" => Dict(
                "op" => "+", "args" => [
                    _cdf_idx("table", 1),
                    Dict("op" => "*", "args" => ["x", Dict("op" => "-", "args" => [_cdf_idx("table", "n"), _cdf_idx("axis", "n")])]),
                ]
            )
        )
        std = Dict(
            "params" => ["p"], "body" => _cdf_ref(
                "lin"; table = Dict("op" => "const", "args" => [], "value" => [1.0, 2.0, 4.0]),
                axis = Dict("op" => "const", "args" => [], "value" => [0.1, 0.2, 0.3]), n = 3, x = "p"
            )
        )
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("lin" => lin, "std" => std),
                    "variables" => Dict("u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0)),
                    "equations" => [
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(_cdf_ref("std"; p = _cdf_idx("u", "k")))),
                    ],
                )
            )
        )
        _cdf_check(doc, u -> 1.0 .+ u .* (4.0 - 0.3))
    end

    # `cum(f)` over lev_nodes holds 2 f in [1, 2] and 0 at 3; ph = top + cum(u);
    # pz[j] over rlev reads ph (or its alias pe) at mli(j) = min(j, 3).
    function makearray_doc(alias::Bool)
        ph = alias ? "pe" : "ph"
        vars = Dict(
            "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
            "top" => Dict("type" => "parameter", "default" => 5.0),
            "ph" => Dict("type" => "unknown", "shape" => ["lev_nodes"]),
            "pz" => Dict("type" => "unknown", "shape" => ["rlev"]),
        )
        eqs = Any[
            Dict("lhs" => "ph", "rhs" => Dict("op" => "+", "args" => ["top", _cdf_ref("cum"; f = "u")])),
            Dict(
                "lhs" => "pz", "rhs" => _cdf_over(
                    Dict(
                        "op" => "ifelse", "args" => [
                            Dict("op" => "<=", "args" => ["j", 3]), _cdf_idx(ph, _cdf_ref("mli"; j = "j")), 0.0,
                        ]
                    ), "j", "rlev"
                )
            ),
            Dict(
                "lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(
                    Dict("op" => "-", "args" => [Dict("op" => "+", "args" => [_cdf_idx("pz", "k"), _cdf_idx("pz", 3)])])
                )
            ),
        ]
        if alias
            vars["pe"] = Dict("type" => "unknown", "shape" => ["lev_nodes"])
            push!(eqs, Dict("lhs" => "pe", "rhs" => "ph"))
        end
        cum = Dict(
            "params" => ["f"], "body" => Dict(
                "op" => "makearray", "args" => [], "regions" => [[[1, 2]], [[3, 3]]],
                "values" => [_cdf_over(Dict("op" => "*", "args" => [2.0, _cdf_idx("f", "k")])), 0]
            )
        )
        mli = Dict("params" => ["j"], "body" => Dict("op" => "min", "args" => ["j", 3]))
        return _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("cum" => cum, "mli" => mli), "variables" => vars, "equations" => eqs
                )
            ); sets = Dict("lev" => 2, "lev_nodes" => 3, "rlev" => 4)
        )
    end
    @testset "a makearray read at a reference subscript ($what)" for (what, alias) in ("direct" => false, "through an alias" => true)
        _cdf_check(makearray_doc(alias), u -> -(5.0 .+ 2 .* u .+ 5.0))
    end

    @testset "an elementwise observed holding a makearray, read at a run-time subscript" begin
        # ph = top + cum(u) over lev_nodes; s = ph[kp], kp = 2 + (u1 > 1).
        cum = Dict(
            "params" => ["f"], "body" => Dict(
                "op" => "makearray", "args" => [], "regions" => [[[1, 2]], [[3, 3]]],
                "values" => [_cdf_over(Dict("op" => "*", "args" => [2.0, _cdf_idx("f", "k")])), 0]
            )
        )
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("cum" => cum),
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "top" => Dict("type" => "parameter", "default" => 5.0),
                        "ph" => Dict("type" => "unknown", "shape" => ["lev_nodes"]),
                        "kp" => Dict("type" => "unknown", "shape" => []),
                        "s" => Dict("type" => "unknown", "shape" => []),
                    ),
                    "equations" => [
                        Dict("lhs" => "ph", "rhs" => Dict("op" => "+", "args" => ["top", _cdf_ref("cum"; f = "u")])),
                        Dict(
                            "lhs" => "kp", "rhs" => Dict(
                                "op" => "+", "args" => [
                                    2, Dict("op" => "ifelse", "args" => [Dict("op" => ">", "args" => [_cdf_idx("u", 1), 1.0]), 1, 0]),
                                ]
                            )
                        ),
                        Dict("lhs" => "s", "rhs" => _cdf_idx("ph", "kp")),
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(Dict("op" => "-", "args" => ["s"]))),
                    ],
                )
            ); sets = Dict("lev" => 2, "lev_nodes" => 3)
        )
        _cdf_check(doc, u -> fill(-(u[1] > 1.0 ? 5.0 : 5.0 + 2 * u[2]), 2))
    end

    @testset "an elementwise observed reading a surface value and a constant with units, bound to a reference" begin
        # K = 0.5 [1] * u * u[1], bound by name to `twice`.
        twice = Dict(
            "params" => ["f"], "body" => _cdf_over(Dict("op" => "*", "args" => [2.0, _cdf_idx("f", "k")]))
        )
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("twice" => twice),
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "K" => Dict("type" => "unknown", "shape" => ["lev"]),
                    ),
                    "equations" => [
                        Dict(
                            "lhs" => "K", "rhs" => Dict(
                                "op" => "*", "args" => [
                                    Dict("op" => "const", "args" => [], "value" => 0.5, "units" => "1"), "u", _cdf_idx("u", 1),
                                ]
                            )
                        ),
                        Dict(
                            "lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(
                                Dict("op" => "-", "args" => [_cdf_idx(_cdf_ref("twice"; f = "K"), "k")])
                            )
                        ),
                    ],
                )
            )
        )
        _cdf_check(doc, u -> -(u .* u[1]))
    end

    @testset "a recurrence nothing reads, over an observed bound to a reference" begin
        # V over `sweep` is a recurrence no equation reads (a switching
        # document's operator keeps it while its tendency is zeroed). It reads
        # s = rev(f = a), the column top down, at floor((q - 1) / 2) + 1, and
        # a = 2 u / mu is bound to rev by name. The build fills V, so what V
        # reads is filled too.
        rev = Dict(
            "params" => ["f"], "body" => _cdf_over(
                _cdf_idx("f", Dict("op" => "-", "args" => [3, "m"])), "m", "lev"
            )
        )
        sub = Dict(
            "op" => "+", "args" => [
                Dict("op" => "floor", "args" => [Dict("op" => "/", "args" => [Dict("op" => "-", "args" => ["q", 1]), 2])]), 1,
            ]
        )
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("rev" => rev),
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "c" => Dict("type" => "parameter", "default" => 0.5),
                        "mu" => Dict("type" => "unknown", "shape" => []),
                        "a" => Dict("type" => "unknown", "shape" => ["lev"]),
                        "s" => Dict("type" => "unknown", "shape" => ["lev"]),
                        "V" => Dict("type" => "unknown", "shape" => ["sweep"]),
                    ),
                    "equations" => [
                        Dict("lhs" => "mu", "rhs" => Dict("op" => "ifelse", "args" => [Dict("op" => ">", "args" => ["c", 0.25]), "c", 1.0])),
                        Dict("lhs" => "a", "rhs" => Dict("op" => "/", "args" => [Dict("op" => "*", "args" => [2.0, "u"]), "mu"])),
                        Dict("lhs" => "s", "rhs" => _cdf_ref("rev"; f = "a")),
                        Dict(
                            "lhs" => "V", "rhs" => _cdf_over(
                                Dict(
                                    "op" => "ifelse", "args" => [
                                        Dict("op" => "<=", "args" => ["q", 1]), 1.0,
                                        Dict("op" => "*", "args" => [_cdf_idx("V", Dict("op" => "-", "args" => ["q", 1])), _cdf_idx("s", sub)]),
                                    ]
                                ), "q", "sweep"
                            )
                        ),
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(Dict("op" => "-", "args" => [_cdf_idx("u", "k")]))),
                    ],
                )
            ); sets = Dict("lev" => 2, "sweep" => 4)
        )
        _cdf_check(doc, u -> -u)
    end

    @testset "a makearray region holding a scalar reduction" begin
        # R = cum2(u) = [2 u1, 2 u2, u1 + u2], read at kp = 2 + (u1 > 1).
        tot = Dict(
            "params" => ["f"], "body" => Dict(
                "op" => "faq", "args" => ["f"], "output_idx" => [], "ranges" => Dict("j" => Dict("from" => "lev")),
                "reduce" => "+", "expr" => _cdf_idx("f", "j")
            )
        )
        cum2 = Dict(
            "params" => ["f"], "body" => Dict(
                "op" => "makearray", "args" => [], "regions" => [[[1, 2]], [[3, 3]]],
                "values" => [_cdf_over(Dict("op" => "*", "args" => [2.0, _cdf_idx("f", "k")])), _cdf_ref("tot"; f = "f")]
            )
        )
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("tot" => tot, "cum2" => cum2),
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "R" => Dict("type" => "unknown", "shape" => ["lev_nodes"]),
                        "kp" => Dict("type" => "unknown", "shape" => []),
                        "s" => Dict("type" => "unknown", "shape" => []),
                    ),
                    "equations" => [
                        Dict("lhs" => "R", "rhs" => _cdf_ref("cum2"; f = "u")),
                        Dict(
                            "lhs" => "kp", "rhs" => Dict(
                                "op" => "+", "args" => [
                                    2, Dict("op" => "ifelse", "args" => [Dict("op" => ">", "args" => [_cdf_idx("u", 1), 1.0]), 1, 0]),
                                ]
                            )
                        ),
                        Dict("lhs" => "s", "rhs" => _cdf_idx("R", "kp")),
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(Dict("op" => "-", "args" => ["s"]))),
                    ],
                )
            ); sets = Dict("lev" => 2, "lev_nodes" => 3)
        )
        _cdf_check(doc, u -> fill(-(u[1] > 1.0 ? u[1] + u[2] : 2 * u[2]), 2))
    end
    # A `makearray` read at a subscript computed at run time reads it rounded
    # to the nearest integer, as every run-time gather does, and a subscript
    # outside the array (or not finite) reads 0, as the selection at a
    # constant subscript does and as the Rust evaluator reads a cell outside a
    # reference's `makearray`.
    # R = cum3(u) = [2 u1, 2 u2, 7], s = R[kp], kp = u1 + c.
    _cdf_round(x) = round(x, RoundNearestTiesAway)
    _cdf_cum3(u, k) = 1 <= k <= 2 ? 2 * u[Int(k)] : k == 3 ? 7.0 : 0.0
    function runtime_subscript_doc(kp)
        cum3 = Dict(
            "params" => ["f"], "body" => Dict(
                "op" => "makearray", "args" => [], "regions" => [[[1, 2]], [[3, 3]]],
                "values" => [_cdf_over(Dict("op" => "*", "args" => [2.0, _cdf_idx("f", "k")])), 7.0]
            )
        )
        return _cdf_doc(
            Dict(
                "M" => Dict(
                    "operators" => Dict("cum3" => cum3),
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "R" => Dict("type" => "unknown", "shape" => ["lev_nodes"]),
                        "kp" => Dict("type" => "unknown", "shape" => []),
                        "s" => Dict("type" => "unknown", "shape" => []),
                    ),
                    "equations" => [
                        Dict("lhs" => "R", "rhs" => _cdf_ref("cum3"; f = "u")),
                        Dict("lhs" => "kp", "rhs" => kp),
                        Dict("lhs" => "s", "rhs" => _cdf_idx("R", "kp")),
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(Dict("op" => "-", "args" => ["s"]))),
                    ],
                )
            ); sets = Dict("lev" => 2, "lev_nodes" => 3)
        )
    end
    @testset "a makearray read at a run-time subscript u1 + $c" for c in (1.1, 2.4, 2.0, -0.6, 7.0, 0.5, 1.5)
        # 1.1: 2.1 → 2 and 2.6 → 3 (no region holds 2.1 unrounded); 2.4:
        # 3.4 → 3 and 3.9 → 4, outside; 2.0: 3 → 3 and 3.5 → 4; -0.6: 0.4 →
        # 0, outside, and 0.9 → 1; 7.0: outside at both states; 0.5: 1.5 → 2
        # and 2 → 2; 1.5: 2.5 → 3 (to even it is 2) and 3 → 3.
        doc = runtime_subscript_doc(Dict("op" => "+", "args" => [_cdf_idx("u", 1), c]))
        _cdf_check(doc, u -> fill(-_cdf_cum3(u, _cdf_round(u[1] + c)), 2))
    end
    @testset "a makearray read at the first level where a condition holds (c = $c)" for c in (0.9, 1.2)
        # kp = min over j in lev of j where u[j] > c: the first level above c,
        # a subscript computed at run time from a filtered minimum. Each
        # state here has such a level (both u[j] are 1.3, then 1.8): over an
        # empty range the minimum is an infinity, which a gather of a
        # materialized array cannot read.
        kp = Dict(
            "op" => "faq", "args" => [], "output_idx" => [], "ranges" => Dict("j" => Dict("from" => "lev")),
            "reduce" => "min", "expr" => "j", "filter" => Dict("op" => ">", "args" => [_cdf_idx("u", "j"), c])
        )
        doc = runtime_subscript_doc(kp)
        doc["models"]["M"]["variables"]["u"]["default"] = 1.3
        _cdf_check(doc, u -> fill(-_cdf_cum3(u, Float64(findfirst(>(c), u))), 2))
    end

    @testset "integer subscripts: exactness, short-circuit logic" begin
        V(n) = E.VarExpr(n)
        I(n) = E.IntExpr(n)
        Op(op, a...) = E.OpExpr(op, E.ASTExpr[a...])
        # A minimum or maximum over a reduction is no exact subscript: over an
        # empty or fully filtered range it is an infinity.
        for red in ("min", "max")
            r = E.OpExpr(
                "faq", E.ASTExpr[]; output_idx = Any[], reduce = red,
                ranges = Dict{String, Any}("j" => Any[1, 3]), expr_body = V("j")
            )
            @test !E._is_exact_int_subscript(r)
        end
        @test E._is_exact_int_subscript(Op("min", V("j"), I(3)))
        # `and` / `or` stop at the operand that decides them: `tbl[k - 1]` is
        # not read at k = 1.
        tbl = Dict{String, Any}("tbl" => [1.0, 2.0])
        prev_pos = Op(">", Op("index", V("tbl"), Op("-", V("k"), I(1))), I(0))
        a = Op("and", Op(">", V("k"), I(1)), prev_pos)
        o = Op("or", Op("==", V("k"), I(1)), prev_pos)
        @test E._eval_const_int(a, Dict("k" => 1), tbl) == 0
        @test E._eval_const_int(a, Dict("k" => 2), tbl) == 1
        @test E._eval_const_int(o, Dict("k" => 1), tbl) == 1
        @test E._eval_const_int(o, Dict("k" => 2), tbl) == 1
        @test E._eval_const_int(Op("not", a), Dict("k" => 1), tbl) == 1
    end

    # The region of a makearray read at a run-time subscript is chosen per
    # call among all of its regions: a region whose value is itself a
    # selection at the cell (`inner[k]`) differs from cell to cell, so two
    # cells must not share the kernel the stencil tier builds for one of them.
    # outer = [inner[k], 5], inner = [10, 20]; du[k] = -outer[kp], kp = u1.
    inner = Dict("op" => "makearray", "args" => [], "regions" => [[[1, 1]], [[2, 2]]], "values" => [10.0, 20.0])
    outer = Dict(
        "op" => "makearray", "args" => [], "regions" => [[[1, 1]], [[2, 2]]],
        "values" => [_cdf_idx(inner, "k"), 5.0]
    )
    @testset "a run-time region choice whose regions differ per cell: branch keys" begin
        body = E.OpExpr(
            "index", E.ASTExpr[
                E.expression_from_json(outer), E.OpExpr("index", E.ASTExpr[E.VarExpr("u"), E.IntExpr(1)]),
            ]
        )
        key(k) = (io = IOBuffer(); E._branch_key!(io, body, Set(["k"]), Dict("k" => k), Dict{String, Any}(), IdDict{E.OpExpr, Bool}()); String(take!(io)))
        @test key(1) != key(2)
    end
    @testset "a run-time region choice whose regions differ per cell" begin
        doc = _cdf_doc(
            Dict(
                "M" => Dict(
                    "variables" => Dict(
                        "u" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                        "kp" => Dict("type" => "unknown", "shape" => []),
                    ),
                    "equations" => [
                        Dict("lhs" => "kp", "rhs" => _cdf_idx("u", 1)),
                        Dict("lhs" => _cdf_ddt("u"), "rhs" => _cdf_over(Dict("op" => "-", "args" => [_cdf_idx(outer, "kp")]))),
                    ],
                )
            )
        )
        sel(u, k) = (j = _cdf_round(u[1]); j == 1 ? (k == 1 ? 10.0 : 20.0) : j == 2 ? 5.0 : 0.0)
        _cdf_check(doc, u -> -[sel(u, 1), sel(u, 2)])
    end
end
