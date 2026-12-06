# BuildInspection (build-time observability) + ragged / keyed-factor evaluation.
#
# Two capability seams landed together and are pinned here:
#
# 1. A build's products (`EarthSciAST.Internal.build(...).report.products`, and
#    the public `esm_problem(...; inspect = BuildInspection())`) expose the materialized
#    SETUP-TIME geometry arrays (RFC §8.1 / esm-spec §8.6.1), the const-array
#    registry, and the resolved observed map — the official surface the ESD
#    conformance runner reads the per-pair regrid A_ij / A_j / W_ij from
#    (CONFORMANCE_SPEC §5.8). The 3x3 → 2x2 uniform planar coarsening has
#    rational expectations (hand geometry, no evaluator): every interior 1.5°
#    target edge splits a 1° source cell at its midpoint, so each target cell
#    overlaps its corner source cell fully (1.0 deg²), two edge cells by half
#    (0.5), and the shared center cell by a quarter (0.25); the row-sum is
#    A_j = 2.25 = 1.5² and the weights are 4/9 / 2/9 / 1/9. The overlap areas
#    are lib/geometry.esm's `overlap_area_planar`, checked within 1e-12.
#
# 2. Ragged evaluation for the MPAS-style keyed-factor wiring (esm-spec §4.3.1
#    / §4.6; RFC semiring-faq-unified-ir §5.2): a general array-shaped
#    aggregate OBSERVED is inlined into its readers, `const`-op mesh factors
#    and their bare-name observed ALIASES materialize as const arrays, a
#    ragged `{from, of}` contracted range expands per output cell from the CSR
#    offsets factor in EXPRESSION position (`index(aggregate, i)`), and the
#    registry's bare offsets name resolves against namespaced (flattened)
#    variables via the model-scope suffix match. §6.6.5 inline tests may
#    assert directly on such an array observed (`run_inline_tests` evaluates it
#    through the inspection surface).

using Test
using EarthSciAST
import JSON3
import OrdinaryDiffEqTsit5
const _BI_ESS = EarthSciAST

_bi_rect(x0, x1, y0, y1) = Any[Any[x0, y0], Any[x1, y0], Any[x1, y1], Any[x0, y1]]

# Nine 1x1° source cells tiling [0,3]², row-major from the southwest; four
# 1.5x1.5° target cells tiling the same domain.
const _BI_SRC = Any[
    _bi_rect(Float64(c - 1), Float64(c), Float64(r - 1), Float64(r))
        for r in 1:3 for c in 1:3
]
const _BI_TGT = Any[
    _bi_rect(1.5 * (C - 1), 1.5 * C, 1.5 * (R - 1), 1.5 * R)
        for R in 1:2 for C in 1:2
]

_bi_agg(output_idx, ranges, expr; filter = nothing, args = Any[]) = begin
    d = Dict{String, Any}(
        "op" => "faq", "semiring" => "sum_product",
        "output_idx" => output_idx, "ranges" => ranges,
        "args" => args, "expr" => expr
    )
    filter === nothing || (d["filter"] = filter)
    d
end

_bi_index(args...) = Dict{String, Any}("op" => "index", "args" => Any[args...])

