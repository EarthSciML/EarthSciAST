# BUILD WORK LINEAR IN THE DOCUMENT, FLAT IN THE GRID, for the shape a reverse
# sweep's derivative products take (EarthSciASTDiff's vjp / hvp documents): a
# cotangent array observed that sums many per-term array aggregates, read by a
# scalar reduction over the whole grid (a parameter's cotangent) that also
# reads a live forcing buffer at a clamped subscript, and a chain of
# observeds downstream of a live-field regrid.
#
# Two mechanisms made such documents build and first-call super-linearly:
#
#   1. A scalar reduction whose body reads a live forcing buffer at a clamped
#      subscript (`F[1, 1 + max(i, 2)]`, a source-grid clamp) could not keep
#      its indices symbolic, so it unrolled one term per grid point, each term
#      carrying the whole body: build work and generated code grew with the
#      grid times the body. A clamp of loop counters is an integer the live
#      gather evaluates per call, so the reduction is one run-time loop.
#   2. A live-field geometry observed (one that reads a live buffer and, through
#      any chain, a geometry setup array) was spliced into every reader, so a
#      chain of them nested its bodies into each other and into every scalar
#      reduction reading them. The compiled builds now fill each into a buffer
#      once per call.
#
# Pinned here by structure (the build's node-lowering count and the emitted
# right-hand side's counters) rather than by wall time, with every build
# checked against the interpreter.
using Test
using EarthSciAST
include("testutils.jl")
const PDS = EarthSciAST

_pds_static() = Dict("Src" => Dict("kind" => "static", "source" => Dict("url_template" => "{unused_placeholder}")))
_pds_fed(shape) = Dict(
    "type" => "parameter", "units" => "1", "default" => 1.0, "shape" => shape,
    "update" => Dict("kind" => "data", "source" => "Src", "from" => Dict("file_variable" => "F"))
)

# `N` columns of `L` levels; the cotangent `vbar` sums `K` per-term aggregates
# of the state `lam`; the parameter cotangent `s` reduces `vbar` over the whole
# grid, weighted by a live forcing field read at a clamped column.
function _pds_cotangent_doc(N::Int, L::Int, K::Int)
    terms = Any[
        jfaq(
            jop("*", 1.0 + m / K, jidx("lam", "i", "k"), jidx("lam", "i", jop("max", jop("-", "k", 1), 1))),
            ("i", "k"), Dict("i" => [1, N], "k" => [1, L])
        )
            for m in 1:K
    ]
    vbar = foldl((a, b) -> jop("+", a, b), terms)
    clamp = jop("+", 1, jop("max", "i", 2))
    body = jop(
        "ifelse", jop("==", jidx("vbar", "i", "k"), 0.0), 0.0,
        jop("*", jop("-", jidx("F", 2, clamp), jidx("F", 1, clamp)), jidx("vbar", "i", "k"))
    )
    vars = Dict{String, Any}(
        "F" => _pds_fed(["fs", "fc"]),
        "lam" => Dict("type" => "unknown", "units" => "1", "default" => 0.5, "shape" => ["x", "z"]),
        "vbar" => Dict("type" => "unknown", "units" => "1", "shape" => ["x", "z"]),
        "s" => Dict("type" => "unknown", "units" => "1", "default" => 0.0)
    )
    eqs = Any[
        Dict("lhs" => "vbar", "rhs" => vbar),
        Dict(
            "lhs" => jfaq(jD(jidx("lam", "i", "k")), ("i", "k"), Dict("i" => [1, N], "k" => [1, L])),
            "rhs" => jfaq(jop("*", -0.1, jidx("lam", "i", "k")), ("i", "k"), Dict("i" => [1, N], "k" => [1, L]))
        ),
        Dict("lhs" => jD("s"), "rhs" => jfaq(body, (), Dict("i" => [1, N], "k" => [1, L]))),
    ]
    doc = jdoc(
        vars, eqs; index_sets = Dict(
            "x" => Dict("kind" => "interval", "size" => N),
            "z" => Dict("kind" => "interval", "size" => L),
            "fs" => Dict("kind" => "interval", "size" => 2),
            "fc" => Dict("kind" => "interval", "size" => N + 1)
        )
    )
    doc["data_sources"] = _pds_static()
    return doc
