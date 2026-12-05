# Evaluation at cells (API_SPEC §5.8, "Evaluation at cells"): `cell_program`,
# each written element equal bit for bit to the whole-domain evaluation, every
# other element of `du` left as it was. The Rust binding's
# tests/cell_program.rs runs the same model.
#
# The model is a miniature of a size-resolved aerosol equilibrium operator
# (MOSAIC's MESA, which a relaxation solve evaluates section by section):
# cells are `[lev, bin]`, and the program holds a state over exactly the cell
# sets (`aw`), states with an extra axis (`n`, `e`), a state over fewer sets
# (`gas[lev]`) that the operator neither reads nor writes anything but zero
# (a makearray of zeros, as a planner's derived document spells it), an
# operator reference whose bindings pass whole arrays and the cell's indices,
# a whole-array elementwise observed, a level-dependent array parameter and a
# table over other sets.

using Test
include("testutils.jl")
using EarthSciAST

const _CP_NLEV = 5
const _CP_NBIN = 3

_cp_ix(v, subs...) = Dict("op" => "index", "args" => Any[v, subs...])
_cp_faq(out, ranges, expr) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[out...], "ranges" => ranges,
    "expr" => expr
)
_cp_deq(var, out, ranges, rhs) = Dict(
    "lhs" => _cp_faq(out, ranges, Dict("op" => "D", "args" => Any[_cp_ix(var, out...)], "wrt" => "t")),
    "rhs" => _cp_faq(out, ranges, rhs)
)

function _cp_e_rate()
    return Dict(
        "op" => "-", "args" => Any[
            Dict("op" => "*", "args" => Any[_cp_ix("elec", "k", "b", "s"), _cp_ix("dz", "k")]),
            Dict("op" => "*", "args" => Any[_cp_ix("e", "k", "b", "s"), _cp_ix("poor", "k", "b")]),
        ]
    )
end

function _cp_doc(e_rate)
    kbs = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"), "s" => Dict("from" => "salt"))
    kbi = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"), "i" => Dict("from" => "ion"))
    kb = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"))
    pair_body = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[],
        "ranges" => Dict("i" => Dict("from" => "ion")), "reduce" => "+",
        "expr" => Dict("op" => "*", "args" => Any[_cp_ix("tab", "s", "i"), _cp_ix("n", "k", "b", "i")])
    )
    pair = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "pair",
        "bindings" => Dict("n" => "n", "k" => "k", "b" => "b", "s" => "s", "tab" => "tab")
    )
    var(shape; kw...) = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => shape, (String(k) => v for (k, v) in kw)...)
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "cell_program", "authors" => ["test"]),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => _CP_NLEV),
            "bin" => Dict("kind" => "interval", "size" => _CP_NBIN),
            "ion" => Dict("kind" => "interval", "size" => 2),
            "salt" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict("pair" => Dict("params" => Any["n", "k", "b", "s", "tab"], "body" => pair_body)),
                "variables" => Dict(
                    "e" => var(["lev", "bin", "salt"]; default = 0.5),
                    "n" => var(["lev", "bin", "ion"]; default = 1.0),
                    "aw" => var(["lev", "bin"]; default = 0.7),
                    "gas" => var(["lev"]; default = 2.0),
                    "elec" => var(["lev", "bin", "salt"]),
                    "poor" => var(["lev", "bin"]),
                    "dz" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["lev"],
                        "default" => [1.0, 1.5, 2.25, 3.0, 4.5]
                    ),
                    "tab" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["salt", "ion"],
                        "default" => [[1.0, 2.0], [0.5, 3.0]]
                    )
                ),
                "equations" => Any[
                    Dict("lhs" => "elec", "rhs" => _cp_faq(["k", "b", "s"], kbs, pair)),
                    Dict(
                        "lhs" => "poor", "rhs" => Dict(
                            "op" => "ifelse", "args" => Any[Dict("op" => ">", "args" => Any["aw", 0.5]), 1.0, 0.0]
                        )
                    ),
                    _cp_deq("e", ["k", "b", "s"], kbs, e_rate),
                    _cp_deq(
                        "n", ["k", "b", "i"], kbi,
                        Dict("op" => "*", "args" => Any[-0.1, _cp_ix("n", "k", "b", "i"), _cp_ix("dz", "k")])
                    ),
                    _cp_deq(
                        "aw", ["k", "b"], kb,
                        Dict("op" => "-", "args" => Any[_cp_ix("poor", "k", "b"), _cp_ix("aw", "k", "b")])
                    ),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => Any["gas"], "wrt" => "t"),
                        "rhs" => Dict(
                            "op" => "makearray", "args" => Any[], "regions" => Any[Any[Any[1, _CP_NLEV]]],
                            "values" => Any[0.0]
                        )
                    ),
                ]
            )
        )
    )
