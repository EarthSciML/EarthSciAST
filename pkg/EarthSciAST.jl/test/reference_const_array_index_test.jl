# An operator reference whose body is an array literal is that literal
# (esm-spec §9.6.4 rule 2), wherever it is read: through `index` inside a `faq`
# over a box (`o3[k] = index(tbl(), k)`, the form of a column model's
# climatology table: EqWeFiC's RRTM ozone, `o3_sum`), bound to another
# operator's array parameter (RRTM's `planck_fraction(tab = fracrefa_b03(), …)`),
# as a whole array, as an elementwise operand, and as an `index` base inside a
# contraction over a ragged index set; directly and through a second reference.
# The documents are the Rust test's (pkg/earthsci-ast-rs/tests/
# reference_to_const_array.rs): `native` matches the interpreter bit for bit,
# with and without `program_build`, and a read past the literal's end faults
# under the literal's out-of-range policy (CONFORMANCE_SPEC §5.5.5), as the
# inline literal's does.

using Test
import EarthSciAST as E

_rca_table(n) = [5.297e-8 * (1 + 0.75 * (i - 1)) for i in 1:n]
_rca_ref(name) = Dict("op" => "apply_operator", "args" => [], "name" => name, "bindings" => Dict())
_rca_over(body) = Dict(
    "op" => "faq", "args" => [], "output_idx" => ["k"],
    "ranges" => Dict("k" => Dict("from" => "nodes")), "expr" => body
)
_rca_at(base, sub) = Dict("op" => "index", "args" => [base, sub])
_rca_d(v, i, set) = Dict(
    "op" => "faq", "args" => [], "output_idx" => [i], "ranges" => Dict(i => Dict("from" => set)),
    "expr" => Dict("op" => "D", "args" => [_rca_at(v, i)], "wrt" => "t")
)

# `tbl` (the literal), `tbl2` (a reference to `tbl`) and `lerp` (a linear blend
# of its array parameter `tab` at `j` and `j + 1`).
function _rca_operators(n)
    tab(j) = _rca_at("tab", j)
    return Dict(
        "tbl" => Dict("params" => [], "body" => Dict("op" => "const", "args" => [], "value" => _rca_table(n))),
        "tbl2" => Dict("params" => [], "body" => _rca_ref("tbl")),
        "lerp" => Dict(
            "params" => ["tab", "j", "f"], "body" => Dict(
                "op" => "+", "args" => [
                    tab("j"),
                    Dict(
                        "op" => "*", "args" => [
                            "f", Dict("op" => "-", "args" => [tab(Dict("op" => "+", "args" => ["j", 1])), tab("j")]),
                        ]
                    ),
                ]
            )
        ),
    )
end

const _RCA_OBSERVED = [
    "o3_sum", "o3_nested", "o3_next", "o3_lerp", "o3_whole", "o3_whole_nested", "o3_plus", "o3_times",
]

# A column model over `nodes` (n >= 2) whose observeds read the table in every
# position above, and whose state decays at their sum.
function _rca_doc(n)
    ref, over, at = _rca_ref, _rca_over, _rca_at
    variables = Dict{String, Any}(
        "a" => Dict("type" => "parameter", "default" => 2.0),
        "u" => Dict("type" => "unknown", "shape" => ["nodes"], "default" => 1.0),
    )
    for v in _RCA_OBSERVED
        variables[v] = Dict("type" => "unknown", "shape" => ["nodes"])
    end
    lerp = Dict(
        "op" => "apply_operator", "args" => [], "name" => "lerp",
        "bindings" => Dict(
            "tab" => ref("tbl2"),
            "j" => Dict("op" => "max", "args" => [Dict("op" => "-", "args" => ["k", 1]), 1]),
            "f" => Dict("op" => "*", "args" => [0.25, "a"]),
        )
    )
    total = Dict("op" => "+", "args" => [at(v, "k") for v in _RCA_OBSERVED])
    return Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "ReferenceToConstArray"),
        "index_sets" => Dict("nodes" => Dict("kind" => "interval", "size" => n)),
        "models" => Dict(
            "Col" => Dict(
                "operators" => _rca_operators(n),
                "variables" => variables,
                "equations" => [
                    Dict("lhs" => "o3_sum", "rhs" => over(at(ref("tbl"), "k"))),
                    Dict("lhs" => "o3_nested", "rhs" => Dict("op" => "*", "args" => ["a", over(at(ref("tbl2"), "k"))])),
                    Dict(
                        "lhs" => "o3_next",
                        "rhs" => over(at(ref("tbl"), Dict("op" => "min", "args" => [Dict("op" => "+", "args" => ["k", 1]), n]))),
                    ),
                    Dict("lhs" => "o3_lerp", "rhs" => over(lerp)),
                    Dict("lhs" => "o3_whole", "rhs" => ref("tbl")),
                    Dict("lhs" => "o3_whole_nested", "rhs" => ref("tbl2")),
                    Dict("lhs" => "o3_plus", "rhs" => Dict("op" => "+", "args" => [ref("tbl"), "a"])),
                    Dict("lhs" => "o3_times", "rhs" => Dict("op" => "*", "args" => [ref("tbl2"), "a"])),
                    Dict(
                        "lhs" => _rca_d("u", "k", "nodes"),
                        "rhs" => over(Dict("op" => "*", "args" => [Dict("op" => "-", "args" => [total]), at("u", "k")])),
                    ),
                ],
            )
        ),
    )