end
_pds_forcing(N) = Dict{String, Any}("M.F" => [sin(0.3 * a + 0.7 * c) for a in 1:2, c in 1:(N + 1)])

# Build under `compiler`, counting the build's node lowerings; the problem, the
# count, and du at a state that varies cell to cell.
function _pds_build(doc, param_arrays, compiler)
    prob, counts = PDS.Internal.counting() do
        PDS.esm_problem(doc, (0.0, 1.0); compiler = compiler, param_arrays = param_arrays)
    end
    u = [0.25 + 0.01 * k + 0.001 * k^2 for k in eachindex(prob.u0)]
    return prob, get(counts, :compile_calls, 0), rhs_du(prob.f!, u, prob.p, 0.5)
end

_pds_row(prob, name) = only(r for r in PDS.compiler_report(prob).rules if r.rule == name)

@testset "a grid reduction reading a clamped live forcing gather is one loop" begin
    work = Dict{Tuple{Int, Int}, Int}()
    for (N, K) in ((8, 4), (16, 4), (8, 16))
        doc = _pds_cotangent_doc(N, 6, K)
        nat, calls, dn = _pds_build(doc, _pds_forcing(N), :native)
        _, _, di = _pds_build(doc, _pds_forcing(N), :interpreter)
        @test bitsame(dn, di)
        @test all(isfinite, dn)
        # The reduction is one run-time loop, not one term per grid point.
        @test _pds_row(nat, "M.s").tier === :scalar_loop_codegen
        @test nat.build.products.stats.n_cse_slots <= 2
        work[(N, K)] = calls
    end
    # Flat in the grid: twice the columns lowers no more nodes (the old unroll
    # lowered the body once per grid point).
    @test work[(16, 4)] <= 1.1 * work[(8, 4)]
    # Linear in the document: four times the cotangent's terms lowers at most
    # about four times the nodes.
    @test work[(8, 16)] <= 4.5 * work[(8, 4)]
end

@testset "clamped contraction keeps the flat reduction order" begin
    doc = jdoc(
        Dict(
            "F" => _pds_fed(["x", "y"]),
            "s" => Dict("type" => "unknown", "units" => "1", "default" => 0.0)
        ),
        [Dict("lhs" => jD("s"), "rhs" => jfaq(
            jidx("F", jop("max", "i", 2), "j"), (), Dict("i" => [1, 4], "j" => [1, 2])
        ))];
        index_sets = Dict(
            "x" => Dict("kind" => "interval", "size" => 4),
            "y" => Dict("kind" => "interval", "size" => 2)
        )
    )
    doc["data_sources"] = _pds_static()
    forcing() = Dict{String, Any}("M.F" => [0.0 0.0; 0.0 0.0; 1e16 -1e16; 0.0 1.0])
    nat, _, dn = _pds_build(doc, forcing(), :native)
    _, _, di = _pds_build(doc, forcing(), :interpreter)
    @test _pds_row(nat, "M.s").tier === :scalar_loop_codegen
    @test only(dn) === only(di) === 1.0
end