end

_cp_bits(v) = reinterpret(UInt64, Float64(v))

# The slots of the whole-domain layout on `cell` of each state that carries
# both cell sets.
function _cp_slots_on(L, cell)
    out = Int[]
    for b in L.u
        dk = findfirst(==("lev"), b.sets)
        db = findfirst(==("bin"), b.sets)
        (dk === nothing || db === nothing) && continue
        for I in CartesianIndices(Tuple(b.storage))
            (I[dk] == cell[1] && I[db] == cell[2]) || continue
            push!(out, b.base + sum((I[d] - first(b.storage[d])) * b.strides[d] for d in eachindex(b.storage)))
        end
    end
    return out
end

@testset "cell_program (API_SPEC §5.8, evaluation at cells)" begin
    prob = esm_problem(_cp_doc(_cp_e_rate()), (0.0, 1.0))
    prog = rhs_program(prob)
    L = tile_layout(prog)
    u = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(L.n_u - 1)]
    aux = zeros(L.n_aux)
    fs = default_forcing_set(prog)
    whole = fill(NaN, L.n_u)
    rhs!(whole, prog, rhs_workspace(prog), u, aux, prob.p, 0.0, fs)

    @testset "every listed cell is the whole-domain value, bit for bit" begin
        for chunk in (1, 2, 4, 64)
            cp = cell_program(prog, ["lev", "bin"]; chunk = chunk)
            # Cells in no particular order, more than one chunk, one twice.
            cells = [(3, 2), (1, 1), (5, 3), (2, 3), (3, 2), (4, 1)]
            C = Int32[c[d] for d in 1:2, c in cells]
            du = fill(NaN, L.n_u)
            rhs!(du, cp, rhs_workspace(cp), u, aux, prob.p, 0.0, fs, C)
            listed = Set{Int}()
            for c in cells, s in _cp_slots_on(L, c)
                @test _cp_bits(du[s]) == _cp_bits(whole[s])
                push!(listed, s)
            end
            # Every other element is left as it was, `gas` included.
            @test all(s -> s in listed || isnan(du[s]), eachindex(du))
        end
    end

    @testset "all cells write every element but the carried state's" begin
        cp = cell_program(prog, ["lev", "bin"]; chunk = 4)
        C = Int32[c[d] for d in 1:2, c in vec(collect(Iterators.product(1:_CP_NLEV, 1:_CP_NBIN)))]
        du = fill(NaN, L.n_u)
        rhs!(du, cp, rhs_workspace(cp), u, aux, prob.p, 0.0, fs, C)
        gas = only(b for b in L.u if b.name == "M.gas")
        glen = prod(length.(gas.storage))
        for s in eachindex(du)
            if gas.base <= s < gas.base + glen
                @test isnan(du[s])
            else
                @test _cp_bits(du[s]) == _cp_bits(whole[s])
            end
        end
    end

    @testset "workspace holds one chunk and repeated cells can alias the input" begin
        cp = cell_program(prog, ["lev", "bin"]; chunk = 2)
        ws = rhs_workspace(cp)
        du = copy(u)
        cell = (3, 2)
        C = Int32[c[d] for d in 1:2, c in fill(cell, 9)]
        rhs!(du, cp, ws, du, aux, prob.p, 0.0, fs, C)
        slots = Set(_cp_slots_on(L, cell))
        @test all(s -> _cp_bits(du[s]) == _cp_bits(s in slots ? whole[s] : u[s]), eachindex(du))
        @test length(ws.u) == 2 * lane_layout(cp.lanes).n_u
        @test length(ws.du) == length(ws.u)
    end

    @testset "nested operator bindings keep their own lane and scalar values" begin
        d = _cp_doc(_cp_e_rate())
        m = d["models"]["M"]
        operators = m["operators"]
        param = "__lane_index"
        params = push!(copy(operators["pair"]["params"]), param)
        body = Dict("op" => "+", "args" => Any[operators["pair"]["body"], param])
        operators["pair"] = Dict("params" => params, "body" => body)
        call(name, extra) = Dict(
            "op" => "apply_operator", "args" => Any[], "name" => name,
            "bindings" => Dict{String, Any}(
                "n" => "n", "k" => "k", "b" => "b", "s" => "s", "tab" => "tab", param => extra
            )
        )
        name = "pair"
        for i in 1:8
            next = "pair_$i"
            body = Dict("op" => "+", "args" => Any[call(name, param), call(name, 2.0)])
            operators[next] = Dict("params" => params, "body" => body)
            name = next
        end
        m["equations"][1]["rhs"]["expr"] = call(name, 1.0)
        p = esm_problem(d, (0.0, 1.0))
        prog2 = rhs_program(p)
        fs2 = default_forcing_set(prog2)
        cp = cell_program(prog2, ["lev", "bin"]; chunk = 4)
        expected = similar(u)
        rhs!(expected, prog2, rhs_workspace(prog2), u, aux, p.p, 0.0, fs2)
        du = fill(NaN, length(u))
        listed = [(3, 2), (1, 1), (5, 3)]
        C = Int32[c[d] for d in 1:2, c in listed]
        rhs!(du, cp, rhs_workspace(cp), u, aux, p.p, 0.0, fs2, C)
        @test all(_cp_bits(du[s]) == _cp_bits(expected[s]) for c in listed for s in _cp_slots_on(L, c))
    end

    @testset "a state whose initial value is a field ic" begin
        # `ic(e) = e0`, an array parameter over the cells: a lane build has no
        # initial state of its own and folds no field ic.
        fd = _cp_doc(_cp_e_rate())
        m = fd["models"]["M"]
        m["variables"]["e0"] = Dict(
            "type" => "parameter", "units" => "1", "shape" => ["lev", "bin", "salt"],
            "default" => [[[0.1 * (k + b + s) for s in 1:2] for b in 1:_CP_NBIN] for k in 1:_CP_NLEV]
        )
        push!(m["equations"], Dict("lhs" => Dict("op" => "ic", "args" => Any["e"]), "rhs" => "e0"))
        fprob = esm_problem(fd, (0.0, 1.0))
        fprog = rhs_program(fprob)
        FL = tile_layout(fprog)
        fu = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(FL.n_u - 1)]
        fw = fill(NaN, FL.n_u)
        rhs!(fw, fprog, rhs_workspace(fprog), fu, zeros(FL.n_aux), fprob.p, 0.0, default_forcing_set(fprog))
        cp = cell_program(fprog, ["lev", "bin"]; chunk = 4)
        C = Int32[c[d] for d in 1:2, c in vec(collect(Iterators.product(1:_CP_NLEV, 1:_CP_NBIN)))]
        du = fill(NaN, FL.n_u)
        rhs!(du, cp, rhs_workspace(cp), fu, zeros(FL.n_aux), fprob.p, 0.0, default_forcing_set(fprog), C)
        gas = only(b for b in FL.u if b.name == "M.gas")
        glen = prod(length.(gas.storage))
        @test all(s -> (gas.base <= s < gas.base + glen) || _cp_bits(du[s]) == _cp_bits(fw[s]), eachindex(du))
    end

    @testset "a read of another cell is refused" begin
        below = Dict(
            "op" => "index", "args" => Any[
                "aw", Dict("op" => "max", "args" => Any[Dict("op" => "-", "args" => Any["k", 1]), 1]), "b",
            ]
        )
        rate = Dict("op" => "*", "args" => Any[_cp_ix("e", "k", "b", "s"), below])
        bprog = rhs_program(esm_problem(_cp_doc(rate), (0.0, 1.0)))
        @test_throws Exception cell_program(bprog, ["lev", "bin"]; chunk = 4)
    end

    @testset "a cell outside its set is refused" begin
        cp = cell_program(prog, ["lev", "bin"]; chunk = 4)
        du = zeros(L.n_u)
        @test_throws ArgumentError rhs!(
            du, cp, rhs_workspace(cp), u, aux, prob.p, 0.0, fs, reshape(Int32[_CP_NLEV + 1, 1], 2, 1)
        )
    end
end
