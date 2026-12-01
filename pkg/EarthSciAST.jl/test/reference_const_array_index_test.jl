# An operator reference whose body is an array literal, read through `index`
# inside a `faq` over a box (`o3[k] = index(tbl(), k)`, the form of a column
# model's climatology table: EqWeFiC's RRTM ozone, `o3_sum`) or bound to another
# operator's array parameter (RRTM's `planck_fraction(tab = fracrefa_b03(), …)`).
# The Rust tape refused both under `native` ("op: array-valued `const`");
# Julia's `native` builds them. Pinned here so the two stay in step: `native`
# matches the interpreter at one node and at several, with and without
# `program_build`.

using Test
import EarthSciAST as E

function _rca_doc(n)
    tbl = [5.297e-8 * (1 + 0.75 * (i - 1)) for i in 1:n]
    ref(name) = Dict("op" => "apply_operator", "args" => [], "name" => name, "bindings" => Dict())
    over(body) = Dict(
        "op" => "faq", "args" => [], "output_idx" => ["k"],
        "ranges" => Dict("k" => Dict("from" => "nodes")), "expr" => body
    )
    at(name) = Dict("op" => "index", "args" => [ref(name), "k"])
    ix(v) = Dict("op" => "index", "args" => [v, "k"])
    doc = Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "ReferenceConstArrayIndex"),
        "index_sets" => Dict("nodes" => Dict("kind" => "interval", "size" => n)),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict(
                    "tbl" => Dict("params" => [], "body" => Dict("op" => "const", "args" => [], "value" => tbl)),
                    "tbl2" => Dict("params" => [], "body" => ref("tbl")),
                    "lerp" => Dict(
                        "params" => ["tab", "j", "f"], "body" => Dict(
                            "op" => "+", "args" => [
                                Dict("op" => "index", "args" => ["tab", "j"]),
                                Dict(
                                    "op" => "*", "args" => [
                                        "f", Dict(
                                            "op" => "-", "args" => [
                                                Dict("op" => "index", "args" => ["tab", Dict("op" => "+", "args" => ["j", 1])]),
                                                Dict("op" => "index", "args" => ["tab", "j"]),
                                            ]
                                        ),
                                    ]
                                ),
                            ]
                        )
                    ),
                ),
                "variables" => Dict(
                    "a" => Dict("type" => "parameter", "default" => 2.0),
                    "o3_sum" => Dict("type" => "unknown", "shape" => ["nodes"]),
                    "o3_nested" => Dict("type" => "unknown", "shape" => ["nodes"]),
                    "o3_lerp" => Dict("type" => "unknown", "shape" => ["nodes"]),
                    "u" => Dict("type" => "unknown", "shape" => ["nodes"], "default" => 1.0),
                ),
                "equations" => [
                    Dict("lhs" => "o3_sum", "rhs" => over(at("tbl"))),
                    Dict("lhs" => "o3_nested", "rhs" => Dict("op" => "*", "args" => ["a", over(at("tbl2"))])),
                    Dict(
                        "lhs" => "o3_lerp", "rhs" => over(
                            Dict(
                                "op" => "apply_operator", "args" => [], "name" => "lerp",
                                "bindings" => Dict(
                                    "tab" => ref("tbl2"),
                                    "j" => Dict("op" => "max", "args" => [Dict("op" => "-", "args" => ["k", 1]), 1]),
                                    "f" => Dict("op" => "*", "args" => [0.25, "a"]),
                                )
                            )
                        )
                    ),
                    Dict(
                        "lhs" => over(Dict("op" => "D", "args" => [ix("u")], "wrt" => "t")),
                        "rhs" => over(
                            Dict(
                                "op" => "*", "args" => [
                                    Dict(
                                        "op" => "-", "args" => [
                                            Dict("op" => "+", "args" => [ix("o3_sum"), ix("o3_nested"), ix("o3_lerp"), at("tbl")]),
                                        ]
                                    ),
                                    ix("u"),
                                ]
                            )
                        ),
                    ),
                ],
            )
        ),
    )
    return tbl, doc
end

function _rca_run(doc, compiler, program_build)
    prob = E.esm_problem(doc, (0.0, 1.0); compiler, program_build)
    du = similar(prob.u0)
    prob.f!(du, prob.u0, prob.p, 0.0)
    return (
        collect(E.observed_field(prob, "M.o3_sum")),
        collect(E.observed_field(prob, "M.o3_nested")),
        collect(E.observed_field(prob, "M.o3_lerp")),
        du,
    )
end

@testset "reference to a const array, read through index" begin
    for n in (1, 4), program_build in (false, true)
        tbl, doc = _rca_doc(n)
        native = _rca_run(doc, :native, program_build)
        interp = _rca_run(doc, :interpreter, program_build)
        @test native[1] == tbl
        @test native[2] == 2 .* tbl
        lerp = map(1:n) do k
            j = max(k - 1, 1)
            hi = j + 1 <= n ? tbl[j + 1] : 0.0
            tbl[j] + 0.5 * (hi - tbl[j])
        end
        @test native[3] == lerp
        for (a, b) in zip(native, interp)
            @test reinterpret(UInt64, a) == reinterpret(UInt64, b)
        end
    end
end