# The overlap regrid of overlap_gate_live_forcing_test.jl (three source cells,
# two targets, a ring stack built from a parameter, a live source field `F`),
# with a chain of `depth` observeds downstream of its output, each reading the
# one before at every target twice, and a scalar reduction of the last.
const _PDS_GATE = Any[Dict("overlap" => Dict("src_env" => ["src_poly"], "tgt_env" => ["tgt_poly"], "eps" => 1.0e-9))]
function _pds_regrid_chain_doc(depth::Int)
    jr(ranges) = Dict{String, Any}(k => Dict{String, Any}("from" => v) for (k, v) in ranges)
    IJ = jr(("i" => "src_cells", "j" => "tgt_cells"))
    J = jr(("j" => "tgt_cells",))
    sliver = jop(">", jidx("A_ij", "i", "j"), "atol")
    overlap = Dict{String, Any}(
        "op" => "apply_operator", "args" => Any[], "name" => "overlap_area_planar",
        "bindings" => Dict{String, Any}(
            "ring_a" => "src_poly", "cell_a" => "i", "nv_a" => 4,
            "ring_b" => "tgt_poly", "cell_b" => "j", "nv_b" => 4
        )
    )
    gated(body, out; kw...) = merge(jfaq(body, out, IJ), Dict{String, Any}("join" => _PDS_GATE), Dict{String, Any}(String(k) => v for (k, v) in kw))
    ring = jop(
        "ifelse", jop("<", "k", 2),
        jop(
            "+", jop("*", jop("-", "c", 1), "pitch"),
            jop("ifelse", jop("<", "v", 2), 0.0, jop("ifelse", jop("<", "v", 4), 1.0, 0.0))
        ),
        jop("ifelse", jop("<", "v", 3), 0.0, 1.0)
    )
    vars = Dict{String, Any}(
        "pitch" => Dict("type" => "parameter", "units" => "1", "default" => 1.5),
        "atol" => Dict("type" => "parameter", "units" => "1", "default" => 1.0e-12),
        "F" => _pds_fed(["src_cells"]),
        "src_poly" => Dict("type" => "unknown", "units" => "1", "shape" => ["src_cells", "verts", "coord"]),
        "tgt_poly" => Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells", "verts", "coord"]),
        "A_ij" => Dict("type" => "unknown", "units" => "1", "shape" => ["src_cells", "tgt_cells"]),
        "A_j" => Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells"]),
        "F_tgt" => Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells"]),
        "u" => Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells"], "default" => 0.0),
        "s" => Dict("type" => "unknown", "units" => "1", "default" => 0.0)
    )
    eqs = Any[
        Dict("lhs" => "src_poly", "rhs" => jfaq(ring, ("c", "v", "k"), jr(("c" => "src_cells", "v" => "verts", "k" => "coord")))),
        Dict("lhs" => "tgt_poly", "rhs" => jconst([[[0, 0], [2, 0], [2, 1], [0, 1]], [[3.5, 0], [4.5, 0], [4.5, 1], [3.5, 1]]])),
        Dict("lhs" => "A_ij", "rhs" => gated(overlap, ("i", "j"))),
        Dict("lhs" => "A_j", "rhs" => gated(jidx("A_ij", "i", "j"), ("j",); filter = sliver)),
        Dict(
            "lhs" => "F_tgt",
            "rhs" => gated(jop("/", jop("*", jidx("A_ij", "i", "j"), jidx("F", "i")), jidx("A_j", "j")), ("j",); filter = sliver)
        ),
        Dict("lhs" => jfaq(jD(jidx("u", "j")), ("j",), J), "rhs" => jfaq(jop("*", -0.1, jidx("u", "j")), ("j",), J)),
    ]
    prev = "F_tgt"
    for d in 1:depth
        g = "G$d"
        vars[g] = Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells"])
        push!(
            eqs, Dict(
                "lhs" => g, "rhs" => jfaq(
                    jop("+", jop("*", jidx(prev, "j"), jidx("u", "j")), jop("*", 0.5, jidx(prev, "j"))), ("j",), J
                )
            )
        )
        prev = g
    end
    push!(eqs, Dict("lhs" => jD("s"), "rhs" => jfaq(jidx(prev, "j"), (), J)))
    doc = jdoc(
        vars, eqs; index_sets = Dict(
            "src_cells" => Dict("kind" => "interval", "size" => 3),
            "tgt_cells" => Dict("kind" => "interval", "size" => 2),
            "verts" => Dict("kind" => "interval", "size" => 4),
            "coord" => Dict("kind" => "interval", "size" => 2)
        ),
        operator_imports = Any[Dict("ref" => "esm:std/geometry.esm", "only" => Any["overlap_area_planar"])]
    )
    doc["data_sources"] = _pds_static()
    return doc
end

