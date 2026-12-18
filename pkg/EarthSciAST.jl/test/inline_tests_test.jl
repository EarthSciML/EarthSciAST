# inline_tests — §6.6.5 coords point-sampling, integral reduce, and
# from_file reference evaluation (the three formerly-unsupported features),
# pinned to the cross-binding conventions shared 1:1 with the Python
# (tests/test_inline_tests.py) and Rust (src/inline_tests.rs) suites:
#
# 1. `coords` values are positions in 1-based INDEX space (fractional
#    allowed); sampling = nearest grid index, exact half-way ties round DOWN.
# 2. `integral` = uniform-cell Riemann sum under a UNIT total domain measure
#    per axis: Σ field / N_cells == mean.
# 3. `from_file` paths resolve relative to the .esm file's directory; v1
#    format is "json" (row-major nested array matching the field's shape).
#
# The shared executable fixture tests/spatial/pde_inline_assertions_exec.esm
# is consumed by all three binding suites on identical input.

using Test
using EarthSciAST
import JSON3
import OrdinaryDiffEqTsit5
# `_pick_solver` finds Rodas5P through `Base.loaded_modules`; the stiff
# pick below needs it loaded even when this file runs on its own.
import OrdinaryDiffEqRosenbrock
const _PIT_ESS = EarthSciAST

const _PIT_N = 8

# Cell-center coordinates x_i = (i - 1/2)/N over the `x` index set — the
# §9.7 grid-geometry aggregate shape (post-import expansion).
_pit_x_coord_aggregate() = Dict{String, Any}(
    "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
    "ranges" => Dict{String, Any}("i" => Dict("from" => "x")),
    "expr" => Dict{String, Any}(
        "op" => "*",
        "args" => Any[
            Dict("op" => "-", "args" => Any["i", 0.5]),
            Dict("op" => "/", "args" => Any[1, _PIT_N]),
        ]
    )
)

_pit_cos_pi_x() = Dict{String, Any}(
    "op" => "cos",
    "args" => Any[
        Dict{String, Any}(
            "op" => "*",
            "args" => Any[Float64(pi), _pit_x_coord_aggregate()]
        ),
    ]
)

# A lifted field decay model du_i/dt = -u_i seeded by the coordinate
# expression ic(u) = cos(pi x_i); exact solution e^{-t} cos(pi x_i). The
# same document the Python / Rust suites are built on; `assertions` is
# spliced into the single inline test.
function _pit_decay_doc(assertions::Vector)
    idx = Dict{String, Any}("op" => "index", "args" => Any["u", "i"])
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pde_inline_decay"),
        "index_sets" => Dict{String, Any}(
            "x" => Dict("kind" => "interval", "size" => _PIT_N)
        ),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "u" => Dict(
                        "type" => "unknown", "units" => "1",
                        "shape" => Any["x"]
                    )
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "ic", "args" => Any["u"]),
                        "rhs" => _pit_cos_pi_x()
                    ),
                    Dict{String, Any}(
                        "lhs" => Dict{String, Any}(
                            "op" => "faq", "args" => Any[],
                            "output_idx" => Any["i"],
                            "ranges" => Dict{String, Any}("i" => Any[1, _PIT_N]),
                            "expr" => Dict{String, Any}(
                                "op" => "D", "args" => Any[idx],
                                "wrt" => "t"
                            )
                        ),
                        "rhs" => Dict{String, Any}(
                            "op" => "faq", "args" => Any[],
                            "output_idx" => Any["i"],
                            "ranges" => Dict{String, Any}("i" => Any[1, _PIT_N]),
                            "expr" => Dict{String, Any}(
                                "op" => "*",
                                "args" => Any[-1, idx]
                            )
                        )
                    ),
                ],
                "tests" => Any[
                    Dict{String, Any}(
                        "id" => "decay",
                        "time_span" => Dict("start" => 0.0, "end" => 1.0),
                        "assertions" => Any[assertions...]
                    ),
                ]
            )
        )
    )
end

_pit_load(doc) = _PIT_ESS.load_string(IOBuffer(JSON3.write(doc)))

# `compiler=:interpreter`: the fixture's `ic(u) ~ cos(pi x)` is a
# coordinate expression, which the seed lowers once per cell — a construction-
# time tree walk per cell that the strict `native` refuses (API_SPEC §5.8).
# The subject here is assertion semantics (coords sampling, `reduce`, `time`),
# not which compiler ran, so the reference evaluator is the right one to
# measure them under; `compiler_selection_test.jl` pins the refusal itself.
_pit_run(file; kwargs...) = run_inline_tests(
    file; model_name = "M",
    alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14,
    compiler = :interpreter, kwargs...
)

_pit_coords_assert(coords; time = 0.0, expected = 0.0, abs_tol = 1.0e-9, var = "u") =
    Dict{String, Any}(
    "variable" => var, "time" => time, "expected" => expected,
    "tolerance" => Dict("abs" => abs_tol),
    "coords" => Dict{String, Any}(coords...)
)

@testset "field_reduce integral — unit-measure Riemann sum (== mean)" begin
    f = [1.0, 2.0, 3.0]
    @test field_reduce("integral", f) == 2.0
    @test field_reduce("integral", f) == field_reduce("mean", f)
    # Non-symmetric field: Σ/N, NOT the bare sum.
    g = [(i - 0.5) / 8 for i in 1:8]
    @test field_reduce("integral", g) == 0.5
    @test_throws ArgumentError field_reduce("integral", Float64[])
end

@testset "coords sampling — nearest index, exact ties round DOWN" begin
    u3 = cos(pi * 2.5 / _PIT_N)
    u6 = cos(pi * 5.5 / _PIT_N)
    u8 = cos(pi * 7.5 / _PIT_N)
    file = _pit_load(
        _pit_decay_doc(
            Any[
                _pit_coords_assert(["x" => 3]; expected = u3),
                _pit_coords_assert(["x" => 3.5]; expected = u3),   # tie → lower index 3
                _pit_coords_assert(["x" => 2.5]; expected = cos(pi * 1.5 / _PIT_N)), # tie → 2
                _pit_coords_assert(["x" => 5.6]; expected = u6),   # nearest → 6
                _pit_coords_assert(["x" => 8.5]; expected = u8),   # tie at top edge → 8
                _pit_coords_assert(
                    ["x" => 3]; time = 1.0, expected = exp(-1.0) * u3,
                    abs_tol = 1.0e-8
                ),
            ]
        )
    )
    results = _pit_run(file)
    @test length(results) == 6
    for r in results
        @test r.passed
        @test r.status == EarthSciAST.PASS   # shared AssertionStatus enum
        @test r.reduce === nothing
    end
    @test results[1].actual == results[2].actual
end

