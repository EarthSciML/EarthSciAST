# A constant reduction table is not geometry.
#
# A build-once constant table (`_is_setup_const_reduction`: a nested reduction
# over build constants) is a setup array, but it is not geometry: the live
# array observeds that read it keep their own buffers. Before, any setup var
# seeded the live-field geometry readers as soon as the document held a
# `join` or doubly nested reduction anywhere (`has_geometry_seed`), even an
# unrelated state-dependent one, so those readers were spliced into one another
# under their guards, nesting multiplicatively with the depth of the chain.
# A table written with ranges that name index sets is a setup array (one with
# interval ranges is promoted to a wrapped form the setup compiler cannot
# source and stays an ordinary observed); both must give the same values.
using Test
include("testutils.jl")

using EarthSciAST
const ESM_CTG = EarthSciAST

@testset "a constant reduction table is not geometry" begin
    isets = Dict(
        "lev" => ESM_CTG.IndexSet("interval"; size = 3),
        "sp" => ESM_CTG.IndexSet("interval"; size = 2),
        "el" => ESM_CTG.IndexSet("interval"; size = 2),
        "ion" => ESM_CTG.IndexSet("interval"; size = 2),
    )
    rng(set, n; named) = named ? ESM_CTG.IndexSetRef(set) : Any[1, n]
    faq(body, out, ranges; reduce = nothing) = _op(
        "faq"; output_idx = Any[out...], ranges = Dict{String, Any}(ranges...), expr_body = body,
        reduce = reduce
    )
    stoich = [1.0 2.0; 0.5 3.0]
    ion_species = [1.0 0.25; 2.0 1.5]

    # `depth` chained array observeds over `lev`, each reading the previous one
    # twice under a guard; the first reads the table and the live field `F`.
    # `named`: the table's ranges name index sets; else they are intervals.
    function model(depth; named, partial = false)
        vars = Dict{String, ESM_CTG.ModelVariable}(
            "u" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["lev"]),
            "S" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["lev", "sp"]),
            # Unshaped, as a derivative document's intermediates are.
            "T" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable),
        )
        for j in 1:depth
            vars["a$j"] = ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable)
        end
        # T[s, e] = Σ_i stoich[e, i] · ion_species[i, s]: a constant table.
        table = faq(
            faq(_op("*", _idx("stoich", _v("e"), _v("i")), _idx("ion_species", _v("i"), _v("s"))), (), ("i" => rng("ion", 2; named),); reduce = "+"),
            ("s", "e"), ("s" => rng("sp", 2; named), "e" => rng("el", 2; named))
        )
        # S[k, s] = Σ_e u[k] · Σ_j stoich[e, j] · ion_species[j, s]: a doubly
        # nested reduction that reads the state, unrelated to the table.
        nested = faq(
            faq(
                _op(
                    "*", _idx("u", _v("k")),
                    faq(_op("*", _idx("stoich", _v("e"), _v("j")), _idx("ion_species", _v("j"), _v("s"))), (), ("j" => ESM_CTG.IndexSetRef("ion"),); reduce = "+")
                ), (), ("e" => ESM_CTG.IndexSetRef("el"),); reduce = "+"
            ), ("k", "s"), ("k" => ESM_CTG.IndexSetRef("lev"), "s" => ESM_CTG.IndexSetRef("sp"))
        )
        over_lev(body) = faq(body, ("k",), ("k" => Any[1, 3],))
        guard(x) = _op("ifelse", _op(">", _idx("u", _v("k")), _n(0.5)), x, _n(0.0))
        # Keep a1 state-dependent so it is evaluated on the RHS.
        first_cell = partial ? _op("*", _idx("u", _v("k")), _idx("T", _i(2), _i(1)), _op("acosh", _idx("F", _v("k")))) :
            guard(_op("*", _idx("F", _v("k")), _idx("u", _v("k")), _idx("T", _i(2), _i(1))))
        eqs = [
            ESM_CTG.Equation(_v("T"), table),
            ESM_CTG.Equation(_v("S"), nested),
            ESM_CTG.Equation(
                _v("a1"), over_lev(first_cell)
            ),
        ]
        for j in 2:depth
            prev = _idx("a$(j - 1)", _v("k"))
            cell = partial ? _op("ifelse", _op(">=", _idx("F", _v("k")), _n(1.0)), prev, _n(0.0)) :
                guard(_op("+", _op("*", prev, _idx("u", _v("k"))), _op("*", prev, _idx("F", _v("k")))))
            push!(
                eqs, ESM_CTG.Equation(
                    _v("a$j"), over_lev(cell)
                )
            )
        end
        push!(
            eqs, ESM_CTG.Equation(
                over_lev(_Didx("u", _v("k"))),
                over_lev(_op("+", _idx("a$depth", _v("k")), _idx("S", _v("k"), _i(1))))
            )
        )
        return ESM_CTG.Model(vars, eqs)
    end
    F = [0.75, 1.25, 2.0]
    ics = Dict("M.u[1]" => 0.25, "M.u[2]" => 1.0, "M.u[3]" => 2.5)
    function build(depth; named, slots = false, partial = false)
        arrays = Dict("stoich" => stoich, "ion_species" => ion_species)
        b = ESM_CTG.Internal.build(
            model(depth; named, partial); index_sets = isets, initial_conditions = ics,
            const_arrays = slots ? Dict{String, Any}() : arrays,
            param_arrays = slots ? merge(Dict{String, Any}("F" => F), arrays) : Dict{String, Any}("F" => F)
        )
        du = similar(b.u0)
        b.f!(du, b.u0, b.p, 0.0)
        return b, du
    end

    depth = 6
    b, du = build(depth; named = true)
    stats, products = b.report.stats, b.report.products
    # The table is a build-once setup array.
    @test haskey(products.setup_arrays, "M.T")
    # Every reader in the chain, and S, has a buffer: none is spliced as a
    # live-field geometry observed.
    @test stats.n_mat_array_obs == depth + 1
    # The same values, bit for bit, as the interval-ranged twin (whose table
    # is an ordinary observed) and the build whose arrays are all run-time
    # slots (whose table reads live arrays, so it is no setup array at all).
    _, du_interval = build(depth; named = false)
    _, du_slots = build(depth; named = true, slots = true)
    @test reinterpret(UInt64, du) == reinterpret(UInt64, du_interval)
    @test reinterpret(UInt64, du) == reinterpret(UInt64, du_slots)
    @test all(isfinite, du) && any(!iszero, du)

    # At any depth every reader keeps its buffer, so none is spliced into the
    # next: before, the readers were live-field geometry observeds under a
    # guard and stayed inline, each carrying the whole chain below it.
    for d in (2, 10)
        @test build(d; named = true)[1].report.stats.n_mat_array_obs == d + 1
    end

    # An array observed is a value over its whole range (esm-spec §4.3.3): a
    # guard protects only the reads in its own expression. `a1` reads
    # `acosh(F)` with no guard of its own, so it faults at the cell where
    # `F < 1` although its only reader, `a2`, reads it there under a false
    # guard, and the build raises in every configuration.
    @testset "a consumer's guard does not protect an array observed's own reads" begin
        for kw in ((; named = true), (; named = false), (; named = true, slots = true))
            @test_throws DomainError build(2; kw..., partial = true)
        end
    end