function _bi_regrid_doc()
    sliver = Dict{String, Any}("op" => ">", "args" => Any[_bi_index("A_ij", "i", "j"), "atol"])
    ranges_ij = Dict{String, Any}(
        "i" => Dict("from" => "src_cells"),
        "j" => Dict("from" => "tgt_cells")
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict(
            "name" => "build_inspection_regrid",
            "description" => "3x3 -> 2x2 exact-rational overlap regrid"
        ),
        "index_sets" => Dict{String, Any}(
            "src_cells" => Dict("kind" => "interval", "size" => 9),
            "tgt_cells" => Dict("kind" => "interval", "size" => 4),
            "verts" => Dict("kind" => "interval", "size" => 4),
            "coord" => Dict("kind" => "interval", "size" => 2)
        ),
        # esm 1.0.0 (§5.4/§6.3.1): a variable has NO `expression`. Every observed
        # here is a plain `unknown` DEFINED by a bare-variable-LHS equation.
        "models" => Dict{String, Any}(
            "Regrid" => Dict{String, Any}(
                "operator_imports" => Any[
                    Dict{String, Any}("ref" => "esm:std/geometry.esm", "only" => Any["overlap_area_planar"]),
                ],
                "variables" => Dict{String, Any}(
                    "atol" => Dict("type" => "parameter", "units" => "1", "default" => 1.0e-12),
                    "src_poly" => Dict(
                        "type" => "unknown",
                        "shape" => Any["src_cells", "verts", "coord"]
                    ),
                    "tgt_poly" => Dict(
                        "type" => "unknown",
                        "shape" => Any["tgt_cells", "verts", "coord"]
                    ),
                    "A_ij" => Dict(
                        "type" => "unknown",
                        "shape" => Any["src_cells", "tgt_cells"]
                    ),
                    "A_j" => Dict("type" => "unknown", "shape" => Any["tgt_cells"]),
                    "W_ij" => Dict(
                        "type" => "unknown",
                        "shape" => Any["src_cells", "tgt_cells"]
                    ),
                    "x" => Dict("type" => "unknown", "default" => 0.0)
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => "src_poly",
                        "rhs" => Dict("op" => "const", "args" => Any[], "value" => _BI_SRC)
                    ),
                    Dict{String, Any}(
                        "lhs" => "tgt_poly",
                        "rhs" => Dict("op" => "const", "args" => Any[], "value" => _BI_TGT)
                    ),
                    Dict{String, Any}(
                        "lhs" => "A_ij",
                        "rhs" => _bi_agg(
                            Any["i", "j"], ranges_ij,
                            Dict{String, Any}(
                                "op" => "apply_operator", "args" => Any[],
                                "name" => "overlap_area_planar",
                                "bindings" => Dict{String, Any}(
                                    "ring_a" => "src_poly", "cell_a" => "i", "nv_a" => 4,
                                    "ring_b" => "tgt_poly", "cell_b" => "j", "nv_b" => 4
                                )
                            );
                            args = Any["src_poly", "tgt_poly"]
                        )
                    ),
                    Dict{String, Any}(
                        "lhs" => "A_j",
                        "rhs" => _bi_agg(
                            Any["j"], ranges_ij,
                            _bi_index("A_ij", "i", "j"); filter = sliver, args = Any["A_ij"]
                        )
                    ),
                    Dict{String, Any}(
                        "lhs" => "W_ij",
                        "rhs" => _bi_agg(
                            Any["i", "j"], ranges_ij,
                            Dict{String, Any}(
                                "op" => "/",
                                "args" => Any[
                                    _bi_index("A_ij", "i", "j"),
                                    _bi_index("A_j", "j"),
                                ]
                            );
                            filter = sliver, args = Any["A_ij", "A_j"]
                        )
                    ),
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "D", "args" => Any["x"], "wrt" => "t"),
                        "rhs" => 0.0
                    ),
                ]
            )
        )
    )
end

@testset "BuildInspection — per-pair regrid setup arrays (rational areas)" begin
    doc = _bi_regrid_doc()
    f!, u0, p, tspan, var_map, rep = EarthSciAST.Internal.build(doc)
    insp = rep.products

    @test issubset(Set(["Regrid.A_ij", "Regrid.A_j", "Regrid.W_ij"]), Set(keys(insp.setup_arrays)))
    A = insp.setup_arrays["Regrid.A_ij"]
    Aj = insp.setup_arrays["Regrid.A_j"]
    W = insp.setup_arrays["Regrid.W_ij"]
    @test size(A) == (9, 4) && size(W) == (9, 4) && size(Aj) == (4,)

    # Hand-derived exact expectation (the ESD manifest reference_weights
    # triples): [i, j, area] with corner 1.0 / edge 0.5 / center 0.25.
    expected_A = zeros(9, 4)
    for (i, j, a) in [
            (1, 1, 1.0), (2, 1, 0.5), (4, 1, 0.5), (5, 1, 0.25),
            (3, 2, 1.0), (2, 2, 0.5), (6, 2, 0.5), (5, 2, 0.25),
            (7, 3, 1.0), (4, 3, 0.5), (8, 3, 0.5), (5, 3, 0.25),
            (9, 4, 1.0), (6, 4, 0.5), (8, 4, 0.5), (5, 4, 0.25),
        ]
        expected_A[i, j] = a
    end
    @test isapprox(A, expected_A; atol = 1.0e-12)
    @test all(a -> isapprox(a, 2.25; atol = 1.0e-12), Aj)   # 1 + 0.5 + 0.5 + 0.25
    @test isapprox(W, expected_A ./ 2.25; atol = 1.0e-12)
    # Partition of unity from the exposed matrix itself.
    @test all(j -> isapprox(sum(W[:, j]), 1.0; atol = 4eps()), 1:4)

    # The registry + observed map are exposed too.
    @test haskey(insp.const_arrays, "Regrid.src_poly")
    @test haskey(insp.const_arrays, "Regrid.A_ij")     # setup arrays register as const arrays
    @test insp.observed_exprs isa Dict{String, EarthSciAST.ASTExpr}

    # A field `ic` reads a setup array as the right-hand side does (the build's
    # one storage precedence), not only the caller's arrays.
    let doc2 = _bi_regrid_doc()
        m = doc2["models"]["Regrid"]
        m["variables"]["y"] = Dict("type" => "unknown", "shape" => Any["tgt_cells"])
        push!(
            m["equations"],
            Dict{String, Any}(
                "lhs" => Dict("op" => "ic", "args" => Any["y"]), "rhs" => "A_j"
            ),
            Dict{String, Any}(
                "lhs" => _bi_agg(
                    Any["j"], Dict{String, Any}("j" => Dict("from" => "tgt_cells")),
                    Dict("op" => "D", "args" => Any[_bi_index("y", "j")], "wrt" => "t")
                ),
                "rhs" => _bi_agg(
                    Any["j"], Dict{String, Any}("j" => Dict("from" => "tgt_cells")), 0.0
                )
            )
        )
        _, uy, _, _, vmy = EarthSciAST.Internal.build(doc2)
        @test all(j -> isapprox(uy[vmy["Regrid.y[$j]"]], 2.25; atol = 1.0e-12), 1:4)
    end

    # Observability is inert: a Problem built with a public record has the same
    # right-hand side and layout.
    insp_pub = BuildInspection()
    prob = esm_problem(_bi_regrid_doc(), tspan; inspect = insp_pub)
    f2!, u02, p2, tspan2, var_map2 = prob.f!, prob.u0, prob.p, prob.tspan, prob.var_map
    @test u02 == u0 && var_map2 == var_map && tspan2 == tspan
    du = similar(u0); du2 = similar(u02)
    f!(du, u0, p, 0.0); f2!(du2, u02, p2, 0.0)
    @test du == du2
    # The public record is the build's own products, and describes one build.
    @test insp_pub.setup_arrays["Regrid.A_ij"] == A
    @test compiler_report(insp_pub) === compiler_report(prob)
    @test_throws ArgumentError esm_problem(_bi_regrid_doc(), tspan; inspect = insp_pub)