@testset "coords validation rejections" begin
    file = _pit_load(
        _pit_decay_doc(
            Any[
                _pit_coords_assert(["y" => 1.0]),
                _pit_coords_assert(["x" => 0.4]),   # → index 0
                _pit_coords_assert(["x" => 8.6]),   # → index 9
            ]
        )
    )
    results = _pit_run(file)
    @test length(results) == 3
    @test all(r -> !r.passed && r.actual === nothing, results)
    # Evaluation failures are ERROR (not FAIL) and surface the typed
    # InlineTestError through showerror.
    @test all(r -> r.status == EarthSciAST.ERROR, results)
    @test occursin("InlineTestError", results[1].message)
    # One code for all three faults (esm-spec §6.6.5 convention 1), the one
    # `validate()` reports them under.
    @test all(r -> r.code == "assertion_coords_invalid", results)
    @test occursin("coords key 'y' is not an index set", results[1].message)
    @test occursin("outside 1..8", results[2].message)
    @test occursin("resolves to index 0", results[2].message)
    @test occursin("resolves to index 9", results[3].message)

    # coords on a scalar (0-D) variable is ill-formed per §6.6.5.
    scalar_doc = Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "scalar_coords"),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "z" => Dict(
                        "type" => "unknown", "units" => "1",
                        "default" => 1.0
                    )
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "D", "args" => Any["z"], "wrt" => "t"),
                        "rhs" => 0.0
                    ),
                ],
                "tests" => Any[
                    Dict{String, Any}(
                        "id" => "scalar",
                        "time_span" => Dict("start" => 0.0, "end" => 1.0),
                        "assertions" => Any[
                            _pit_coords_assert(
                                ["x" => 1.0];
                                time = 1.0, var = "z"
                            ),
                        ]
                    ),
                ]
            )
        )
    )
    sres = _pit_run(_pit_load(scalar_doc))
    @test length(sres) == 1
    @test !sres[1].passed
    @test occursin("requires a spatially-shaped variable", sres[1].message)

    # coords + reduce is rejected at load (Assertion constructor).
    bad = _pit_decay_doc(
        Any[
            Dict{String, Any}(
                "variable" => "u", "time" => 0.0, "expected" => 0.0,
                "coords" => Dict("x" => 1), "reduce" => "mean"
            ),
        ]
    )
    @test_throws Exception _pit_load(bad)
end

# A 2-D doc du_ij/dt = 1 with u(0) = 0, so u(t) = t everywhere: pins the
# strict-subset rule — pinning only `x` is legal iff `y` is singleton.
function _pit_2d_doc(ny::Int)
    idx = Dict{String, Any}("op" => "index", "args" => Any["u", "i", "j"])
    ranges = Dict{String, Any}("i" => Any[1, 4], "j" => Any[1, ny])
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pde_inline_2d"),
        "index_sets" => Dict{String, Any}(
            "x" => Dict("kind" => "interval", "size" => 4),
            "y" => Dict("kind" => "interval", "size" => ny)
        ),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "u" => Dict(
                        "type" => "unknown", "units" => "1",
                        "shape" => Any["x", "y"]
                    )
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "ic", "args" => Any["u"]),
                        "rhs" => 0.0
                    ),
                    Dict{String, Any}(
                        "lhs" => Dict{String, Any}(
                            "op" => "faq", "args" => Any[],
                            "output_idx" => Any["i", "j"], "ranges" => ranges,
                            "expr" => Dict{String, Any}(
                                "op" => "D", "args" => Any[idx],
                                "wrt" => "t"
                            )
                        ),
                        "rhs" => Dict{String, Any}(
                            "op" => "faq", "args" => Any[],
                            "output_idx" => Any["i", "j"], "ranges" => ranges,
                            "expr" => 1.0
                        )
                    ),
                ],
                "tests" => Any[
                    Dict{String, Any}(
                        "id" => "subset",
                        "time_span" => Dict("start" => 0.0, "end" => 1.0),
                        "assertions" => Any[
                            _pit_coords_assert(
                                ["x" => 2];
                                time = 1.0, expected = 1.0,
                                abs_tol = 1.0e-8
                            ),
                        ]
                    ),
                ]
            )
        )
    )
end

@testset "coords strict-subset pinning — singleton remainder only" begin
    ok = _pit_run(_pit_load(_pit_2d_doc(1)))
    @test length(ok) == 1
    @test ok[1].passed
    @test ok[1].actual ≈ 1.0 atol = 1.0e-8

    bad = _pit_run(_pit_load(_pit_2d_doc(3)))
    @test length(bad) == 1
    @test !bad[1].passed
    @test bad[1].code == "assertion_coords_invalid"
    @test occursin("coords leave axis 'y' (extent 3) unpinned", bad[1].message)
end

_pit_from_file_assert(refdict; reduce = "L2_error", abs_tol = 1.0e-12) =
    Dict{String, Any}(
    "variable" => "u", "time" => 0.0, "expected" => 0.0,
    "tolerance" => Dict("abs" => abs_tol), "reduce" => reduce,
    "reference" => Dict{String, Any}(refdict...)
)

@testset "from_file references — JSON snapshot relative to the .esm dir" begin
    mktempdir() do dir
        vals = [cos(pi * (i - 0.5) / _PIT_N) for i in 1:_PIT_N]
        write(joinpath(dir, "ref.json"), JSON3.write(vals))
        doc = _pit_decay_doc(
            Any[
                _pit_from_file_assert(["type" => "from_file", "path" => "ref.json"]),
                _pit_from_file_assert(
                    [
                        "type" => "from_file", "path" => "ref.json",
                        "format" => "json",
                    ]; reduce = "Linf_error"
                ),
            ]
        )
        prob = joinpath(dir, "prob.esm")
        write(prob, JSON3.write(doc))

        # Path input: base_dir defaults to the .esm file's directory.
        # `compiler=:interpreter` for the same reason `_pit_run` passes it: the
        # fixture seeds from a coordinate expression.
        results = run_inline_tests(
            prob; model_name = "M",
            alg = OrdinaryDiffEqTsit5.Tsit5(),
            reltol = 1.0e-12, abstol = 1.0e-14,
            compiler = :interpreter
        )
        @test length(results) == 2
        # Identical evaluation machinery seeded the ic, so the diff is 0.
        for r in results
            @test r.passed
            @test r.actual == 0.0
        end

        # EsmFile input: explicit base_dir resolves the same way.
        results2 = _pit_run(_pit_load(doc); base_dir = dir)
        @test all(r -> r.passed, results2)

        # Shape mismatch: 7 values for an 8-cell field.
        write(joinpath(dir, "short.json"), JSON3.write(vals[1:7]))
        short = _pit_run(
            _pit_load(
                _pit_decay_doc(
                    Any[
                        _pit_from_file_assert(
                            ["type" => "from_file", "path" => "short.json"]
                        ),
                    ]
                )
            ); base_dir = dir
        )
        @test !short[1].passed
        @test occursin(
            "shape mismatch along dimension 1: expected length 8, found 7",
            short[1].message
        )

        # Deeper nesting than the field's rank.
        write(joinpath(dir, "deep.json"), JSON3.write([[v] for v in vals]))
        deep = _pit_run(
            _pit_load(
                _pit_decay_doc(
                    Any[
                        _pit_from_file_assert(
                            ["type" => "from_file", "path" => "deep.json"]
                        ),
                    ]
                )
            ); base_dir = dir
        )
        @test !deep[1].passed
        @test occursin("expected a number", deep[1].message)

        # Missing file.
        missing_ = _pit_run(
            _pit_load(
                _pit_decay_doc(
                    Any[
                        _pit_from_file_assert(
                            ["type" => "from_file", "path" => "nope.json"]
                        ),
                    ]
                )
            ); base_dir = dir
        )
        @test !missing_[1].passed
        @test occursin("file not found", missing_[1].message)

        # v1 supports json only.
        nc = _pit_run(
            _pit_load(
                _pit_decay_doc(
                    Any[
                        _pit_from_file_assert(
                            [
                                "type" => "from_file", "path" => "ref.json",
                                "format" => "netcdf",
                            ]
                        ),
                    ]
                )
            ); base_dir = dir
        )
        @test !nc[1].passed
        @test occursin("format 'netcdf' is not supported", nc[1].message)
    end