end

# A per-parent sum over a ragged index set whose body gathers a member payload
# held by a reference to an array literal: `flat2()[member[i, j]]`. Parent 1
# holds member 1, parent 2 members 2 and 3, parent 3 members 4, 5 and 6.
function _rca_ragged_doc()
    ref, at = _rca_ref, _rca_at
    gather = Dict("op" => "index", "args" => [ref("flat2"), Dict("op" => "index", "args" => ["member", "i", "j"])])
    return Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "ReferenceToConstArrayRagged"),
        "index_sets" => Dict(
            "parents" => Dict("kind" => "interval", "size" => 3),
            "slots" => Dict("kind" => "interval", "size" => 3),
            "members" => Dict("kind" => "ragged", "of" => ["parents"], "offsets" => "count", "values" => "member"),
        ),
        "models" => Dict(
            "Col" => Dict(
                "operators" => Dict(
                    "flat" => Dict(
                        "params" => [],
                        "body" => Dict("op" => "const", "args" => [], "value" => [10.0, 20.0, 30.0, 40.0, 50.0, 60.0]),
                    ),
                    "flat2" => Dict("params" => [], "body" => ref("flat")),
                ),
                "variables" => Dict(
                    "count" => Dict("type" => "unknown", "shape" => ["parents"]),
                    "member" => Dict("type" => "unknown", "shape" => ["parents", "slots"]),
                    "u" => Dict("type" => "unknown", "shape" => ["parents"], "default" => 1.0),
                ),
                "equations" => [
                    Dict("lhs" => "count", "rhs" => Dict("op" => "const", "args" => [], "value" => [1, 2, 3])),
                    Dict(
                        "lhs" => "member",
                        "rhs" => Dict("op" => "const", "args" => [], "value" => [[1, 0, 0], [2, 3, 0], [4, 5, 6]]),
                    ),
                    Dict(
                        "lhs" => _rca_d("u", "i", "parents"),
                        "rhs" => Dict(
                            "op" => "-", "args" => [
                                Dict(
                                    "op" => "faq", "args" => [], "semiring" => "sum_product", "output_idx" => ["i"],
                                    "ranges" => Dict(
                                        "i" => Dict("from" => "parents"),
                                        "j" => Dict("from" => "members", "of" => ["i"]),
                                    ),
                                    "expr" => Dict("op" => "*", "args" => [gather, at("u", "i")]),
                                ),
                            ]
                        ),
                    ),
                ],
            )
        ),
    )
end

# The right-hand side at three states, under `compiler`.
function _rca_du(doc, compiler, program_build)
    prob = E.esm_problem(doc, (0.0, 1.0); compiler, program_build)
    return map(0:2) do s
        u = [0.5 + 0.25 * (i - 1 + s) for i in eachindex(prob.u0)]
        du = fill(NaN, length(u))
        prob.f!(du, u, prob.p, 0.25 * s)
        (u, du)
    end
end

# `native` and the interpreter on `doc`, with and without `program_build`:
# equal bit for bit, and each `du[k]` equal to `-rate[k] * u[k]`.
function _rca_check(doc, rate; program_builds = (false, true))
    for program_build in program_builds
        native = _rca_du(doc, :native, program_build)
        interp = _rca_du(doc, :interpreter, program_build)
        for ((u, a), (_, b)) in zip(native, interp)
            @test reinterpret(UInt64, a) == reinterpret(UInt64, b)
            @test isapprox(a, -rate .* u; rtol = 1.0e-12)
        end
    end
    return
end