end

# The other way: a live reader of a table computed from a setup `join`
# reduction is still a live-field geometry observed. A doubly nested reduction
# over build constants is such a seed; `W` computed from it is geometry; `g`,
# which reads `W` and the live field `F`, is geometry-derived.
@testset "a reader of what a setup join reduction computes is still geometry" begin
    isets = Dict(
        "x" => ESM_CTG.IndexSet("interval"; size = 3),
        "y" => ESM_CTG.IndexSet("interval"; size = 2),
        "z" => ESM_CTG.IndexSet("interval"; size = 2),
    )
    R(s) = ESM_CTG.IndexSetRef(s)
    faq(body, out, ranges; reduce = nothing) = _op(
        "faq"; output_idx = Any[out...], ranges = Dict{String, Any}(ranges...), expr_body = body,
        reduce = reduce
    )
    c = [1.0 2.0; 3.0 4.0; 5.0 6.0]
    d = [0.5 1.5; 2.5 3.5]
    vars = Dict{String, ESM_CTG.ModelVariable}(
        "u" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
        "A" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
        "T" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
        "B" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
        "W" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
        "g" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
        "a" => ESM_CTG.ModelVariable(ESM_CTG.UnknownVariable; shape = ["x"]),
    )
    # A reads B inside its doubly nested reduction. B is derived from the
    # single-reduction table T, and the independent live reader a also reads B.
    T = faq(
        faq(_idx("c", _v("i"), _v("j")), (), ("j" => R("y"),); reduce = "+"),
        ("i",), ("i" => R("x"),)
    )
    A = faq(
        faq(faq(_op("*", _idx("B", _v("i")), _idx("c", _v("i"), _v("j")), _idx("d", _v("j"), _v("k"))), (), ("k" => R("z"),); reduce = "+"), (), ("j" => R("y"),); reduce = "+"),
        ("i",), ("i" => R("x"),)
    )
    eqs = [
        ESM_CTG.Equation(_v("T"), T),
        ESM_CTG.Equation(_v("B"), faq(_op("*", _n(2.0), _idx("T", _v("i"))), ("i",), ("i" => R("x"),))),
        ESM_CTG.Equation(_v("A"), A),
        ESM_CTG.Equation(_v("W"), faq(_op("*", _n(2.0), _idx("A", _v("i"))), ("i",), ("i" => R("x"),))),
        ESM_CTG.Equation(_v("g"), faq(_op("*", _idx("W", _v("i")), _idx("F", _v("i")), _idx("u", _v("i"))), ("i",), ("i" => R("x"),))),
        ESM_CTG.Equation(_v("a"), faq(_op("*", _idx("B", _v("i")), _idx("F", _v("i")), _idx("u", _v("i"))), ("i",), ("i" => R("x"),))),
        ESM_CTG.Equation(
            faq(_Didx("u", _v("i")), ("i",), ("i" => R("x"),)),
            faq(
                _op(
                    "ifelse", _op(">", _idx("u", _v("i")), _n(0.5)),
                    _op("+", _idx("a", _v("i")), _idx("g", _v("i"))), _n(0.0)
                ),
                ("i",), ("i" => R("x"),)
            )
        ),
    ]
    m = ESM_CTG.Model(vars, eqs)
    F = [0.75, 1.25, 2.0]
    b = ESM_CTG.Internal.build(
        m; index_sets = isets, initial_conditions = Dict("M.u[$j]" => Float64(j) for j in 1:3),
        const_arrays = Dict{String, Any}("c" => c, "d" => d), param_arrays = Dict{String, Any}("F" => F)
    )
    products = b.report.products
    # A is a setup `join` reduction and W is computed from it: both setup arrays.
    @test all(n -> haskey(products.setup_arrays, "M.$n"), ("A", "W", "B", "T"))
    # g reads W and the live field under the reader's guard: a live-field
    # geometry observed, spliced into its reader rather than given a buffer.
    # a is also read under a guard and keeps its buffer.
    @test b.report.stats.n_mat_array_obs == 1
    du = similar(b.u0)
    b.f!(du, b.u0, b.p, 0.0)
    Aref = [sum(c[i, j] * d[j, k] for j in 1:2, k in 1:2) for i in 1:3]
    Bref = 2.0 .* vec(sum(c; dims = 2))
    @test du ≈ [Bref[j] * F[j] * j + 2.0 * Bref[j] * Aref[j] * F[j] * j for j in 1:3]

    @testset "geometry discovery scales with setup dependencies" begin
        function setup_chain(n)
            eqs = [ESM_CTG.Equation(_v("A"), A)]
            for j in 1:n
                name = j == 1 ? "B" : "B$j"
                next = j == n ? "c" : "B$(j + 1)"
                read = j == n ? _idx(next, _v("i"), _i(1)) : _idx(next, _v("i"))
                push!(eqs, ESM_CTG.Equation(_v(name), faq(read, ("i",), ("i" => R("x"),))))
            end
            graph = ESM_CTG._DefGraph(eqs)
            return Set(keys(graph.defs)), graph
        end
        small, small_graph = setup_chain(128)
        large, large_graph = setup_chain(512)
        classify(setup, graph) = ESM_CTG._setup_geometry(setup, graph, m, isets)
        @test classify(small, small_graph) == small
        @test classify(large, large_graph) == large
        # Four times as many nodes should cost about four times the memory.
        # The former repeated sweeps allocate intersections for every visit.
        small_bytes = @allocated classify(small, small_graph)
        large_bytes = @allocated classify(large, large_graph)
        @test large_bytes < 8 * small_bytes
    end
end