@testset "a geometry observed is evaluated only at its demanded cell ($computed)" for computed in (false, true)
    doc = _pds_regrid_chain_doc(2)
    model = doc["models"]["M"]
    shape = computed ? ["tgt_cells", "singleton"] : ["tgt_cells"]
    computed && (doc["index_sets"]["singleton"] = Dict("kind" => "interval", "size" => 1))
    model["variables"]["C"] = Dict("type" => "unknown", "units" => "1", "shape" => shape)
    eqs = model["equations"]
    values = computed ? [[7.0], [11.0]] : [7.0, 11.0]
    pushfirst!(eqs, Dict("lhs" => "C", "rhs" => jconst(values)))
    g1 = only(eq for eq in eqs if eq["lhs"] == "G1")
    term = computed ? jidx(jop("transpose", "C"), "j", 1) : jidx("C", jop("-", "j", 1))
    g1["rhs"]["expr"] = jop("+", g1["rhs"]["expr"], term)
    last(eqs)["rhs"] = jidx("G2", computed ? 1 : 2)
    forcing() = Dict{String, Any}("M.F" => [1.0, 2.0, 3.0])
    nat, _, dn = _pds_build(doc, forcing(), :native)
    _, _, di = _pds_build(doc, forcing(), :interpreter)
    @test bitsame(dn, di)
    @test all(isfinite, dn)
    @test nat.build.products.stats.n_mat_array_obs == 0
end

@testset "a geometry fill avoids domain errors in unread cells" begin
    doc = _pds_regrid_chain_doc(2)
    doc["index_sets"]["singleton"] = Dict("kind" => "interval", "size" => 1)
    model = doc["models"]["M"]
    model["variables"]["C"] = Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells", "singleton"])
    eqs = model["equations"]
    pushfirst!(eqs, Dict("lhs" => "C", "rhs" => jconst([[1.0], [-1.0]])))
    g1 = only(eq for eq in eqs if eq["lhs"] == "G1")
    term = jop("log", jop("+", jidx("u", "j"), jidx(jop("transpose", "C"), 1, "j")))
    g1["rhs"]["expr"] = jop("+", g1["rhs"]["expr"], term)
    last(eqs)["rhs"] = jidx("G2", 1)
    forcing() = Dict{String, Any}("M.F" => [1.0, 2.0, 3.0])
    int = PDS.esm_problem(doc, (0.0, 1.0); compiler = :interpreter, param_arrays = forcing())
    nat = PDS.esm_problem(doc, (0.0, 1.0); compiler = :native, param_arrays = forcing())
    # u starts at zero, so visiting the second cell would evaluate log(-1).
    dn = rhs_du(nat.f!, nat.u0, nat.p, 0.5)
    @test bitsame(dn, rhs_du(int.f!, int.u0, int.p, 0.5))
    @test all(isfinite, dn)
    @test nat.build.products.stats.n_mat_array_obs == 0
end

@testset "a geometry recurrence gets an ordered sweep (downstream=$downstream)" for downstream in (false, true)
    doc = _pds_regrid_chain_doc(downstream ? 2 : 1)
    model = doc["models"]["M"]
    model["variables"]["u"]["default"] = -4.0
    eqs = model["equations"]
    g1 = only(eq for eq in eqs if eq["lhs"] == "G1")
    prior = jop("ifelse", jop(">", "j", 1), jidx("G1", jop("-", "j", 1)), 0.0)
    g1["rhs"]["expr"] = jop("+", jidx("F_tgt", "j"), jop("sqrt", jop("abs", jidx("u", "j"))), prior)
    last(eqs)["rhs"] = jidx("G1", 2)
    if downstream
        g2 = only(eq for eq in eqs if eq["lhs"] == "G2")
        g2["rhs"]["expr"] = jop("+", jidx("G1", "j"), jidx("F_tgt", "j"))
        last(eqs)["rhs"] = jidx("G2", jop("min", 2, jop("max", 1, "s")))
        model["variables"]["s"]["default"] = 2.0
    end
    compilers = downstream ? (:native,) : (:native, :interpreter)
    for program_build in (false, true), compiler in compilers
        forcing = Dict{String, Any}("M.F" => [2.0, 2.0, 4.0])
        prob = PDS.esm_problem(doc, (0.0, 1.0); compiler, program_build, param_arrays = forcing)
        du = rhs_du(prob.f!, prob.u0, prob.p, 0.5)
        @test prob.build.products.stats.n_recurrence_sweeps == 1
        @test du[prob.var_map["M.s"]] == (downstream ? 14.0 : 10.0)
    end
end