end

# ---------------------------------------------------------------------------
# Ragged keyed-factor evaluation (MPAS miniature): 2 cells, 3 edges, CSR
# valences [2, 3]. div_c = Σ_k sgn(c,k) * F(edgesOnCell(c,k)) with F = 10·e:
#   div_1 = F1 - F2 = -10;  div_2 = F3 + F1 - F2 = 20.
# `F` is a bare-name ALIAS of the const-op `F0` (the mesh re-exposure contract);
# `D(u) = div` exercises the whole-array lift → index(aggregate, cell) →
# ragged expression-position expansion; the tests block asserts DIRECTLY on
# the `div` observed (§6.6.5 observed assertion) and on u(1).
# ---------------------------------------------------------------------------
function _bi_ragged_doc()
    csr = Dict{String, Any}(
        "c" => Dict("from" => "cells"),
        "k" => Dict{String, Any}("from" => "edges_of_cell", "of" => Any["c"])
    )
    div_expr = _bi_agg(
        Any["c"], csr,
        Dict{String, Any}(
            "op" => "*", "args" => Any[
                _bi_index("sgn", "c", "k"),
                _bi_index("F", _bi_index("edgesOnCell", "c", "k")),
            ]
        );
        args = Any["sgn", "edgesOnCell", "F"]
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict(
            "name" => "build_inspection_ragged",
            "description" => "2-cell ragged CSR contraction miniature"
        ),
        "index_sets" => Dict{String, Any}(
            "cells" => Dict("kind" => "interval", "size" => 2),
            "edges" => Dict("kind" => "interval", "size" => 3),
            "maxE" => Dict("kind" => "interval", "size" => 3),
            "edges_of_cell" => Dict{String, Any}(
                "kind" => "ragged", "of" => Any["cells"],
                "offsets" => "nEdgesOnCell", "values" => "edgesOnCell"
            )
        ),
        # esm 1.0.0: the const factors, the bare-name alias and `div` are all
        # `unknown`s, each defined by an equation.
        "models" => Dict{String, Any}(
            "Div" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "nEdgesOnCell" => Dict("type" => "unknown", "shape" => Any["cells"]),
                    "edgesOnCell" => Dict("type" => "unknown", "shape" => Any["cells", "maxE"]),
                    "sgn" => Dict("type" => "unknown", "shape" => Any["cells", "maxE"]),
                    "F0" => Dict("type" => "unknown", "shape" => Any["edges"]),
                    "F" => Dict(
                        "type" => "unknown", "shape" => Any["edges"],
                        "description" => "bare-name alias of the const factor (keyed-factor re-exposure)"
                    ),
                    "div" => Dict("type" => "unknown", "shape" => Any["cells"]),
                    "u" => Dict("type" => "unknown", "shape" => Any["cells"], "default" => 0.0)
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => "nEdgesOnCell",
                        "rhs" => Dict("op" => "const", "args" => Any[], "value" => Any[2, 3])
                    ),
                    Dict{String, Any}(
                        "lhs" => "edgesOnCell",
                        "rhs" => Dict(
                            "op" => "const", "args" => Any[],
                            "value" => Any[Any[1, 2, 0], Any[3, 1, 2]]
                        )
                    ),
                    Dict{String, Any}(
                        "lhs" => "sgn",
                        "rhs" => Dict(
                            "op" => "const", "args" => Any[],
                            "value" => Any[Any[1, -1, 0], Any[1, 1, -1]]
                        )
                    ),
                    Dict{String, Any}(
                        "lhs" => "F0",
                        "rhs" => Dict(
                            "op" => "const", "args" => Any[],
                            "value" => Any[10.0, 20.0, 30.0]
                        )
                    ),
                    Dict{String, Any}("lhs" => "F", "rhs" => "F0"),
                    Dict{String, Any}("lhs" => "div", "rhs" => div_expr),
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"),
                        "rhs" => "div"
                    ),
                ],
                "tests" => Any[
                    Dict{String, Any}(
                        "id" => "ragged_gather",
                        "time_span" => Dict("start" => 0.0, "end" => 1.0),
                        "assertions" => Any[
                            Dict{String, Any}(
                                "variable" => "div", "time" => 1.0, "expected" => 20.0,
                                "tolerance" => Dict("abs" => 1.0e-9), "reduce" => "max"
                            ),
                            Dict{String, Any}(
                                "variable" => "div", "time" => 1.0, "expected" => -10.0,
                                "tolerance" => Dict("abs" => 1.0e-9), "reduce" => "min"
                            ),
                            Dict{String, Any}(
                                "variable" => "u", "time" => 1.0, "expected" => 5.0,
                                "tolerance" => Dict("abs" => 1.0e-6), "reduce" => "mean"
                            ),
                        ]
                    ),
                ]
            )
        )
    )