end

# A COMPUTED array observed `scaled = mult * base` of arbitrary rank over a
# const `base`, plus a trivial state `u` (D(u) = scaled) so the solve runs.
# Asserting DIRECTLY on `scaled` drives `_observed_field`, whose cell sweep is
# a `CartesianIndices` comprehension: rank≥2 yields a Matrix, which must be
# flattened with `vec()` before sorting. Pins that and the row-major
# (lexicographic) cell mapping that pairs with the value layout.
#
# esm §6.3, §6.3.1: `base` and `scaled` are declared as plain `unknown`s and are
# made OBSERVED by their bare-variable-LHS equations below (`{"type":"unknown"}`
# plus `{"lhs":"<name>","rhs":E}` in the model's `equations`).
function _pit_observed_doc(
        sizes::Vector{Int}, mult::Float64, base_nested,
        assertions::Vector
    )
    R = length(sizes)
    dims = ["d$(k)" for k in 1:R]
    idxs = ["i$(k)" for k in 1:R]
    ranges = Dict{String, Any}(idxs[k] => Any[1, sizes[k]] for k in 1:R)
    index_base = Dict{String, Any}("op" => "index", "args" => Any["base", idxs...])
    scaled_expr = Dict{String, Any}(
        "op" => "faq", "semiring" => "sum_product",
        "output_idx" => Any[idxs...], "ranges" => ranges, "args" => Any["base"],
        "expr" => Dict{String, Any}("op" => "*", "args" => Any[mult, index_base])
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pde_inline_observed_rankN"),
        "index_sets" => Dict{String, Any}(
            dims[k] => Dict("kind" => "interval", "size" => sizes[k]) for k in 1:R
        ),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "base" => Dict("type" => "unknown", "shape" => Any[dims...]),
                    "scaled" => Dict("type" => "unknown", "shape" => Any[dims...]),
                    "u" => Dict(
                        "type" => "unknown", "shape" => Any[dims...],
                        "default" => 0.5
                    )
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => "base",
                        "rhs" => Dict(
                            "op" => "const", "args" => Any[],
                            "value" => base_nested
                        )
                    ),
                    Dict{String, Any}("lhs" => "scaled", "rhs" => scaled_expr),
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"),
                        "rhs" => "scaled"
                    ),
                ],
                "tests" => Any[
                    Dict{String, Any}(
                        "id" => "observed_rankN",
                        "time_span" => Dict("start" => 0.0, "end" => 1.0),
                        "assertions" => Any[assertions...]
                    ),
                ]
            )
        )
    )
end

_pit_obs_reduce(kind, expected; var = "scaled", time = 0.5, abs_tol = 1.0e-9) =
    Dict{String, Any}(
    "variable" => var, "time" => time, "reduce" => kind,
    "expected" => expected, "tolerance" => Dict("abs" => abs_tol)
)
_pit_obs_coords(coords, expected; var = "scaled", time = 0.5, abs_tol = 1.0e-9) =
    Dict{String, Any}(
    "variable" => var, "time" => time,
    "coords" => Dict{String, Any}(coords...),
    "expected" => expected, "tolerance" => Dict("abs" => abs_tol)
)

@testset "rank-2 array observed — §6.6.5 materialization (regression: sort! dims)" begin
    # base[i,j] row-major; scaled = 1.5 * base.
    base = Any[Any[0.5, 1.5, 2.5], Any[3.5, 4.5, 5.5]]
    doc = _pit_observed_doc(
        [2, 3], 1.5, base, Any[
            _pit_obs_reduce("max", 8.25),                    # 1.5 * 5.5
            _pit_obs_reduce("min", 0.75),                    # 1.5 * 0.5
            _pit_obs_coords(["d1" => 2, "d2" => 1], 5.25),   # 1.5 * base[2,1]=3.5
            _pit_obs_coords(["d1" => 1, "d2" => 3], 3.75),   # 1.5 * base[1,3]=2.5
            _pit_obs_coords(["d1" => 2, "d2" => 3], 8.25),   # top corner
            _pit_obs_coords(["d1" => 1, "d2" => 1], 0.75),   # first cell
        ]
    )
    results = _pit_run(_pit_load(doc))
    @test length(results) == 6
    for r in results
        @test r.passed
        @test r.message == ""
    end
    # coords row-major mapping is exact (not merely within tolerance).
    @test results[3].actual == 5.25
    @test results[4].actual == 3.75
end

@testset "rank-3 array observed — vec() fix is rank-agnostic" begin
    # base[i,j,k] row-major over a 2x2x2 cube; scaled = 1.5 * base.
    base = Any[
        Any[Any[0.5, 1.5], Any[2.5, 3.5]],
        Any[Any[4.5, 5.5], Any[6.5, 7.5]],
    ]
    doc = _pit_observed_doc(
        [2, 2, 2], 1.5, base, Any[
            _pit_obs_reduce("max", 11.25),                              # 1.5 * 7.5
            _pit_obs_reduce("min", 0.75),                               # 1.5 * 0.5
            _pit_obs_coords(["d1" => 2, "d2" => 1, "d3" => 2], 8.25),   # base[2,1,2]=5.5
            _pit_obs_coords(["d1" => 1, "d2" => 2, "d3" => 1], 3.75),   # base[1,2,1]=2.5
        ]
    )
    results = _pit_run(_pit_load(doc))
    @test length(results) == 4
    for r in results
        @test r.passed
    end
    @test results[3].actual == 8.25
    @test results[4].actual == 3.75
end