# A model whose one observed is `body` over three nodes.
function _rca_past_doc(body)
    return Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "ReferencePastTheEnd"),
        "index_sets" => Dict("nodes" => Dict("kind" => "interval", "size" => 3)),
        "models" => Dict(
            "Col" => Dict(
                "operators" => _rca_operators(3),
                "variables" => Dict(
                    "o" => Dict("type" => "unknown", "shape" => ["nodes"]),
                    "u" => Dict("type" => "unknown", "shape" => ["nodes"], "default" => 1.0),
                ),
                "equations" => [
                    Dict("lhs" => "o", "rhs" => _rca_over(body)),
                    Dict(
                        "lhs" => _rca_d("u", "k", "nodes"),
                        "rhs" => _rca_over(Dict("op" => "-", "args" => [_rca_at("o", "k")])),
                    ),
                ],
            )
        ),
    )
end

@testset "array literals retain their references in prepared bodies" begin
    operators = Dict{String, Any}(_rca_operators(2))
    tt = E._TplTable(operators)
    ref = E.expression_from_json(_rca_ref("tbl2"))
    prepared = E._tpl_whole_views(tt, E._tpl_structural_refs(tt, ref))
    @test E._tpl_is_call(prepared)
    @test prepared.name == "tbl2"
    alias_body = E._tpl_def(tt, "tbl2").closed.body
    @test E._tpl_is_call(alias_body)
    @test alias_body.name == "tbl"
    @test E._constant_array_operand(tt, prepared) === E._constant_array_operand(tt, alias_body)
end

@testset "reference to a const array is the literal" begin
    @testset "every position, n = $n" for n in (2, 5)
        tbl = _rca_table(n)
        rate = map(1:n) do k
            nxt = tbl[min(k + 1, n)]
            j = max(k - 1, 1)
            lerp = tbl[j] + 0.5 * (tbl[j + 1] - tbl[j])
            # o3_sum, o3_nested, o3_next, o3_lerp, o3_whole, o3_whole_nested,
            # o3_plus, o3_times.
            tbl[k] + 2 * tbl[k] + nxt + lerp + tbl[k] + tbl[k] + (tbl[k] + 2.0) + 2 * tbl[k]
        end
        _rca_check(_rca_doc(n), rate)
    end

    # Without `program_build` only: its build refuses the ragged offsets
    # (`count`) as an index whatever the gather's base, the inline literal's
    # included.
    @testset "gathered over a ragged index set" begin
        _rca_check(_rca_ragged_doc(), [10.0, 50.0, 150.0]; program_builds = (false,))
    end

    # A read past the end of a reference to an array literal is the literal's
    # out-of-range read; so is the same read through an array parameter the
    # reference is bound to.
    past = Dict("op" => "+", "args" => ["k", 1])
    @testset "a read past the end faults as the literal's does ($what)" for (what, body) in (
            "index" => _rca_at(_rca_ref("tbl2"), past),
            "parameter" => Dict(
                "op" => "apply_operator", "args" => [], "name" => "lerp",
                "bindings" => Dict("tab" => _rca_ref("tbl"), "j" => "k", "f" => 0.5)
            ),
            "inline" => _rca_at(Dict("op" => "const", "args" => [], "value" => _rca_table(3)), past),
        )
        for compiler in (:native, :interpreter)
            err = try
                _rca_du(_rca_past_doc(body), compiler, false)
                nothing
            catch e
                e
            end
            @test err isa E.TreeWalkError && occursin("out of range", sprint(showerror, err))
        end
    end
end

@testset "gather an elementwise template with an inline array literal" begin
    literal = Dict("op" => "const", "args" => [], "value" => [2.0, 5.0, 9.0])
    call = Dict(
        "op" => "apply_operator", "args" => [], "name" => "shift",
        "bindings" => Dict("x" => "u")
    )
    doc = _rca_past_doc(_rca_at(call, Dict("op" => "-", "args" => [4, "k"])))
    operators = doc["models"]["Col"]["operators"]
    operators["shift"] = Dict("params" => ["x"], "body" => Dict("op" => "+", "args" => ["x", literal]))

    tt = E._TplTable(Dict{String, Any}(operators))
    view = E._tpl_whole_views(tt, E._tpl_structural_refs(tt, E.expression_from_json(call)))
    @test view.op == "+" && view.args[2].value == literal["value"]

    native = _rca_du(doc, :native, false)
    @test native == _rca_du(doc, :interpreter, false)
    for (u, du) in native
        @test du == -reverse(u .+ literal["value"])
    end
end