end

@testset "ragged CSR contraction — expression position + observed assertion" begin
    doc = _bi_ragged_doc()

    # Direct build: du at the zero IC IS the ragged divergence.
    f!, u0, p, tspan, var_map, rep = EarthSciAST.Internal.build(doc)
    @test haskey(var_map, "Div.u[1]") && haskey(var_map, "Div.u[2]")
    du = similar(u0)
    f!(du, u0, p, 0.0)
    @test du[var_map["Div.u[1]"]] == -10.0
    @test du[var_map["Div.u[2]"]] == 20.0

    # Inspection: the const-op factors AND the bare alias are registered.
    insp = rep.products
    @test insp.const_arrays["Div.F"] == [10.0, 20.0, 30.0]
    @test insp.const_arrays["Div.nEdgesOnCell"] == [2.0, 3.0]
    @test haskey(insp.observed_exprs, "Div.div")

    # §6.6.5 end to end (flatten prefixes every name with "Div.", so this also
    # exercises the model-scope suffix resolution of the registry's bare
    # "nEdgesOnCell" offsets factor) — including the DIRECT observed assertion.
    #
    # The observed's contracted bound varies per output cell, so the build-time
    # cellwise evaluator has no compile-once form for it and takes the per-cell
    # resolve and compile under `:interpreter`. Under the strict default the
    # assertion reads it through the compiled observed program instead, and
    # must agree bit for bit.
    file = EarthSciAST.load_string(IOBuffer(JSON3.write(doc)))
    results = run_inline_tests(
        file; model_name = "Div", alg = OrdinaryDiffEqTsit5.Tsit5(),
        reltol = 1.0e-10, abstol = 1.0e-12, compiler = :interpreter
    )
    @test length(results) == 3
    for r in results
        @test r.passed
    end
    div_max = only(r for r in results if r.reduce == "max")
    div_min = only(r for r in results if r.reduce == "min")
    @test div_max.actual == 20.0
    @test div_min.actual == -10.0
    native = run_inline_tests(
        file; model_name = "Div", alg = OrdinaryDiffEqTsit5.Tsit5(),
        reltol = 1.0e-10, abstol = 1.0e-12
    )
    @test length(native) == 3
    for (rn, ri) in zip(native, results)
        @test rn.passed
        if ri.variable == "u"
            # The integrated state can differ by a few rounding bits.
            @test isapprox(rn.actual, ri.actual; rtol = 1.0e-12, atol = 1.0e-12)
        else
            @test rn.actual === ri.actual
        end
    end
end