# A parameter-dependent array observed `scaled = k * base` (k a PARAMETER,
# default 1.5) asserted DIRECTLY. Before the build-time cellwise parameter
# binding, `_observed_field` re-evaluated `scaled` with only the const-array
# registry in scope, so the bare `k` raised E_TREEWALK_UNBOUND_VARIABLE — a
# rank-2 parameter-dependent observed could not be asserted at all. STATE stays
# out of scope (an observed that reads a state still errors). Mirrors the
# tests/conformance/pde_inline_observed_param_rank2 fixture.
function _pit_param_observed_doc(assertions::Vector)
    idx = Dict{String, Any}("op" => "index", "args" => Any["base", "i", "j"])
    scaled_expr = Dict{String, Any}(
        "op" => "faq", "semiring" => "sum_product",
        "output_idx" => Any["i", "j"],
        "ranges" => Dict{String, Any}("i" => Any[1, 2], "j" => Any[1, 3]),
        "args" => Any["base"],
        "expr" => Dict{String, Any}("op" => "*", "args" => Any["k", idx])
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "pde_inline_param_observed"),
        "index_sets" => Dict{String, Any}(
            "d1" => Dict("kind" => "interval", "size" => 2),
            "d2" => Dict("kind" => "interval", "size" => 3)
        ),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "k" => Dict("type" => "parameter", "default" => 1.5),
                    # esm 1.0.0: observed unknowns, defined by the bare-variable-LHS
                    # equations below rather than by a variable `expression`.
                    "base" => Dict("type" => "unknown", "shape" => Any["d1", "d2"]),
                    "scaled" => Dict("type" => "unknown", "shape" => Any["d1", "d2"]),
                    "u" => Dict(
                        "type" => "unknown", "shape" => Any["d1", "d2"],
                        "default" => 0.5
                    )
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => "base",
                        "rhs" => Dict(
                            "op" => "const", "args" => Any[],
                            "value" => Any[Any[0.5, 1.5, 2.5], Any[3.5, 4.5, 5.5]]
                        )
                    ),
                    Dict{String, Any}("lhs" => "scaled", "rhs" => scaled_expr),
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "D", "args" => Any["u"], "wrt" => "t"),
                        "rhs" => "scaled"
                    ),
                ],
                "tests" => Any[
                    Dict{String, Any}(
                        "id" => "param_observed",
                        "time_span" => Dict("start" => 0.0, "end" => 1.0),
                        "assertions" => Any[assertions...]
                    ),
                ]
            )
        )
    )
end

@testset "parameter-dependent array observed asserted directly (§6.6.5 param scope)" begin
    doc = _pit_param_observed_doc(
        Any[
            _pit_obs_reduce("max", 8.25),                    # 1.5 * 5.5
            _pit_obs_reduce("min", 0.75),                    # 1.5 * 0.5
            _pit_obs_coords(["d1" => 2, "d2" => 1], 5.25),   # 1.5 * base[2,1]=3.5
            _pit_obs_coords(["d1" => 1, "d2" => 3], 3.75),   # 1.5 * base[1,3]=2.5
        ]
    )
    results = _pit_run(_pit_load(doc))
    @test length(results) == 4
    for r in results
        @test r.passed
        @test r.message == ""
    end
    @test results[3].actual == 5.25
    @test results[4].actual == 3.75
end

@testset "inline-Expression §6.6.5 reference loaded from file (parse fix)" begin
    # A JSON3-loaded inline reference is an `AbstractDict`; `coerce_assertion`
    # must not misclassify it as `from_file`, or `run_inline_tests` rejects it
    # ("unsupported `reference` shape Dict"). At t=0 the cos(pi x)
    # ic exactly equals the cos(pi x) analytic reference → relative L2 ≈ 0.
    file = _pit_load(
        _pit_decay_doc(
            Any[
                Dict{String, Any}(
                    "variable" => "u", "time" => 0.0, "expected" => 0.0,
                    "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "L2_error",
                    "reference" => _pit_cos_pi_x()
                ),
            ]
        )
    )
    results = _pit_run(file)
    @test length(results) == 1
    @test results[1].passed
    @test results[1].actual < 1.0e-12
end

@testset "inline-test references resolve expression templates and their named ranges" begin
    doc = _pit_decay_doc(
        Any[
            Dict{String, Any}(
                "variable" => "u", "time" => 0.0, "expected" => 0.0,
                "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "L2_error",
                "reference" => Dict{String, Any}(
                    "op" => "apply_expression_template", "args" => Any[], "name" => name,
                    "bindings" => Dict{String, Any}()
                )
            ) for name in ("profile", "contracted_profile")
        ]
    )
    phase = Dict(
        "op" => "*", "args" => Any[
            Float64(pi), Dict(
                "op" => "/", "args" => Any[
                    Dict("op" => "-", "args" => Any["k", 0.5]), _PIT_N,
                ]
            ),
        ]
    )
    contracted = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => ["i"],
        "ranges" => Dict("i" => Dict("from" => "x"), "k" => Dict("from" => "x")),
        "filter" => Dict("op" => "==", "args" => ["i", "k"]),
        "expr" => Dict("op" => "cos", "args" => Any[phase])
    )
    doc["models"]["M"]["expression_templates"] = Dict(
        "profile" => Dict("params" => Any[], "body" => _pit_cos_pi_x()),
        "contracted_profile" => Dict("params" => Any[], "body" => contracted)
    )
    rows = _pit_run(_pit_load(doc))
    @test length(rows) == 2
    @test all(row -> row.passed && row.actual < 1.0e-12, rows)
end

@testset "AssertionResult status enum + JUnit emission" begin
    # A doc with one passing and one failing assertion: statuses must be the
    # shared AssertionStatus values, `passed` must mirror `status == PASS`,
    # and the results must ride the same JUnit path as the MTK runner.
    u3 = cos(pi * 2.5 / _PIT_N)
    file = _pit_load(
        _pit_decay_doc(
            Any[
                _pit_coords_assert(["x" => 3]; expected = u3),          # PASS
                _pit_coords_assert(["x" => 3]; expected = u3 + 1.0),    # FAIL (wrong value)
                _pit_coords_assert(["y" => 1.0]),                     # ERROR (bad coords)
            ]
        )
    )
    results = _pit_run(file)
    @test length(results) == 3
    @test results[1].status == EarthSciAST.PASS
    @test results[1].passed
    @test results[2].status == EarthSciAST.FAIL
    @test !results[2].passed
    @test results[2].actual !== nothing
    @test results[3].status == EarthSciAST.ERROR
    @test !results[3].passed

    mktempdir() do tmp
        xml_path = joinpath(tmp, "pde_report.xml")
        write_junit_xml(results, xml_path; file = "pde_inline_decay.esm")
        content = read(xml_path, String)
        @test occursin("<testsuites", content)
        @test occursin("pde_inline_decay.esm::M", content)
        @test occursin("<failure", content)
        @test occursin("<error", content)
    end
end

@testset "shared fixture — tests/spatial/pde_inline_assertions_exec.esm" begin
    fixture = joinpath(
        @__DIR__, "..", "..", "..", "tests", "spatial",
        "pde_inline_assertions_exec.esm"
    )
    @test isfile(fixture)
    # `compiler=:interpreter`: this fixture seeds from a coordinate expression,
    # which the strict `native` refuses (API_SPEC §5.8) — see `_pit_run`.
    results = run_inline_tests(
        fixture; model_name = "M",
        alg = OrdinaryDiffEqTsit5.Tsit5(),
        reltol = 1.0e-12, abstol = 1.0e-14,
        compiler = :interpreter
    )
    @test length(results) == 7
    for r in results
        @test r.passed
    end
    # The two tie-sampling coords assertions hit the SAME cell.
    @test results[1].actual == results[2].actual
    # integral == mean == 0 for the symmetric cosine field.
    @test abs(results[5].actual) < 1.0e-12
    # from_file error norms are ~0 against the committed exact snapshot.
    @test results[6].actual < 1.0e-12
    @test results[7].actual < 1.0e-12
end