@testset "a geometry fill checks inline producers (offset=$offset, size=$q_size)" for (offset, q_size, safe) in ((0, 2, true), (1, 2, false), (1, 3, true), (:clamped, 2, true))
    doc = _pds_regrid_chain_doc(1)
    model = doc["models"]["M"]
    eqs = model["equations"]
    g1 = only(eq for eq in eqs if eq["lhs"] == "G1")
    doc["index_sets"]["q_cells"] = Dict("kind" => "interval", "size" => q_size)
    for name in ("C", "Q")
        model["variables"][name] = Dict("type" => "unknown", "units" => "1", "shape" => ["q_cells"])
    end
    pushfirst!(
        eqs, Dict("lhs" => "C", "rhs" => jconst([0.0; ones(q_size - 1)])),
        Dict("lhs" => "Q", "rhs" => jfaq(jop("+", 1, jidx("C", "k")), ("k",), Dict("k" => [1, q_size])))
    )
    q_idx = offset === :clamped ? jop("min", 2, jop("max", 1, jop("+", "j", 1))) : offset == 0 ? "j" : jop("+", "j", offset)
    exponent = jidx("u", jidx("Q", q_idx))
    g1["rhs"]["expr"] = jop("+", jidx("F_tgt", "j"), jop("^", 2, exponent))
    last(eqs)["rhs"] = jidx("G1", safe ? jop("min", 2, jop("max", 1, "s")) : 1)
    forcing = Dict{String, Any}("M.F" => [2.0, 2.0, 4.0])
    prob = PDS.esm_problem(doc, (0.0, 1.0); compiler = :native, param_arrays = forcing)
    @test prob.build.products.stats.n_mat_array_obs == Int(safe)
    @test rhs_du(prob.f!, prob.u0, prob.p, 0.5)[prob.var_map["M.s"]] == 3.0
end

@testset "a bounds-proven transpose gather allows a state-indexed geometry buffer (power base $base)" for base in (nothing, 2, 0.5)
    doc = _pds_regrid_chain_doc(1)
    doc["index_sets"]["singleton"] = Dict("kind" => "interval", "size" => 1)
    model = doc["models"]["M"]
    model["variables"]["C"] = Dict("type" => "unknown", "units" => "1", "shape" => ["tgt_cells", "singleton"])
    eqs = model["equations"]
    pushfirst!(eqs, Dict("lhs" => "C", "rhs" => jconst([[7.0], [11.0]])))
    g1 = only(eq for eq in eqs if eq["lhs"] == "G1")
    g1["rhs"]["expr"] = jop("+", g1["rhs"]["expr"], jidx(jop("transpose", "C"), 1, "j"))
    if base !== nothing
        g1["rhs"]["expr"] = jop("+", g1["rhs"]["expr"], jop("^", base, jidx("u", "j")))
    end
    last(eqs)["rhs"] = jidx("G1", jop("min", 2, jop("max", 1, "s")))
    forcing() = Dict{String, Any}("M.F" => [1.0, 2.0, 3.0])
    nat = PDS.esm_problem(doc, (0.0, 1.0); compiler = :native, param_arrays = forcing())
    @test nat.build.products.stats.n_mat_array_obs == 1
    # The interpreter inlines the producer, so give it the concrete cell
    # selected by each clamped state.
    for (s, cell) in ((-1.0, 1), (3.0, 2))
        last(eqs)["rhs"] = jidx("G1", cell)
        int = PDS.esm_problem(doc, (0.0, 1.0); compiler = :interpreter, param_arrays = forcing())
        u = fill(s, length(nat.u0))
        dn = rhs_du(nat.f!, u, nat.p, 0.5)
        @test all(isfinite, dn)
        @test bitsame(dn, rhs_du(int.f!, u, int.p, 0.5))
    end
end

@testset "observeds downstream of a live-field regrid are filled, not spliced" begin
    pa() = Dict{String, Any}("M.F" => [1.0, 2.0, 3.0])
    work = Dict{Int, Int}()
    for depth in (2, 8)
        doc = _pds_regrid_chain_doc(depth)
        nat, calls, dn = _pds_build(doc, pa(), :native)
        _, _, di = _pds_build(doc, pa(), :interpreter)
        @test bitsame(dn, di)
        @test all(isfinite, dn)
        # Every observed of the chain gets a buffer (the regrid output itself
        # is filled once per data refresh, on the discrete-cadence path).
        @test nat.build.products.stats.n_mat_array_obs == depth
        work[depth] = calls
    end
    # Four times the chain lowers at most about four times the nodes.
    @test work[8] <= 4.5 * work[2]
end