# ---------------------------------------------------------------------------
# Issue #408 — a §6.6.5 assertion `reference` must read a MOUNTED SUBSYSTEM's
# parameter under the mount-relative spelling its own EQUATIONS use.
#
# The defect: inside one model, `sub.g` resolved in every equation but not in a
# test assertion's `reference`, where it raised an unbound-variable error. Only
# the model-qualified `P.sub.g` worked there, because the reference scope
# aliased the flattened `P.sub.g` to its bare tail `g` and to nothing in
# between. Two scopes in one document disagreed about what `sub.g` means, with
# the assertion's the narrower and nothing saying so.
#
# The mount-relative spelling is the one that must work: it is what a component
# writes, and the only spelling a mount edge rewrites. The model-qualified form
# is NOT rewritten, so a component whose test references `P.sub.g` stops
# resolving the moment it is mounted under any key but `P`.
# ---------------------------------------------------------------------------

const _PIT_MOUNT_FIXTURE = joinpath(
    @__DIR__, "..", "..", "..", "tests", "valid",
    "inline_test_reference_mount_name.esm"
)

@testset "shared fixture — tests/valid/inline_test_reference_mount_name.esm" begin
    @test isfile(_PIT_MOUNT_FIXTURE)
    results = run_inline_tests(
        _PIT_MOUNT_FIXTURE; model_name = "P",
        alg = OrdinaryDiffEqTsit5.Tsit5(),
        reltol = 1.0e-12, abstol = 1.0e-14
    )
    @test length(results) == 4
    for r in results
        @test r.passed
        r.passed || @info "assertion failed" r.test_id r.assertion_idx r.message
    end
    # Assertion 1 spells the constant `sub.g`, assertion 3 spells the same
    # constant `P.sub.g`. One parameter, one number.
    @test results[1].actual == results[3].actual
    @test results[1].actual == 0.5   # |1 - 2| / 2 over three uniform cells
    # Assertion 4 is SCOPED (`variable: "R.v"`), so the OWNER of the assertion —
    # and of its reference scope — is `R`, not the component whose `tests` block
    # holds it. The same `sub.g` spelling therefore names R's 7, giving
    # |1 - 7| = 6; resolving it in P's namespace would give |1 - 2| = 1. Every
    # other per-component lookup a scoped assertion makes (shape, state,
    # observed) already reads the owner, and this pins the reference to the same
    # component. Before issue #408 the spelling was unbound here outright, so
    # this is a NEW behaviour rather than a preserved one.
    @test results[4].actual == 6.0
end

@testset "a typo near a mounted parameter stays unbound (#408)" begin
    # The negative control: widening the reference scope to the unambiguous
    # dotted SUFFIXES of a flattened name must not weaken it into binding
    # anything that merely looks qualified. A name that is a suffix of no
    # flattened name stays UNBOUND, so a typo errors rather than quietly
    # reducing against a zero field.
    raw = JSON3.read(read(_PIT_MOUNT_FIXTURE, String), Dict{String, Any})
    for typo in ("sub.gg", "nope.g", "gg")
        doc = JSON3.read(JSON3.write(raw), Dict{String, Any})
        test1 = doc["models"]["P"]["tests"][1]
        test1["assertions"] = [test1["assertions"][1]]
        test1["assertions"][1]["reference"] = typo
        doc["models"]["P"]["tests"] = [test1]
        results = run_inline_tests(
            _pit_load(doc); model_name = "P",
            alg = OrdinaryDiffEqTsit5.Tsit5(),
            reltol = 1.0e-12, abstol = 1.0e-14
        )
        @test length(results) == 1
        @test !results[1].passed
        @test occursin(typo, something(results[1].message, ""))
    end
end

@testset "param scope aliases every unambiguous dotted suffix (#408)" begin
    # The scope rule itself: the OWNING component's relative spelling, plus
    # every globally unambiguous dotted suffix (esm-spec §6.6.2 rule 3, reused
    # by §6.6.5).
    @test _PIT_ESS._param_scope_with_aliases(Dict("P.sub.g" => 2.0, "P.k" => 1.0), "P") ==
        Dict("P.sub.g" => 2.0, "sub.g" => 2.0, "g" => 2.0, "P.k" => 1.0, "k" => 1.0)
    # Two mounts of one subsystem, and the test belongs to NEITHER: `sub.g` and
    # `g` are carried by BOTH, so neither binds and a reference meaning one of
    # them must qualify.
    ambiguous = Dict("A.sub.g" => 1.0, "B.sub.g" => 2.0)
    @test _PIT_ESS._param_scope_with_aliases(ambiguous, "C") == ambiguous
    # …but the OWNER's own `sub.g` is never ambiguous, however many siblings
    # mount a `sub` of their own. This is the coupling-document shape of issue
    # #408, which the globally-unambiguous suffix rule alone does not reach.
    @test _PIT_ESS._param_scope_with_aliases(ambiguous, "A")["sub.g"] == 1.0
    @test _PIT_ESS._param_scope_with_aliases(ambiguous, "B")["sub.g"] == 2.0
    # A real flattened name is never shadowed by another name's alias.
    @test _PIT_ESS._param_scope_with_aliases(
        Dict("A.sub.g" => 1.0, "sub.g" => 7.0),
        "A"
    )["sub.g"] == 7.0
    # A name that is neither the owner's own nor a globally unambiguous suffix
    # is bound by nothing, which is what keeps a typo an error downstream.
    @test !haskey(_PIT_ESS._param_scope_with_aliases(Dict("P.sub.g" => 2.0), "P"), "sub.gg")
    # The owner-relative rule reaches a BARE tail too, and that widens the
    # §6.6.5 clash scope: `x` is the tail of two flattened names, so the old
    # globally-unambiguous-tail rule bound it for NOBODY, whereas the owner's
    # own `x` is unambiguous and is now in scope. A reference that mentions a
    # dimension named `x` free therefore now collides with it
    # (`bind_dimension_names`) where before it was silently wrapped.
    tails = Dict("P.x" => 1.0, "R.x" => 2.0)
    @test _PIT_ESS._param_scope_with_aliases(tails, "P")["x"] == 1.0
    @test _PIT_ESS._param_scope_with_aliases(tails, "R")["x"] == 2.0
    @test !haskey(_PIT_ESS._param_scope_with_aliases(tails, "Q"), "x")
end

# ---------------------------------------------------------------------------
# Issue #194 — reaction-system coverage and the per-document options hook
# ---------------------------------------------------------------------------

# A first-order decay written as a REACTION SYSTEM: A → B at rate k·[A], so
# A(t) = e^{-kt} and B(t) = 1 − e^{-kt} exactly.
#
# `reaction_systems` carries the same `tests` member `models` does (esm-spec
# §6.6), and this runner iterated `models` alone until issue #194 — so every
# assertion of a chemical mechanism was skipped, and skipped SILENTLY, since a
# component that produced no rows is indistinguishable in the result list from
# one that was never looked at.
_pit_reaction_decay_doc() = Dict{String, Any}(
    "esm" => "2.0.0",
    "metadata" => Dict("name" => "inline_test_reaction_system"),
    "reaction_systems" => Dict{String, Any}(
        "Decay" => Dict{String, Any}(
            "species" => Dict{String, Any}(
                "A" => Dict("units" => "mol/mol", "default" => 1.0),
                "B" => Dict("units" => "mol/mol", "default" => 0.0)
            ),
            "parameters" => Dict{String, Any}(
                "k" => Dict("units" => "1/s", "default" => 1.0)
            ),
            "reactions" => Any[
                Dict{String, Any}(
                    "id" => "R1",
                    "substrates" => Any[Dict("species" => "A", "stoichiometry" => 1)],
                    "products" => Any[Dict("species" => "B", "stoichiometry" => 1)],
                    "rate" => "k"
                ),
            ],
            "tests" => Any[
                Dict{String, Any}(
                    "id" => "decays",
                    "time_span" => Dict("start" => 0.0, "end" => 1.0),
                    "assertions" => Any[
                        Dict{String, Any}(
                            "variable" => "A", "time" => 1.0,
                            "expected" => exp(-1.0),
                            "tolerance" => Dict("rel" => 1.0e-6)
                        ),
                        Dict{String, Any}(
                            "variable" => "B", "time" => 1.0,
                            "expected" => 1.0 - exp(-1.0),
                            "tolerance" => Dict("rel" => 1.0e-6)
                        ),
                    ]
                ),
            ]
        )
    )
)

@testset "run_inline_tests covers reaction_systems (#194)" begin
    file = load_string(JSON3.write(_pit_reaction_decay_doc()))
    results = run_inline_tests(
        file; alg = OrdinaryDiffEqTsit5.Tsit5(),
        reltol = 1.0e-12, abstol = 1.0e-14
    )
    # Two assertions, both from a component that is NOT a `models` entry.
    @test length(results) == 2
    @test all(r -> r.model == "Decay", results)
    @test all(r -> r.container_kind === :reaction_system, results)
    @test [r.variable for r in results] == ["A", "B"]
    @test isapprox(results[1].actual, exp(-1.0); rtol = 1.0e-6)
    @test isapprox(results[2].actual, 1.0 - exp(-1.0); rtol = 1.0e-6)
    @test all(r -> r.passed, results)
end

# `D(y)/dt = T` from y(0) = 0, so y(1) = T exactly whatever T is. The
# assertion's `expected` is therefore a direct read-out of the T the run
# actually used — which is what makes it a probe for where an override came
# from.
function _pit_ramp_doc(expected::Float64; test_overrides = nothing)
    test = Dict{String, Any}(
        "id" => "ramp",
        "time_span" => Dict("start" => 0.0, "end" => 1.0),
        "assertions" => Any[
            Dict{String, Any}(
                "variable" => "y", "time" => 1.0, "expected" => expected,
                "tolerance" => Dict("rel" => 1.0e-9)
            ),
        ]
    )
    test_overrides === nothing || (test["parameter_overrides"] = test_overrides)
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "ramp"),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "T" => Dict("type" => "parameter", "units" => "1", "default" => 1.0),
                    "y" => Dict("type" => "unknown", "units" => "1", "default" => 0.0)
                ),
                "equations" => Any[
                    Dict{String, Any}(
                        "lhs" => Dict("op" => "D", "args" => Any["y"], "wrt" => "t"),
                        "rhs" => "T"
                    ),
                ],
                "tests" => Any[test]
            )
        )
    )
end

@testset "run_inline_tests options_for is consulted per document (#194)" begin
    # The issue's key ask: site policy lives in the CALLER. Two documents in one
    # directory, each needing a different parameter, and one callback that knows
    # which is which — with nothing document-specific reaching the runner.
    mktempdir() do tmp
        write(joinpath(tmp, "a.esm"), JSON3.write(_pit_ramp_doc(3.0)))
        write(joinpath(tmp, "b.esm"), JSON3.write(_pit_ramp_doc(7.0)))
        seeds = Dict("a.esm" => 3.0, "b.esm" => 7.0)
        # `options_for` is consulted BEFORE the document is loaded, so it is
        # asked about the unreadable file too; a corpus callback keyed on
        # basenames therefore needs a default, not an indexing error.
        options_for = path -> InlineTestOptions(
            alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14,
            parameter_overrides = Dict{String, Any}(
                "T" => get(seeds, basename(path), 1.0)
            )
        )
        # A DIRECTORY expands to the .esm files under it, sorted.
        results = run_inline_tests(tmp; options_for = options_for)
        @test length(results) == 2
        @test isapprox(results[1].actual, 3.0; rtol = 1.0e-9)
        @test isapprox(results[2].actual, 7.0; rtol = 1.0e-9)
        @test all(r -> r.passed, results)

        # Without the callback both documents run at T's default of 1.0 and
        # both assertions fail — the callback is load-bearing, not decorative.
        bare = run_inline_tests(
            tmp; alg = OrdinaryDiffEqTsit5.Tsit5(),
            reltol = 1.0e-12, abstol = 1.0e-14
        )
        @test !any(r -> r.passed, bare)

        # One bad file must not cost a corpus run every other file's verdicts —
        # and must not vanish either, which is indistinguishable from a pass.
        write(joinpath(tmp, "bad.esm"), "{ not json")
        batch = run_inline_tests(tmp; options_for = options_for)
        load_rows = filter(r -> r.test_id == "<load>", batch)
        @test length(load_rows) == 1
        @test load_rows[1].file == joinpath(tmp, "bad.esm")
        @test load_rows[1].container_kind === :file
        @test load_rows[1].container_name == load_rows[1].file
        @test load_rows[1].model == load_rows[1].file
        @test !load_rows[1].passed
        @test occursin("load failed", load_rows[1].message)
        @test count(r -> r.passed, batch) == 2
    end
end

@testset "run_inline_tests seed yields to the test's own override (#194)" begin
    # A seed supplies what the document left unsaid; it never overrules what the
    # document said. The test names T=5 and the caller seeds T=99, so y(1) = 5.
    file = load_string(
        JSON3.write(
            _pit_ramp_doc(5.0; test_overrides = Dict{String, Any}("T" => 5.0))
        )
    )
    results = run_inline_tests(
        [file];
        options_for = _doc -> InlineTestOptions(
            alg = OrdinaryDiffEqTsit5.Tsit5(), reltol = 1.0e-12, abstol = 1.0e-14,
            parameter_overrides = Dict{String, Any}("T" => 99.0)
        )
    )
    @test length(results) == 1
    @test isapprox(results[1].actual, 5.0; rtol = 1.0e-9)
    @test results[1].passed
end

# esm-spec §6.6.5: the free variables of an inline `reference` are the field's
# DIMENSION NAMES, bound per cell to the 1-based index position. The analytic
# cell-centre form with `x` free, a table lookup by `x`, and a gather that
# REBINDS `x` as its own loop symbol (which must not be wrapped a second time)
# must all read the same field.
_pit_free_x_cos() = Dict{String, Any}(
    "op" => "cos",
    "args" => Any[
        Dict{String, Any}(
            "op" => "*",
            "args" => Any[
                Float64(pi), Dict{String, Any}(
                    "op" => "/",
                    "args" => Any[Dict("op" => "-", "args" => Any["x", 0.5]), _PIT_N]
                ),
            ]
        ),
    ]
)

@testset "inline reference resolves flattened ragged factors" begin
    doc = _pit_decay_doc(
        Any[
            Dict{String, Any}(
                "variable" => "u", "time" => 0.0, "expected" => 0.0,
                "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "Linf_error",
                "reference" => Dict(
                    "op" => "faq", "args" => Any[], "output_idx" => ["i"],
                    "ranges" => Dict(
                        "i" => Dict("from" => "x"),
                        "k" => Dict("from" => "row", "of" => ["i"])
                    ),
                    "semiring" => "sum_product",
                    "expr" => Dict("op" => "index", "args" => ["oracle", "i", "k"])
                )
            ),
        ]
    )
    doc["index_sets"]["one"] = Dict("kind" => "interval", "size" => 1)
    doc["index_sets"]["row"] = Dict(
        "kind" => "ragged", "of" => ["x"], "offsets" => "counts", "values" => "oracle"
    )
    model = doc["models"]["M"]
    for (name, shape, values) in (
            ("counts", ["x"], ones(Int, _PIT_N)),
            ("oracle", ["x", "one"], [[cos(pi * (i - 0.5) / _PIT_N)] for i in 1:_PIT_N]),
        )
        model["variables"][name] = Dict("type" => "unknown", "units" => "1", "shape" => shape)
        push!(
            model["equations"],
            Dict("lhs" => name, "rhs" => Dict("op" => "const", "args" => Any[], "value" => values))
        )
    end
    result = only(_pit_run(_pit_load(doc)))
    @test result.passed
end

@testset "§6.6.5 reference binds the field's dimension names" begin
    table = Float64[cos(pi * (i - 0.5) / _PIT_N) for i in 1:_PIT_N]
    file = _pit_load(
        _pit_decay_doc(
            Any[
                Dict{String, Any}(
                    "variable" => "u", "time" => 0.0, "expected" => 0.0,
                    "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "L2_error",
                    "reference" => _pit_free_x_cos()
                ),
                Dict{String, Any}(
                    "variable" => "u", "time" => 0.0, "expected" => 0.0,
                    "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "Linf_error",
                    "reference" => Dict{String, Any}(
                        "op" => "index",
                        "args" => Any[
                            Dict{String, Any}(
                                "op" => "const", "args" => Any[],
                                "value" => table
                            ), "x",
                        ]
                    )
                ),
                Dict{String, Any}(
                    "variable" => "u", "time" => 0.0, "expected" => 0.0,
                    "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "L2_error",
                    "reference" => Dict{String, Any}(
                        "op" => "faq", "args" => Any[],
                        "output_idx" => Any["x"],
                        "ranges" => Dict{String, Any}("x" => Dict("from" => "x")),
                        "expr" => _pit_free_x_cos()
                    )
                ),
                Dict{String, Any}(
                    "variable" => "u", "time" => 0.0, "expected" => 0.0,
                    "tolerance" => Dict("abs" => 1.0e-12), "reduce" => "Linf_error",
                    "reference" => Dict{String, Any}(
                        "op" => "faq", "args" => Any[],
                        "output_idx" => Any["i"],
                        "ranges" => Dict{String, Any}(
                            "i" => Dict("from" => "x"), "k" => Dict("from" => "x")
                        ),
                        "semiring" => "sum_product",
                        "filter" => Dict("op" => "==", "args" => Any["i", "k"]),
                        "expr" => Dict{String, Any}(
                            "op" => "index", "args" => Any[
                                Dict("op" => "const", "args" => Any[], "value" => table), "k",
                            ]
                        )
                    )
                ),
                Dict{String, Any}(
                    "variable" => "u", "time" => 1.0, "expected" => 0.0,
                    "tolerance" => Dict("abs" => 1.0e-8), "reduce" => "L2_error",
                    "reference" => Dict{String, Any}(
                        "op" => "*",
                        "args" => Any[
                            Dict("op" => "exp", "args" => Any[-1]),
                            _pit_free_x_cos(),
                        ]
                    )
                ),
            ]
        )
    )
    results = _pit_run(file)
    @test length(results) == 5
    for r in results
        @test r.passed
    end

    # The wrapper is capture-aware and a no-op without a free mention.
    dims = String["x"]
    lit = EarthSciAST.OpExpr("*", EarthSciAST.ASTExpr[EarthSciAST.NumExpr(2.0), EarthSciAST.VarExpr("k")])
    @test EarthSciAST.bind_dimension_names(lit, dims) === lit
    free = EarthSciAST.OpExpr("+", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("x"), EarthSciAST.IntExpr(1)])
    wrapped = EarthSciAST.bind_dimension_names(free, dims)
    @test wrapped isa EarthSciAST.OpExpr && wrapped.op == "faq"
    @test wrapped.output_idx == Any["x"]
    @test wrapped.expr_body === free
    @test EarthSciAST.bind_dimension_names(wrapped, dims) === wrapped
    @test EarthSciAST.bind_dimension_names(free, String[]) === free
    # An `integral`'s integration variable is a binder too (the same node set
    # `_bound_symbols` reports, which is what Rust's `mentions_free` and
    # Python's `_mentions_free` check).
    integ = EarthSciAST.OpExpr(
        "integral",
        EarthSciAST.ASTExpr[
            EarthSciAST.OpExpr(
                "*",
                EarthSciAST.ASTExpr[
                    EarthSciAST.IntExpr(2),
                    EarthSciAST.VarExpr("x"),
                ]
            ),
        ];
        int_var = "x", lower = EarthSciAST.IntExpr(0),
        upper = EarthSciAST.IntExpr(1)
    )
    @test !EarthSciAST._mentions_free(integ, "x")
    @test EarthSciAST.bind_dimension_names(integ, dims) === integ

    # A `wrt` is a differentiation TARGET, not a free read of the enclosing
    # scope, so it does not trigger the wrap. `free_variables` reports it (it is
    # added after binder subtraction); the Rust `mentions_free` and the Python
    # `_mentions_free` do not, and this binding must agree with them.
    deriv = EarthSciAST.OpExpr("D", EarthSciAST.ASTExpr[EarthSciAST.VarExpr("u")]; wrt = "x")
    @test "x" in EarthSciAST.free_variables(deriv)
    @test !EarthSciAST._mentions_free(deriv, "x")
    @test EarthSciAST.bind_dimension_names(deriv, dims) === deriv
    # A genuine free mention alongside the `wrt` still wraps.
    both = EarthSciAST.OpExpr("+", EarthSciAST.ASTExpr[deriv, EarthSciAST.VarExpr("x")])
    @test EarthSciAST.bind_dimension_names(both, dims) !== both

    # A dimension name the parameter scope ALSO binds is a fault, not a silent
    # rebinding: wrapping would shadow the parameter with the cell index, so a
    # reference that used to read the parameter would quietly return a
    # different number. One name, two meanings, one scope — ill-formed.
    clash = Dict{String, Float64}("x" => 3.0)
    @test_throws EarthSciAST.InlineTestError EarthSciAST.bind_dimension_names(free, dims, clash)
    # No mention of the clashing name: unaffected.
    @test EarthSciAST.bind_dimension_names(lit, dims, clash) === lit
    # A gather that rebinds `x` itself keeps working.
    @test EarthSciAST.bind_dimension_names(wrapped, dims, clash) === wrapped

    # esm-spec §6.6.5's clash scope is the WHOLE build-time scope, not the
    # parameter half of it (issue #226). Julia hands `evaluate_cellwise` the
    # build's `const_arrays`, so a build ARRAY named after a shape index set —
    # an array `lev` over the index set `lev` — is a name the reference could
    # already read, and the wrap would rebind it to the cell's 1-based index:
    # the same expression, a different number, no diagnostic.
    lev_dims = String["lev"]
    lev_free = EarthSciAST.OpExpr(
        "index",
        EarthSciAST.ASTExpr[EarthSciAST.VarExpr("table"), EarthSciAST.VarExpr("lev")]
    )
    empty_params = Dict{String, Float64}()
    # The flattened name AND its unambiguous bare alias are both in scope.
    for reg in (Dict{String, Any}("lev" => [1.0]), Dict{String, Any}("M.lev" => [1.0]))
        arrays = EarthSciAST._array_scope_names(reg)
        @test_throws EarthSciAST.InlineTestError EarthSciAST.bind_dimension_names(
            lev_free, lev_dims, empty_params, arrays
        )
    end
    # An AMBIGUOUS bare alias is not in scope under either spelling, so it does
    # not clash — the same rule `_param_scope_with_aliases` applies.
    ambiguous = EarthSciAST._array_scope_names(
        Dict{String, Any}("A.lev" => [1.0], "B.lev" => [1.0])
    )
    @test !("lev" in ambiguous)
    @test EarthSciAST.bind_dimension_names(
        lev_free, lev_dims, empty_params,
        ambiguous
    ).op == "faq"
    # A reference that does not mention the name is unaffected, and so is a
    # gather that rebinds it as its own loop symbol.
    lev_arrays = EarthSciAST._array_scope_names(Dict{String, Any}("lev" => [1.0]))
    @test EarthSciAST.bind_dimension_names(lit, lev_dims, empty_params, lev_arrays) === lit
    lev_bound = EarthSciAST.OpExpr(
        "faq", EarthSciAST.ASTExpr[];
        output_idx = Any["lev"],
        ranges = Dict{String, Any}("lev" => EarthSciAST.IndexSetRef("lev")),
        expr_body = lev_free
    )
    @test EarthSciAST.bind_dimension_names(
        lev_bound, lev_dims, empty_params,
        lev_arrays
    ) === lev_bound
end

# ---------------------------------------------------------------------------
# A corpus run: no `alg` from the caller, and rows that say which document
# ---------------------------------------------------------------------------

@testset "run_inline_tests picks each document's own solver when given no alg" begin
    # A corpus gate calls this entry ONCE for documents it did not write, so it
    # cannot name an `alg` that suits all of them: a stiff member of the batch
    # only integrates under a stiff solver. Left unnamed, each document gets
    # what `_pick_solver` picks for it from its own `solver.stiffness`
    # (esm-spec §2.2) — the same resolution the MTK runner does, and the same
    # one the Python binding's `_method_for` has always done.
    doc = _pit_decay_doc(
        Any[
            _pit_coords_assert(
                ["x" => 3];
                expected = cos(pi * 2.5 / _PIT_N)
            ),
        ]
    )
    results = run_inline_tests(
        _pit_load(doc); model_name = "M",
        compiler = :interpreter
    )
    @test !isempty(results)
    @test all(r -> r.status == EarthSciAST.PASS, results)

    # The picks themselves: a document declaring `high` gets the stiff solver,
    # one declaring nothing gets the non-stiff default.
    @test EarthSciAST._pick_solver(""; stiffness = "high")[2] === :rodas5p
    @test EarthSciAST._pick_solver("")[2] === :tsit5
end

@testset "a document with no tests asks for nothing at all" begin
    # The solver pick happens per DOCUMENT, and it can throw — `_pick_solver`
    # finds its solvers through `Base.loaded_modules`, so with no OrdinaryDiffEq
    # package loaded and no `alg` named there is nothing to pick. A document
    # with no tests must therefore not reach it: most of a corpus declares no
    # tests, and a document with nothing to integrate has no business demanding
    # an integrator. What is observable here (a session that HAS the solvers
    # loaded) is the early return itself — no rows, no error.
    doc = _pit_decay_doc(Any[])
    delete!(doc["models"]["M"], "tests")
    @test isempty(run_inline_tests(_pit_load(doc); model_name = "M"))
    # …and naming a model that does not exist in the document is the same
    # nothing-to-do case rather than an error.
    @test isempty(
        run_inline_tests(
            _pit_load(
                _pit_decay_doc(
                    Any[
                        _pit_coords_assert(["x" => 3]; expected = cos(pi * 2.5 / _PIT_N)),
                    ]
                )
            );
            model_name = "NoSuchModel"
        )
    )
end

@testset "a batch's rows name the document they came from" begin
    # Results from a multi-document run were indistinguishable: every row
    # carried `file == ""`, so a corpus sweep could report a failure without
    # saying which file failed — while a LOAD failure named its path, making
    # the two halves of one run inconsistent with each other.
    mktempdir() do dir
        path = joinpath(dir, "decay.esm")
        write(
            path, JSON3.write(
                _pit_decay_doc(
                    Any[
                        _pit_coords_assert(["x" => 3]; expected = cos(pi * 2.5 / _PIT_N)),
                    ]
                )
            )
        )
        results = run_inline_tests(
            [path]; model_name = "M",
            compiler = :interpreter
        )
        @test !isempty(results)
        @test all(r -> r.file == path, results)

        # An unreadable document in the same batch still contributes its own
        # named row rather than ending the run.
        bad = joinpath(dir, "broken.esm")
        write(bad, "{not json")
        mixed = run_inline_tests(
            [path, bad]; model_name = "M",
            compiler = :interpreter
        )
        @test any(r -> r.file == bad && r.status == EarthSciAST.ERROR, mixed)
        @test any(r -> r.file == path && r.status == EarthSciAST.PASS, mixed)
    end
end

# `EarthSciIntegratorAlg` is nameable without EarthSciIntegrator, and a run that
# asks for it then reports which package to load on every assertion of a test
# that integrates, rather than a MethodError. (Its runs are tested in
# test/integrator/, the suite whose environment loads EarthSciIntegrator.)
@testset "EarthSciIntegratorAlg without the extension" begin
    if Base.get_extension(EarthSciAST, :EarthSciASTEarthSciIntegratorExt) === nothing
        results = run_inline_tests(
            _pit_load(_pit_decay_doc(Any[_pit_coords_assert(["x" => 3]; expected = 0.0)]));
            model_name = "M", alg = EarthSciIntegratorAlg(), compiler = :interpreter
        )
        @test !isempty(results)
        @test all(r -> r.status == EarthSciAST.ERROR, results)
        @test all(r -> occursin("using EarthSciIntegrator", r.message), results)
    end
end

# `run_inline_analyses` runs on EarthSciIntegrator only: without the extension
# it says which package to load, and it refuses any other `alg`. (Its runs are
# tested in test/integrator/.)
@testset "run_inline_analyses without the extension" begin
    file = _pit_load(_pit_decay_doc(Any[_pit_coords_assert(["x" => 3]; expected = 0.0)]))
    if Base.get_extension(EarthSciAST, :EarthSciASTEarthSciIntegratorExt) === nothing
        err = try
            run_inline_analyses(file)
            nothing
        catch e
            e
        end
        @test err isa EarthSciAST.SimulateError
        @test occursin("using EarthSciIntegrator", sprint(showerror, err))
    end
    @test_throws ArgumentError run_inline_analyses(file; alg = :tsit5)
end
