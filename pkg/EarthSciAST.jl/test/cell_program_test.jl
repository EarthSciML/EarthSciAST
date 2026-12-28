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

include("cell_program_models.jl")

mutable struct _CellReadCounter <: AbstractVector{Float64}
    reads::Int
end
Base.size(::_CellReadCounter) = (6,)
function Base.getindex(v::_CellReadCounter, i::Int)
    v.reads += 1
    return Float64(i)
end

@testset "padding reuses the first active workspace lane" begin
    at = EarthSciAST._CellCopy(0, [1, 4], [1], [1])
    plan = EarthSciAST._LaneCopy(0, [1, 5], 1)
    vals = _CellReadCounter(0)
    buf = EarthSciAST._CellBuffer(vals, [EarthSciAST._CellMove(at, plan)], [3 2 1])
    U = zeros(8)
    EarthSciAST._lane_load!(U, [plan], buf, 3, 1, 2, 4)
    @test vals.reads == 4
    @test U == [2, 1, 2, 2, 5, 4, 5, 5]
end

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

# Exercise the keyword entry point from a caller that knows the kernel type.
_cp_build_columns(prog) = cell_program(prog, ["lon", "lat"]; chunk = 4)

@testset "cell build shares inference across kernel types" begin
    fixtures = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "range_restricted_rhs", "fixtures")
    column = rhs_program(esm_problem(load_path(joinpath(fixtures, "lanes_column.esm")), (0.0, 1.0)))
    pointwise = rhs_program(esm_problem(load_path(joinpath(fixtures, "lanes_pointwise.esm")), (0.0, 1.0)))
    @test typeof(column.f!) !== typeof(pointwise.f!)

    # Inspect the construction body separately from loading and evaluation.
    # The keyword wrapper may infer with a concrete argument, but the body
    # that constructs the program should have only a shared specialization.
    body = Base.bodyfunction(which(cell_program, (typeof(column), Vector{String})))
    method = only(methods(body))
    kernels = map((column, pointwise)) do prog
        cp = _cp_build_columns(prog)
        @test fieldtype(typeof(cp.lanes), :f!) === typeof(cp.lanes.f!)
        typeof(cp.lanes.f!)
    end
    @test kernels[1] !== kernels[2]
    program_args = [mi.specTypes.parameters[end - 1] for mi in Base.specializations(method)]
    @test EarthSciAST.RhsProgram in program_args
    @test all(T -> T === EarthSciAST.RhsProgram, program_args)

    # The helpers the build calls with the program share theirs as well.
    built = (typeof(column), typeof(pointwise), kernels...)
    # A keyword function does its work in a body method of its own. The build
    # leaves no instance of `_array_shapes` for a concrete program whether or
    # not it is specialized, so it is called here directly. Lanes over no index
    # set take `_scalar_lanes`, which `cell_program` does not reach.
    foreach(EarthSciAST._array_shapes, (column, pointwise))
    scalar = rhs_program(esm_problem(load_path(joinpath(fixtures, "lanes_scalar_model.esm")), (0.0, 1.0)))
    EarthSciAST.lanes(scalar, :cells, String[]; chunk = 4)
    @test_throws "no index set" lanes(scalar, :cells, String[]; inputs = ["M.k"])
    built = (built..., typeof(scalar))
    helpers = (
        :_lanes, :_lane_instance, :_lane_carried, :_scalar_lanes, :_array_shapes, :_program_sets, :LaneProgram,
    )
    for helper in helpers
        named = collect(methods(getfield(EarthSciAST, helper)))
        @test !isempty(named)
        keyword = filter(m -> !isempty(Base.kwarg_decl(m)), named)
        bodies = [m for f in map(Base.bodyfunction, keyword) for m in methods(f)]
        for m in union(named, bodies)
            instances = collect(Base.specializations(m))
            # Keyword wrappers may be inlined, but each implementation must be exercised.
            if m ∉ keyword
                @test !isempty(instances)
            end
            @test !any(mi -> any(in(built), Base.unwrap_unionall(mi.specTypes).parameters), instances)
        end
    end
end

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

    # One lane, a batch smaller than a cell list, and more lanes than cells.
    cps = Dict(chunk => cell_program(prog, ["lev", "bin"]; chunk) for chunk in (1, 4, 64))

    @testset "every listed cell is the whole-domain value, bit for bit" begin
        for cp in values(cps)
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
        cp = cps[4]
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

    @testset "the workspace does not grow with the cells, and repeated cells can alias the input" begin
        cp = cps[4]
        ws = rhs_workspace(cp)
        du = copy(u)
        cell = (3, 2)
        C = Int32[c[d] for d in 1:2, c in fill(cell, 9)]
        rhs!(similar(u), cp, ws, u, aux, prob.p, 0.0, fs, C[:, 1:1])
        held = Base.summarysize(ws)
        rhs!(du, cp, ws, du, aux, prob.p, 0.0, fs, C)
        slots = Set(_cp_slots_on(L, cell))
        @test all(s -> _cp_bits(du[s]) == _cp_bits(s in slots ? whole[s] : u[s]), eachindex(du))
        @test Base.summarysize(ws) == held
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
        for i in 1:3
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
        cp = cps[4]
        du = zeros(L.n_u)
        @test_throws ArgumentError rhs!(
            du, cp, rhs_workspace(cp), u, aux, prob.p, 0.0, fs, reshape(Int32[_CP_NLEV + 1, 1], 2, 1)
        )
    end
end

# Each level of `levels` equal bit for bit to the whole-domain evaluation,
# every other element left as it was; with `runtime_array_parameters`, array
# parameters are read from the forcing buffer. The Rust binding's
# tests/cell_program.rs runs the same documents. Two lanes a batch leaves the
# last batch a padding lane and equals no other extent of these documents; the
# documents whose lane form depends on a lane axis of one element also run at
# `chunks = (1, 2)`. Returns the whole-domain values, the program and the last
# cell program.
function _cp_check_levels(doc; runtime_array_parameters::Bool = false, chunks = (2,))
    prob = esm_problem(doc, (0.0, 1.0); runtime_array_parameters = runtime_array_parameters)
    prog = rhs_program(prob)
    L = tile_layout(prog)
    u = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(L.n_u - 1)]
    aux = zeros(L.n_aux)
    fs = default_forcing_set(prog)
    whole = fill(NaN, L.n_u)
    rhs!(whole, prog, rhs_workspace(prog), u, aux, prob.p, 0.0, fs)
    levels = Int32[4, 1, 5, 1, 2]
    local cp
    for chunk in chunks
        cp = cell_program(prog, ["lev"]; chunk = chunk)
        du = fill(NaN, L.n_u)
        rhs!(du, cp, rhs_workspace(cp), u, aux, prob.p, 0.0, fs, reshape(levels, 1, :))
        for s in eachindex(du)
            if ((s - 1) % _CP_NLEV + 1) in levels
                @test _cp_bits(du[s]) == _cp_bits(whole[s])
            else
                @test isnan(du[s])
            end
        end
    end
    return (; whole, prog, cp)
end

@testset "cell_program at levels" begin
    from(sets...) = Dict(k => Dict("from" => s) for (k, s) in sets)

    @testset "a select reads an array parameter and an observed of the state" begin
        kb = from("k" => "lev", "b" => "bin")
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN],
            Dict(
                "code" => Dict(
                    "type" => "parameter", "shape" => ["lev", "bin"], "default" => Any[
                        Any[0.0, 2.0, 1.0], Any[2.0, 3.0, 2.0], Any[1.0, 1.0, 2.0],
                        Any[2.0, 0.0, 3.0], Any[3.0, 2.0, 2.0],
                    ]
                ),
                "x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0),
                "y" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0),
                "left" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                "kept" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
            ),
            Any[
                Dict("lhs" => "left", "rhs" => Dict("op" => "max", "args" => Any[0, Dict("op" => "-", "args" => Any["x", "y"])])),
                Dict(
                    "lhs" => "kept", "rhs" => Dict(
                        "op" => "ifelse", "args" => Any[
                            Dict(
                                "op" => "and", "args" => Any[
                                    Dict("op" => ">", "args" => Any["code", 1.5]),
                                    Dict("op" => "<", "args" => Any["code", 2.5]),
                                ]
                            ), 0, "left",
                        ]
                    )
                ),
                _cp_deq("x", ["k", "b"], kb, _cp_ix("kept", "k", "b")),
                _cp_deq("y", ["k", "b"], kb, 0.0),
            ]
        )
        _cp_check_levels(doc; chunks = (1, 2))
        _cp_check_levels(doc; runtime_array_parameters = true)
    end

    @testset "a makearray overwrites part of a region with an unshaped observed" begin
        nel = 4
        whole = Dict("k" => Any[1, _CP_NLEV], "b" => Any[1, _CP_NBIN], "e" => Any[1, nel])
        tail = Dict("k" => Any[1, _CP_NLEV], "b" => Any[1, _CP_NBIN], "e" => Any[nel - 1, nel])
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN, "el" => nel],
            Dict(
                "z" => Dict("type" => "unknown", "shape" => ["lev", "bin", "el"], "default" => 1.0),
                "rate" => Dict("type" => "unknown"),
                "picked" => Dict("type" => "unknown"),
            ),
            Any[
                Dict(
                    "lhs" => "rate", "rhs" => _cp_faq(
                        ["k", "b", "e"], whole, Dict(
                            "op" => "ifelse", "args" => Any[
                                Dict("op" => "==", "args" => Any["e", 2]), 0,
                                Dict("op" => "*", "args" => Any[2.0, _cp_ix("z", "k", "b", "e")]),
                            ]
                        )
                    )
                ),
                Dict(
                    "lhs" => "picked", "rhs" => _cp_faq(
                        ["m1", "m2", "m3"], Dict("m1" => Any[1, _CP_NLEV], "m2" => Any[1, _CP_NBIN], "m3" => Any[1, nel]),
                        Dict(
                            "op" => "index", "args" => Any[
                                Dict(
                                    "op" => "makearray", "args" => Any[],
                                    "regions" => Any[
                                        Any[Any[1, _CP_NLEV], Any[1, _CP_NBIN], Any[1, nel]],
                                        Any[Any[1, _CP_NLEV], Any[1, _CP_NBIN], Any[nel - 1, nel]],
                                    ],
                                    "values" => Any[0, _cp_faq(["k", "b", "e"], tail, _cp_ix("rate", "k", "b", "e"))]
                                ),
                                "m1", "m2", "m3",
                            ]
                        )
                    )
                ),
                _cp_deq("z", ["k", "b", "e"], from("k" => "lev", "b" => "bin", "e" => "el"), _cp_ix("picked", "k", "b", "e")),
            ]
        )
        _cp_check_levels(doc)
    end

    # g[k, s] = x[k, s] for s ≤ 2, else g[k, s − 2]/2 + `step`: a recurrence
    # along `seq` on a (lev, seq) grid, D(x) = −g.
    function recurrence_doc(step)
        ks = from("k" => "lev", "s" => "seq")
        body = Dict(
            "op" => "ifelse", "args" => Any[
                Dict("op" => "<=", "args" => Any["s", 2]),
                _cp_ix("x", "k", "s"),
                Dict(
                    "op" => "+", "args" => Any[
                        Dict("op" => "*", "args" => Any[0.5, _cp_ix("g", "k", Dict("op" => "-", "args" => Any["s", 2]))]),
                        step,
                    ]
                ),
            ]
        )
        return _cp_model(
            ["lev" => _CP_NLEV, "seq" => 7],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev", "seq"], "default" => 1.0),
                "g" => Dict("type" => "unknown", "shape" => ["lev", "seq"]),
            ),
            Any[
                Dict("lhs" => "g", "rhs" => _cp_faq(["k", "s"], ks, body)),
                _cp_deq("x", ["k", "s"], ks, Dict("op" => "-", "args" => Any[_cp_ix("g", "k", "s")])),
            ]
        )
    end

    @testset "a recurrence along another axis runs in each lane" begin
        # Each level folds along `seq` on its own.
        prog = _cp_check_levels(recurrence_doc(_cp_ix("x", "k", "s")); chunks = (1, 2)).prog
        # A recurrence folding along the lane set itself reads other lanes'
        # cells of that set, so it has no lane form.
        @test_throws Exception cell_program(prog, ["seq"]; chunk = 4)
    end

    # A recurrence along another axis whose body reads the level below reads
    # a neighbouring lane, so it is refused like any other read of another
    # cell.
    @testset "a recurrence reading a neighbouring lane is refused" begin
        below = Dict(
            "op" => "index", "args" => Any[
                "x", Dict("op" => "max", "args" => Any[Dict("op" => "-", "args" => Any["k", 1]), 1]), "s",
            ]
        )
        prog = rhs_program(esm_problem(recurrence_doc(below), (0.0, 1.0)))
        @test_throws Exception cell_program(prog, ["lev"]; chunk = 4)
    end

    # A state-free observed may read other cells of a lane set, another
    # state-free observed's included (a vertical flux divergence of parameters
    # on the level interfaces, as EqWeFiC's `alpha_p`): computed over the whole
    # domain and read at each lane's cell, as Rust gathers it.
    @testset "a state-free observed reads other levels" begin
        nodes = _CP_NLEV + 1
        doc = _cp_model(
            ["lev" => _CP_NLEV, "lev_nodes" => nodes],
            Dict(
                "ze" => Dict("type" => "parameter", "shape" => ["lev_nodes"], "default" => Any[0.0, 1.0, 2.5, 4.0, 6.5, 9.0]),
                "F" => Dict("type" => "parameter", "shape" => ["lev_nodes"], "default" => Any[3.0, 2.0, 2.5, 1.0, 0.5, 0.25]),
                "dz" => Dict("type" => "unknown", "shape" => ["lev"]),
                "flux" => Dict("type" => "unknown", "shape" => ["lev"]),
                "x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
            ),
            Any[
                Dict(
                    "lhs" => "dz", "rhs" => _cp_faq(
                        ["k"], from("k" => "lev"),
                        Dict("op" => "-", "args" => Any[_cp_ix("ze", Dict("op" => "+", "args" => Any["k", 1])), _cp_ix("ze", "k")])
                    )
                ),
                Dict(
                    "lhs" => "flux", "rhs" => _cp_faq(
                        ["k"], from("k" => "lev"),
                        Dict(
                            "op" => "/", "args" => Any[
                                Dict("op" => "-", "args" => Any[_cp_ix("F", Dict("op" => "+", "args" => Any["k", 1])), _cp_ix("F", "k")]),
                                # The thickness of the level below.
                                _cp_ix("dz", Dict("op" => "max", "args" => Any[Dict("op" => "-", "args" => Any["k", 1]), 1])),
                            ]
                        )
                    )
                ),
                _cp_deq("x", ["k"], from("k" => "lev"), Dict("op" => "*", "args" => Any[_cp_ix("flux", "k"), _cp_ix("x", "k")])),
            ]
        )
        _cp_check_levels(doc)
    end

    # An observed with no shape defined by an array `faq` over intervals (the
    # planner's Jacobian fields), one of whose axes the body reads along no
    # index set (the Jacobian's column, `e`): its other axes are named, so it
    # is computed per lane, as Rust's `faq_output_sets` leaves that axis
    # anonymous.
    @testset "an unshaped observed with an anonymous axis" begin
        ncol = 4
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0),
                "w" => Dict("type" => "parameter", "shape" => ["lev", "bin"], "default" => 2.0),
                "jac" => Dict("type" => "unknown"),
            ),
            Any[
                Dict(
                    "lhs" => "jac", "rhs" => _cp_faq(
                        ["r1", "r2", "e"], Dict("r1" => Any[1, _CP_NLEV], "r2" => Any[1, _CP_NBIN], "e" => Any[1, ncol]),
                        Dict("op" => "*", "args" => Any["e", _cp_ix("w", "r1", "r2"), _cp_ix("x", "r1", "r2")])
                    )
                ),
                _cp_deq(
                    "x", ["k", "b"], from("k" => "lev", "b" => "bin"),
                    Dict("op" => "-", "args" => Any[_cp_ix("jac", "k", "b", 3)])
                ),
            ]
        )
        # The state is read through a template reference's bindings (as the
        # planner writes `zsr_water.d_a` with `a = Kelvin.aw[k, b]`), the
        # parameter directly, and `jac` by an observed whose name sorts before
        # it, whose axes are named only once `jac`'s are.
        model = doc["models"]["M"]
        model["operators"] = Dict(
            "scaled" => Dict(
                "params" => Any["a", "c"],
                "body" => Dict("op" => "*", "args" => Any["a", "c"]),
            )
        )
        model["equations"][1]["rhs"]["expr"]["args"][3] = Dict(
            "op" => "apply_operator", "args" => Any[], "name" => "scaled",
            "bindings" => Dict("a" => _cp_ix("x", "r1", "r2"), "c" => 1.5)
        )
        model["variables"]["ajac"] = Dict("type" => "unknown")
        push!(
            model["equations"], Dict(
                "lhs" => "ajac", "rhs" => _cp_faq(
                    ["q1", "q2", "q3"], Dict("q1" => Any[1, _CP_NLEV], "q2" => Any[1, _CP_NBIN], "q3" => Any[1, ncol]),
                    Dict("op" => "*", "args" => Any[2.0, _cp_ix("jac", "q1", "q2", "q3")])
                )
            )
        )
        model["equations"][2]["rhs"]["expr"]["args"][1] = _cp_ix("ajac", "k", "b", 3)
        _cp_check_levels(doc)

        # With the inline output named "bin", shape promotion already knows
        # that axis. The lane build still needs to infer "lev" for r1.
        jac = model["equations"][1]["rhs"]
        jac["output_idx"][2] = "bin"
        jac["ranges"]["bin"] = pop!(jac["ranges"], "r2")
        jac["expr"]["args"][2] = _cp_ix("w", "r1", "bin")
        jac["expr"]["args"][3]["bindings"]["a"] = _cp_ix("x", "r1", "bin")
        _cp_check_levels(doc)
    end

    # An unshaped observed whose output indices range over an index set and
    # over an inline interval (a planner's derivative of a level's value in
    # each of `[1, 4]`) has the axes of both, so it is computed per lane as
    # one whose ranges are of one kind.
    @testset "an unshaped observed over an index set and an inline interval" begin
        levels, columns = Dict("from" => "lev"), Any[1, 4]
        inplace = Dict("op" => "*", "args" => Any["e", _cp_ix("x", "k")])
        referenced = Dict(
            "op" => "apply_operator", "args" => Any[], "name" => "scaled",
            "bindings" => Dict("a" => _cp_ix("x", "k"), "c" => "e")
        )
        for (k, e, shape, body) in (
                (levels, columns, nothing, inplace), (levels, columns, nothing, referenced),
                (levels, Any[1, 1, 4], nothing, inplace),
                (Any[1, _CP_NLEV], columns, nothing, referenced),
                (levels, columns, ["lev", "col"], inplace),
                (levels, Dict("from" => "col"), nothing, referenced),
                (levels, Dict("from" => "col"), ["lev", "col"], inplace),
            )
            jac = Dict{String, Any}("type" => "unknown")
            shape === nothing || (jac["shape"] = shape)
            doc = _cp_model(
                ["lev" => _CP_NLEV, "col" => 4],
                Dict("x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0), "jac" => jac),
                Any[
                    Dict("lhs" => "jac", "rhs" => _cp_faq(["k", "e"], Dict("k" => k, "e" => e), body)),
                    _cp_deq(
                        "x", ["k"], from("k" => "lev"),
                        merge(_cp_faq([], Dict("e" => columns), _cp_ix("jac", "k", "e")), Dict("reduce" => "+"))
                    ),
                ]
            )
            doc["models"]["M"]["operators"] = Dict(
                "scaled" => Dict("params" => Any["a", "c"], "body" => Dict("op" => "*", "args" => Any["a", "c"]))
            )
            _cp_check_levels(doc)
            if shape !== nothing && e == columns
                doc["models"]["M"]["equations"][1]["rhs"]["ranges"]["e"] = Any[1, 3]
                @test_throws "array_shape_mismatch" esm_problem(doc, (0.0, 1.0))
            end
        end
    end

    @testset "definitions that read one over mixed ranges have its axes" begin
        pair = Dict(
            "lhs" => "pair", "rhs" => _cp_faq(
                ["k", "e"], Dict("k" => Dict("from" => "lev"), "e" => Any[1, 4]),
                Dict("op" => "*", "args" => Any[_cp_ix("x", "k"), "e"])
            )
        )
        times(a, b) = Dict("op" => "*", "args" => Any[a, b])
        for (chain, scale) in (
                (["scaled" => times(2, "pair")], 2), (["scaled" => times(2, "pair"), "twice" => times("scaled", 3)], 6),
            )
            vars = Dict{String, Any}("x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0))
            foreach(n -> vars[n] = Dict("type" => "unknown"), ["pair"; first.(chain)])
            doc = _cp_model(
                ["lev" => _CP_NLEV], vars, Any[
                    pair, (Dict("lhs" => n, "rhs" => e) for (n, e) in chain)...,
                    _cp_deq("x", ["k"], from("k" => "lev"), _cp_ix(first(last(chain)), "k", 3)),
                ]
            )
            whole = _cp_check_levels(doc).whole
            u = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(_CP_NLEV - 1)]
            @test whole ≈ 3 * scale .* u
        end
    end

    @testset "mixed operands align their inline columns by position" begin
        # The inline loops of the two operands: under two free names, and under
        # the name of an index set of the same extent on either side or both.
        for (first_loop, second_loop) in (("e", "j"), ("col", "j"), ("e", "col"), ("col", "bin"))
            vars = Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                (n => Dict("type" => "unknown") for n in ("a", "b", "total", "scaled"))...
            )
            operand(name, col, op) = Dict(
                "lhs" => name, "rhs" => _cp_faq(
                    ["k", col], Dict("k" => Dict("from" => "lev"), col => Any[1, 4]),
                    Dict("op" => op, "args" => Any[_cp_ix("x", "k"), col])
                )
            )
            doc = _cp_model(
                ["lev" => _CP_NLEV, "col" => 4, "bin" => 4], vars, Any[
                    operand("a", first_loop, "*"), operand("b", second_loop, "+"),
                    Dict("lhs" => "total", "rhs" => Dict("op" => "+", "args" => ["a", "b"])),
                    Dict("lhs" => "scaled", "rhs" => Dict("op" => "*", "args" => Any[2, "total"])),
                    _cp_deq("x", ["k"], from("k" => "lev"), _cp_ix("scaled", "k", 3)),
                ]
            )
            _cp_check_levels(doc)
        end
    end

    @testset "a mixed contraction reused across bins stays stored" begin
        n = 16
        pair = _cp_faq(
            ["k", "e"], Dict("k" => Dict("from" => "lev"), "e" => [1, n], "j" => Dict("from" => "bin")),
            Dict("op" => "*", "args" => Any[_cp_ix("x", "k", "j"), "e"])
        )
        pair["semiring"] = "sum_product"
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => 32],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0),
                "pair" => Dict("type" => "unknown")
            ),
            Any[
                Dict("lhs" => "pair", "rhs" => pair),
                _cp_deq("x", ["k", "b"], from("k" => "lev", "b" => "bin"), _cp_ix("pair", "k", 1)),
            ]
        )
        cells = _cp_check_levels(doc).cp
        @test length(cells.lanes.f!.observed.ext.f64) == 2 * n
    end

    @testset "inline axis alignment scales with the chain length" begin
        function align_chain(n)
            spec = EarthSciAST._LaneSpec(
                :cells, ["lev"], 4, Dict("x" => ["lev"]), Dict("lev" => zeros(4)),
                EarthSciAST._LaneGather[], Set{String}(), Dict{String, Vector{String}}(),
                Dict{String, Int}(), Dict("lev" => 5), false, nothing, Set{String}(),
                String[], Set{String}()
            )
            shapes = Dict("0" => ["lev", "col"])
            inline = Dict("0" => Set([2]))
            for i in 1:n
                ref = string(i - 1)
                aligned = EarthSciAST._range_align_inline_axes(spec, [ref], shapes, inline, _ -> 16)
                shapes[string(i)] = aligned[ref]
                inline[string(i)] = inline[ref]
            end
            return shapes
        end
        align_chain(2)
        small = @allocated align_chain(256)
        @test (@allocated align_chain(1024)) < 6 * small
    end

    @testset "a definition over mixed ranges is stored like a declared one" begin
        for n in (5, 16), declared in (false, true), mode in (:single, :two, :chain)
            doc = _cp_columns(_CP_NLEV, n, declared, mode)
            (; whole, prog, cp) = _cp_check_levels(doc; chunks = (3,))
            u = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(_CP_NLEV - 1)]
            @test whole ≈ (mode == :chain ? 4 : mode == :two ? n + 2 : 2) .* u
            stored = 3 * n * (mode == :chain ? 2 : 1)
            # `n` elements of each lane of a chunk, in the build for cells and
            # in the one a compiled backend takes, whatever the reader reads.
            @test length(cp.lanes.f!.observed.ext.f64) == stored
            ir = operator_ir(prog; target = Lanes(:columns, ["lev"], 3)).f.rhs
            @test ir.n_total - ir.n_states == stored
        end
    end

    @testset "an inline loop named like the level set remains independent" begin
        for column in (2, 5)
            doc = _cp_model(
                ["lev" => _CP_NLEV],
                Dict("x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0), "jac" => Dict("type" => "unknown")),
                Any[
                    Dict(
                        "lhs" => "jac", "rhs" => _cp_faq(
                            ["k", "lev"], Dict("k" => Dict("from" => "lev"), "lev" => Any[1, _CP_NLEV]),
                            Dict("op" => "*", "args" => Any["lev", _cp_ix("x", "k")])
                        )
                    ),
                    _cp_deq("x", ["k"], from("k" => "lev"), _cp_ix("jac", "k", column)),
                ]
            )
            _cp_check_levels(doc)
        end
    end

    # A template reads an array passed whole at the lane's row, inside a
    # reduction whose `args` name its operand (as EqWeFiC's
    # `bracket_index_in_row` reads a cell's section volumes): the operand
    # names carry no meaning, so the lane reads the row at its cell.
    @testset "a template reads a whole array at the lane's row" begin
        count = Dict(
            "op" => "faq", "args" => Any["axis"], "output_idx" => Any[],
            "ranges" => Dict("j" => Any[1, "n"]), "reduce" => "+",
            "expr" => Dict(
                "op" => "ifelse", "args" => Any[
                    Dict("op" => "<=", "args" => Any[_cp_ix("axis", "row", "j"), "y"]), 1, 0,
                ]
            )
        )
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0),
                "w" => Dict("type" => "parameter", "shape" => ["lev", "bin"], "default" => 1.0),
                "v" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                "kk" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
            ),
            Any[
                Dict(
                    "lhs" => "v", "rhs" => _cp_faq(
                        ["k", "b"], from("k" => "lev", "b" => "bin"),
                        Dict("op" => "*", "args" => Any[_cp_ix("w", "k", "b"), _cp_ix("x", "k", "b")])
                    )
                ),
                Dict(
                    "lhs" => "kk", "rhs" => _cp_faq(
                        ["l", "i"], from("l" => "lev", "i" => "bin"),
                        Dict(
                            "op" => "apply_operator", "args" => Any[], "name" => "count",
                            "bindings" => Dict("axis" => "v", "row" => "l", "y" => _cp_ix("x", "l", "i"), "n" => _CP_NBIN)
                        )
                    )
                ),
                _cp_deq(
                    "x", ["k", "b"], from("k" => "lev", "b" => "bin"),
                    Dict("op" => "-", "args" => Any[_cp_ix("kk", "k", "b")])
                ),
            ]
        )
        doc["models"]["M"]["operators"] = Dict(
            "count" => Dict("params" => Any["axis", "row", "y", "n"], "body" => count)
        )
        # x increases with bin on each row, so the counts are 1, 2, and 3.
        @test _cp_check_levels(doc).whole == repeat([-1.0, -2.0, -3.0]; inner = _CP_NLEV)
    end

    # An array `faq` read at an integer literal along an axis that is no lane
    # set (an elementwise observed the build inlines, read at one element) is
    # its body at that element.
    @testset "an array faq read at a fixed element" begin
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN],
            Dict("x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0)),
            Any[
                _cp_deq(
                    "x", ["k", "b"], from("k" => "lev", "b" => "bin"),
                    Dict(
                        "op" => "-", "args" => Any[
                            _cp_ix(
                                _cp_faq(
                                    ["o1", "o2"], from("o1" => "lev", "o2" => "bin"),
                                    Dict("op" => "*", "args" => Any[2.0, _cp_ix("x", "o1", "o2")])
                                ), "k", 2,
                            ),
                        ]
                    )
                ),
            ]
        )
        _cp_check_levels(doc)
    end

    @testset "a fixed faq element with a ragged contraction" begin
        contracted = _cp_faq(
            ["o1", "o2"],
            merge(from("o1" => "lev", "o2" => "bin"), Dict("j" => Dict("from" => "members", "of" => ["o2"]))),
            Dict("op" => "*", "args" => Any[_cp_ix("x", "o1", "j"), _cp_ix("member", "o2", "j")])
        )
        contracted["reduce"] = "+"
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 1.0),
                "count" => Dict("type" => "parameter", "shape" => ["bin"], "default" => [1, 2, 3]),
                "member" => Dict("type" => "parameter", "shape" => ["bin", "bin"], "default" => 1.0)
            ),
            [_cp_deq("x", ["k", "b"], from("k" => "lev", "b" => "bin"), _cp_ix(contracted, "k", 2))]
        )
        doc["index_sets"]["members"] = Dict(
            "kind" => "ragged", "of" => ["bin"], "offsets" => "count", "values" => "member"
        )
        _cp_check_levels(doc; chunks = (1, 2))
    end

    @testset "a fixed faq element with a reverse window" begin
        contracted = _cp_faq(
            ["i"], merge(from("i" => "bin"), Dict("j" => Dict("from" => "members", "of" => ["i"]))),
            _cp_ix("member", "i", "j")
        )
        contracted["filter"] = jop(">=", "j", "i")
        doc = _cp_model(
            ["lev" => _CP_NLEV, "bin" => _CP_NBIN],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                "count" => Dict("type" => "parameter", "shape" => ["bin"], "default" => [3, 1, 1]),
                "member" => Dict(
                    "type" => "parameter", "shape" => ["bin", "bin"],
                    "default" => [[1.0e16, -1.0e16, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]]
                )
            ),
            [_cp_deq("x", ["k"], from("k" => "lev"), jop("*", _cp_ix("x", "k"), _cp_ix(contracted, 1)))]
        )
        doc["index_sets"]["members"] = Dict(
            "kind" => "ragged", "of" => ["bin"], "offsets" => "count", "values" => "member"
        )
        _cp_check_levels(doc)

        # Both paths must visit 3, 2, 1. The opposite order sums to 1.0.
        contracted["ranges"] = merge(from("i" => "bin"), Dict("j" => [3, -1, 1]))
        @test all(==(0.0), _cp_check_levels(doc).whole)
    end
end

# The set an array `faq`'s output axis runs along, as a lane program reads it:
# a `from` range with no `of` names it; one that spells `of`, even as an empty
# list, does not, and the body's reads decide, as in the Rust binding's
# `array_axis_sets`.
@testset "an array faq's axis set ignores a range that spells `of`" begin
    G = EarthSciAST.expression_from_json(
        Dict(
            "op" => "faq", "args" => Any[], "output_idx" => ["o"],
            "ranges" => Dict("o" => Dict("from" => "lev")),
            "expr" => Dict("op" => "index", "args" => Any["x", "o"]),
        )
    )
    axes = Dict("x" => ["bin"])
    sets(r) = EarthSciAST._range_array_axis_sets!(
        Set{String}(), EarthSciAST.reconstruct(G; ranges = Dict{String, Any}("o" => r)), 1, 1, axes
    )
    @test sets(Dict{String, Any}("from" => "lev")) == Set(["lev"])
    @test sets(Dict{String, Any}("from" => "lev", "of" => String[])) == Set(["bin"])
end

# A scalar parameter whose value is integral but no `Int` (a number
# concentration of 2e19 per kg) is no range bound: the lane build skips it.
@testset "cell_program with an integral scalar parameter beyond Int" begin
    _cp_check_levels(
        _cp_model(
            ["lev" => _CP_NLEV],
            Dict(
                "x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
                "big" => Dict("type" => "parameter", "default" => 2.078702378710519e19)
            ),
            Any[_cp_deq("x", ["k"], Dict("k" => Dict("from" => "lev")), jop("*", -1.0e-20, "big", _cp_ix("x", "k")))]
        )
    )
end

# An operator whose body reads an array parameter at a cell index it is
# passed (`at(dz, k) = dz[k]`): the read is made by the caller (call.jl
# `_tpl_with_lanes`, the binding `"\0lane\0k"`), so in a lane build it must be
# made at the lane's cell, as a direct read `dz[k]` is, not at the lane's
# position in the chunk, which may exceed the levels.
@testset "cell_program: an array parameter read through an operator is read at the cell" begin
    kb = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"))
    st = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => ["lev", "bin"], "default" => 0.0)
    at = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "at",
        "bindings" => Dict("dz" => "dz", "k" => "k")
    )
    doc = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "operator_parameter_read", "authors" => ["test"]),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => _CP_NLEV),
            "bin" => Dict("kind" => "interval", "size" => _CP_NBIN)
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict("at" => Dict("params" => Any["dz", "k"], "body" => _cp_ix("dz", "k"))),
                "variables" => Dict(
                    "x" => st, "y" => st,
                    "dz" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["lev"],
                        "default" => [10.0 * k for k in 1:_CP_NLEV]
                    )
                ),
                "equations" => Any[
                    _cp_deq("x", ["k", "b"], kb, at),
                    _cp_deq("y", ["k", "b"], kb, _cp_ix("dz", "k")),
                ]
            )
        )
    )
    all_cells = vec([(k, b) for k in 1:_CP_NLEV, b in 1:_CP_NBIN])
    # `dz` from the document, and from the forcing buffer (an array a
    # runtime hands over, as an observed of another operator is).
    for runtime_array_parameters in (false, true)
        prob = esm_problem(doc, (0.0, 1.0); runtime_array_parameters = runtime_array_parameters)
        prog = rhs_program(prob)
        L = tile_layout(prog)
        u = zeros(L.n_u)
        aux = zeros(L.n_aux)
        fs = default_forcing_set(prog)
        whole = fill(NaN, L.n_u)
        rhs!(whole, prog, rhs_workspace(prog), u, aux, prob.p, 0.0, fs)
        @test sort!(unique(whole)) == [10.0 * k for k in 1:_CP_NLEV]
        for chunk in (2, 16)
            cp = cell_program(prog, ["lev", "bin"]; chunk = chunk)
            ws = rhs_workspace(cp)
            for cells in ([(3, 2)], [(5, 3), (1, 1)], all_cells)
                du = fill(NaN, L.n_u)
                rhs!(du, cp, ws, u, aux, prob.p, 0.0, fs, Int32[c[d] for d in 1:2, c in cells])
                for c in cells, s in _cp_slots_on(L, c)
                    @test _cp_bits(du[s]) == _cp_bits(whole[s])
                end
            end
        end
    end
end

# The same read through a definition (`takev(vv, kk, bb) = vv[kk, bb]`), of an
# array that is data-fed (a parameter updated from a data source, read from a
# forcing slot) or constant, with cell sets `[lev]` and `[lev, bin]` and
# chunks below and above the number of levels.
@testset "cell_program: a data-fed or constant array bound to a definition is read at the cell" begin
    nl, nb = 4, 2
    vals = Float64[100 * l + b for l in 1:nl, b in 1:nb]
    ranges = Dict("i" => Dict("from" => "lev"), "j" => Dict("from" => "bin"))
    q(e) = _cp_faq(["i", "j"], ranges, e)
    for fed in (true, false)
        v = Dict{String, Any}("type" => "parameter", "shape" => ["lev", "bin"])
        if fed
            v["default"] = 0.0
            v["update"] = Dict("from" => Dict("file_variable" => "Box.v"), "kind" => "data", "source" => "stub")
        else
            v["default"] = [vals[l, :] for l in 1:nl]
        end
        takev = Dict(
            "op" => "apply_operator", "name" => "takev", "args" => Any[],
            "bindings" => Dict("vv" => "Box.v", "kk" => "i", "bb" => "j")
        )
        doc = Dict{String, Any}(
            "esm" => "2.6.0", "metadata" => Dict("name" => "box"),
            "index_sets" => Dict(
                "lev" => Dict("kind" => "interval", "size" => nl),
                "bin" => Dict("kind" => "interval", "size" => nb)
            ),
            "models" => Dict(
                "Box" => Dict(
                    "operators" => Dict(
                        "takev" => Dict("defines" => "takev", "params" => ["vv", "kk", "bb"], "body" => _cp_ix("vv", "kk", "bb"))
                    ),
                    "variables" => Dict(
                        "x" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 0.0),
                        "y" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 0.0),
                        "v" => v
                    ),
                    "equations" => Any[
                        Dict("lhs" => q(Dict("op" => "D", "args" => Any[_cp_ix("x", "i", "j")], "wrt" => "t")), "rhs" => q(takev)),
                        Dict("lhs" => q(Dict("op" => "D", "args" => Any[_cp_ix("y", "i", "j")], "wrt" => "t")), "rhs" => q(_cp_ix("v", "i", "j"))),
                    ]
                )
            )
        )
        fed && (doc["data_sources"] = Dict("stub" => Dict("kind" => "static", "source" => Dict("url_template" => "{stub}"))))
        prob = esm_problem(doc, (0.0, 1.0); compiler = :native, program_build = true)
        prog = rhs_program(prob)
        fs = default_forcing_set(prog)
        if fed
            k = findfirst(s -> s.name == "Box.v", forcing_slots(prog))
            fs = replace_forcing(fs, k, vec(vals))
        end
        L = tile_layout(prog)
        u = zeros(L.n_u)
        aux = zeros(L.n_aux)
        P = parameter_vector(prog)
        whole = fill(NaN, L.n_u)
        rhs!(whole, prog, rhs_workspace(prog), u, aux, P, 0.0, fs)
        @test whole == vcat(vec(vals), vec(vals))
        for (sets, cells, chunk) in (
                (["lev"], Int32[3 4 2], 64), (["lev"], Int32[3 4 2], 2),
                (["lev", "bin"], Int32[3 4 2; 2 1 2], 64),
            )
            cp = cell_program(prog, sets; chunk = chunk)
            du = fill(NaN, L.n_u)
            rhs!(du, cp, rhs_workspace(cp), u, aux, P, 0.0, fs, cells)
            selected = size(cells, 1) == 1 ?
                [(k, b) for k in cells for b in 1:nb] : Tuple.(eachcol(cells))
            slots = Set(s for c in selected for s in _cp_slots_on(L, c))
            @test length(slots) == 2 * length(selected)
            for i in eachindex(du)
                @test _cp_bits(du[i]) == _cp_bits(i in slots ? whole[i] : NaN)
            end
        end
    end
end

@testset "cell_program: boundary and guard on an operator array read" begin
    range = Dict("k" => Dict("from" => "lev"))
    array(set, data) = Dict("type" => "parameter", "units" => "1", "shape" => [set], "default" => data)
    call(j) = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "at",
        "bindings" => Dict("a" => "dz", "j" => j)
    )
    doc(rhs) = Dict(
        "esm" => "2.0.0", "metadata" => Dict("name" => "operator_read", "authors" => ["test"]),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => 4),
            "wet" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict("at" => Dict("params" => ["a", "j"], "body" => _cp_ix("a", "j"))),
                "variables" => Dict(
                    "x" => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"], "default" => 0.0),
                    "dz" => array("lev", [10.0, 20.0, 30.0, 40.0]),
                    "wet_map" => array("wet", [4, 3])
                ),
                "equations" => [_cp_deq("x", ["k"], range, rhs)]
            )
        )
    )
    function check(prog, p, whole, cells, expected)
        L = tile_layout(prog)
        u = zeros(L.n_u)
        aux = zeros(L.n_aux)
        fs = default_forcing_set(prog)
        cp = cell_program(prog, ["lev"]; chunk = 4)
        du = fill(NaN, L.n_u)
        rhs!(du, cp, rhs_workspace(cp), u, aux, p, 0.0, fs, reshape(Int32.(cells), 1, :))
        block = only(L.u)
        slots = [block.base + (k - first(only(block.storage))) * only(block.strides) for k in cells]
        @test whole[slots] == expected
        @test du[slots] == whole[slots]
    end

    function periodic_program(rhs)
        ESA = EarthSciAST
        # Boundary policies enter through the internal build seam. Capture its
        # front door and use it to re-lower the same document over lanes.
        front = Ref{Any}(nothing)
        memo = ESA._ProgramMemo()
        built = ESA._with_range_spec(ESA._CaptureSpec(front, memo)) do
            ESA.Internal.build(
                doc(rhs);
                const_array_boundaries = Dict("M.dz" => [:periodic]), tspan = (0.0, 1.0)
            )
        end
        base = rhs_program(esm_problem(doc(call("k")), (0.0, 1.0)))
        prog = ESA.RhsProgram(
            base.seed, base.compiler, base.writes, base.aux_names, base.reads, base.flat,
            front[], built.f!, base.internal, base.shapes, base.layout, base.maps,
            base.shared, memo, base.passes
        )
        whole = similar(built.u0)
        built.f!(whole, built.u0, built.p, 0.0)
        return prog, built.p, whole
    end

    @testset "periodic seam" begin
        prog, p, whole = periodic_program(call(Dict("op" => "+", "args" => Any["k", 1])))
        check(prog, p, whole, [4, 2], [10.0, 30.0])
    end

    @testset "wet and dry levels in one batch" begin
        rhs = Dict(
            "op" => "ifelse", "args" => Any[
                Dict("op" => "<=", "args" => Any["k", 2]),
                call(_cp_ix("wet_map", "k")), 0.0,
            ]
        )
        prob = esm_problem(doc(rhs), (0.0, 1.0))
        prog = rhs_program(prob)
        L = tile_layout(prog)
        whole = fill(NaN, L.n_u)
        rhs!(whole, prog, rhs_workspace(prog), zeros(L.n_u), zeros(L.n_aux), prob.p, 0.0, default_forcing_set(prog))
        check(prog, prob.p, whole, [4, 2, 1, 3], [0.0, 30.0, 40.0, 0.0])

        prog, p, whole = periodic_program(rhs)
        check(prog, p, whole, [4, 2, 1, 3], [0.0, 30.0, 40.0, 0.0])
    end
end

# The document of the Rust binding's `a_native_program_reports_only_the_state_it_reads`
# (tests/public_rhs_program.rs): three states, of which the equations read `v`.
function _sr_doc()
    ix(n) = Dict("op" => "index", "args" => Any[n, "i", "j"])
    state(x) = Dict("type" => "unknown", "units" => "1", "shape" => ["x", "y"], "default" => x)
    eq(n, rhs) = Dict(
        "lhs" => Dict("op" => "D", "args" => Any[n], "wrt" => "t"),
        "rhs" => Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i", "j"],
            "ranges" => Dict("i" => Dict("from" => "x"), "j" => Dict("from" => "y")), "expr" => rhs
        )
    )
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "reads_one_of_three"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => 3), "y" => Dict("kind" => "interval", "size" => 4)
        ),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "u" => state(1.0), "v" => state(2.0), "w" => state(3.0),
                    "k" => Dict("type" => "parameter", "units" => "1", "default" => 0.3)
                ),
                "equations" => Any[
                    eq("u", Dict("op" => "*", "args" => Any["k", ix("v")])),
                    eq("v", Dict("op" => "*", "args" => Any["k", 1.0])),
                    eq("w", Dict("op" => "*", "args" => Any[-1.0, "k"])),
                ]
            )
        )
    )
end

@testset "state_reads (API_SPEC §5.8): what no equation reads may be stale" begin
    prob = esm_problem(_sr_doc(), (0.0, 1.0))
    prog = rhs_program(prob)
    # Ragged factors are implicit reads even when no RHS names them.
    sets = copy(prog.flat.index_sets)
    sets["edges"] = EarthSciAST.IndexSet("ragged"; of = ["x"], offsets = "u", values = "M.w")
    flat = EarthSciAST.FlattenedSystem(prog.flat; index_sets = sets)
    @test EarthSciAST._program_reads(flat) == Set(["M.u", "M.v", "M.w"])

    v = only(b for b in state_layout(prog) if b.name == "M.v")
    @test state_reads(prog) == [v.offset:(v.offset + prod(v.shape) - 1)]
    @test state_reads(rhs_program(esm_problem(_sr_doc(), (0.0, 1.0); compiler = :interpreter))) === nothing

    fs, n = default_forcing_set(prog), n_states(prog)
    u = [0.25 + 0.5 * i for i in 1:n]
    stale = fill(NaN, n)
    foreach(r -> stale[r] = u[r], state_reads(prog))
    whole = rhs!(zeros(n), prog, rhs_workspace(prog), u, Float64[], prob.p, 0.0, fs)
    @test isequal(rhs!(zeros(n), prog, rhs_workspace(prog), stale, Float64[], prob.p, 0.0, fs), whole)
    cp = cell_program(prog, ["x", "y"]; chunk = 5)
    @test [length(c) for c in (cp.u, cp.du)] == [1, 3]
    C = Int32[c[d] for d in 1:2, c in vec(collect(Iterators.product(1:3, 1:4)))]
    @test isequal(rhs!(zeros(n), cp, rhs_workspace(cp), stale, Float64[], prob.p, 0.0, fs, C), whole)
    lp = lanes(prog, :cells, ["x", "y"]; chunk = 5)
    @test [length(lp.uread), length(lp.ucopy)] == [1, 3]

    # Reads through an operator's bindings and through observeds count; a state
    # held by a rule of zeros that nothing reads does not.
    prog = rhs_program(esm_problem(_cp_doc(_cp_e_rate()), (0.0, 1.0)))
    @test Set(b.name for b in state_layout(prog) if any(r -> b.offset in r, state_reads(prog))) ==
        Set(["M.aw", "M.e", "M.n"])
end

# Cells of one call that differ in the time, in scalar parameters and in the
# state they are evaluated at. `dt` and `w` are read by the rules, through a
# 0-d observed, through an array observed of the state, through one of no state,
# through an operator's binding, in a condition and in a sum.
@testset "cell_program: a time, parameters and a state per cell" begin
    op(o, a...) = Dict("op" => o, "args" => Any[a...])
    ix = _cp_ix
    nlev = 59
    k, b = Dict("from" => "lev"), Dict("from" => "bin")
    kb = Dict("k" => k, "b" => b)
    unknown(shape...) = isempty(shape) ? Dict{String, Any}("type" => "unknown") :
        Dict{String, Any}("type" => "unknown", "shape" => String[shape...])
    par(v) = Dict{String, Any}("type" => "parameter", "default" => v)
    function model(; whole = false)
        vars = Dict{String, Any}(
            "x" => unknown("lev", "bin"), "y" => unknown("lev"),
            "half" => unknown(), "wave" => unknown(), "gain" => unknown("lev"), "loss" => unknown("lev", "bin"),
            "dt" => par(0.7), "w" => par(-1.3), "shared" => par(0.25),
            "c" => merge(par([0.5 + 0.1 * i for i in 1:nlev]), Dict("shape" => ["lev"]))
        )
        foreach(n -> (vars[n]["default"] = 1.0), ("x", "y"))
        call = Dict(
            "op" => "apply_operator", "args" => Any[], "name" => "implicit",
            "bindings" => Dict("v" => ix("x", "k", "b"), "h" => "dt", "g" => "half")
        )
        total = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => Dict("m" => b), "reduce" => "+",
            "expr" => op("*", ix("x", "k", "m"), "half")
        )
        eqs = Any[
            Dict("lhs" => "half", "rhs" => op("/", "dt", 3.0)),
            Dict("lhs" => "wave", "rhs" => op("*", "w", op("sin", op("*", "half", "t")))),
            Dict("lhs" => "gain", "rhs" => _cp_faq(["k"], Dict("k" => k), op("exp", op("*", "dt", ix("c", "k"))))),
            Dict("lhs" => "loss", "rhs" => _cp_faq(["k", "b"], kb, op("*", ix("x", "k", "b"), op("+", "w", ix("gain", "k"))))),
            _cp_deq("x", ["k", "b"], kb, op("+", call, ix("loss", "k", "b"), op("*", "shared", "wave"))),
            _cp_deq(
                "y", ["k"], Dict("k" => k),
                op("ifelse", op(">", op("*", "dt", ix("y", "k")), 0.6), total, op("-", ix("gain", "k"), op("*", "w", "t")))
            ),
        ]
        if whole
            # The sum of `gain` over every level has no value of one level.
            vars["mass"] = unknown()
            sum = Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => Dict("m" => k), "reduce" => "+",
                "expr" => ix("gain", "m")
            )
            push!(eqs, Dict("lhs" => "mass", "rhs" => sum))
            eqs[6]["rhs"]["expr"] = op("-", "mass", op("*", "dt", ix("y", "k")))
        end
        d = _cp_model(["lev" => nlev, "bin" => 3], vars, eqs)
        d["models"]["M"]["operators"] = Dict(
            "implicit" => Dict(
                "params" => Any["v", "h", "g"],
                "body" => op("/", op("-", "g", "v"), op("+", 1.0, op("*", "h", "v")))
            )
        )
        return d
    end
    prob = esm_problem(model(), (0.0, 1.0))
    prog = rhs_program(prob)
    names = [s.name for s in parameters(prog)]
    p0 = Float64[s.default for s in parameters(prog)]
    own = ["M.w", "M.dt"]
    at = [findfirst(==(n), names) for n in own]
    # What a call with values per cell gives for the call: NaN for the named
    # parameters, so a definition that reads one other than per cell shows.
    pc = copy(p0)
    pc[at] .= NaN
    L = tile_layout(prog)
    fs = default_forcing_set(prog)
    state(j) = [0.1 + ((i * 7919 + 31 * j) % 101) / 101 for i in 0:(L.n_u - 1)]
    rng(a, b, c) = a + b * ((c * 37) % 64) / 64
    # The whole domain at cell `c`'s state, time and parameters.
    function reference(q, u, p, t)
        du = fill(NaN, L.n_u)
        return rhs!(du, q, rhs_workspace(q), u, zeros(L.n_aux), p, t, default_forcing_set(q))
    end
    on(lev) = [
        blk.base + sum(((lev, j)[d] - first(r)) * s for (d, (r, s)) in enumerate(zip(blk.storage, blk.strides)))
            for blk in L.u for j in 1:(length(blk.sets) == 1 ? 1 : 3)
    ]

    @testset "$n cells, $chunk at a time" for n in (1, 8, 59), chunk in (1, 8, 64)
        cp = cell_program(prog, ["lev"]; chunk, inputs = own)
        ws = rhs_workspace(cp)
        C = Int32[mod1(7 * c, nlev) for _ in 1:1, c in 1:n]
        ts = [rng(0.0, 9.0, c) for c in 1:n]
        vals = [r == 1 ? rng(-1.0, 2.0, c + 3) : rng(1.0e-6, 2.0, c) for r in 1:2, c in 1:n]
        p(c) = (q = copy(p0); q[at] = vals[:, c]; q)
        for u in (state(1), state(2))
            du = fill(NaN, L.n_u)
            rhs!(du, cp, ws, u, zeros(L.n_aux), pc, ts, fs, C; inputs = vals)
            listed = Int[]
            for c in 1:n
                whole = reference(prog, u, p(c), ts[c])
                s = on(C[1, c])
                @test _cp_bits.(du[s]) == _cp_bits.(whole[s])
                append!(listed, s)
            end
            @test all(i -> i in listed || isnan(du[i]), eachindex(du))
        end
        # Without `inputs`, and with one time, every cell has the call's own;
        # the program without `inputs` gives the same bits.
        plain = cell_program(prog, ["lev"]; chunk)
        for q in (cp, plain)
            du = fill(NaN, L.n_u)
            rhs!(du, q, rhs_workspace(q), state(1), zeros(L.n_aux), p0, 2.5, fs, C)
            whole = reference(prog, state(1), p0, 2.5)
            @test all(c -> _cp_bits.(du[on(C[1, c])]) == _cp_bits.(whole[on(C[1, c])]), 1:n)
        end
        # Two states in one call: every cell once at each.
        U = [state(1) state(2)]
        C2, buffers = hcat(C, C), vcat(fill(2, n), fill(1, n))
        ts2, vals2 = vcat(ts, reverse(ts)), hcat(vals, reverse(vals; dims = 2))
        DU = fill(NaN, L.n_u, 2)
        rhs!(DU, cp, ws, U, zeros(L.n_aux, 2), pc, ts2, fs, C2, buffers; inputs = vals2)
        for c in 1:(2n)
            q = copy(p0)
            q[at] = vals2[:, c]
            whole = reference(prog, U[:, buffers[c]], q, ts2[c])
            s = on(C2[1, c])
            @test _cp_bits.(DU[s, buffers[c]]) == _cp_bits.(whole[s])
        end
    end

    @testset "only the parameter matrix changes within one chunk" begin
        cp = cell_program(prog, ["lev"]; chunk = 4, inputs = own)
        ws, u, a = rhs_workspace(cp), state(1), zeros(L.n_aux)
        C, ts, du = Int32[1 2], [0.25, 0.5], zeros(L.n_u)
        for vals in ([1.0 2.0; 0.1 0.2], [1.0 2.0; 0.3 0.4])
            rhs!(du, cp, ws, u, a, pc, ts, fs, C; inputs = vals)
            for c in 1:2
                q = copy(p0)
                q[at] = vals[:, c]
                whole = reference(prog, u, q, ts[c])
                @test _cp_bits.(du[on(c)]) == _cp_bits.(whole[on(c)])
            end
        end
    end

    @testset "repeated destinations, chunk $chunk" for chunk in (1, 2)
        cp = cell_program(prog, ["lev"]; chunk, inputs = own)
        ws, u, a = rhs_workspace(cp), state(1), zeros(L.n_aux)
        C, du = Int32[1 1], zeros(L.n_u)
        vals = repeat(p0[at], 1, 2)
        rhs!(du, cp, ws, u, a, pc, [0.5, 0.5], fs, C; inputs = vals)
        @test _cp_bits.(du[on(1)]) == _cp_bits.(reference(prog, u, p0, 0.5)[on(1)])
        @test_throws "repeated cell" rhs!(du, cp, ws, u, a, p0, [0.5, 0.6], fs, C)
        vals[2, 2] += 1
        @test_throws "repeated cell" rhs!([du du], cp, ws, [u u], [a a], pc, 0.5, fs, C, [2, 2]; inputs = vals)
    end

    @testset "in-place cost is independent of unlisted buffers" begin
        cp = cell_program(prog, ["lev"]; chunk = 1)
        ws = rhs_workspace(cp)
        function alias_cost(K)
            U, A = repeat(state(1), 1, K), zeros(L.n_aux, K)
            C, buffers = Int32[1 1 2], [1, 1, K]
            f = () -> rhs!(U, cp, ws, U, A, p0, 0.5, fs, C, buffers)
            f()
            whole = reference(prog, state(1), p0, 0.5)
            @test _cp_bits.(U[on(1), 1]) == _cp_bits.(whole[on(1)])
            @test _cp_bits.(U[on(2), K]) == _cp_bits.(whole[on(2)])
            return @allocated f()
        end
        @test alias_cost(2) == alias_cost(128)
    end

    @testset "lanes with their own parameters" begin
        lp = lanes(prog, :columns, ["lev"]; chunk = 4, inputs = own)
        n = 6
        cells = Int32[c for _ in 1:1, c in 1:n]
        nu = lane_layout(lp).n_u
        u = [0.2 + 0.01 * i for i in 1:(nu * n)]
        vals = [r == 1 ? rng(-1.0, 2.0, c + 3) : rng(1.0e-6, 2.0, c) for r in 1:2, c in 1:n]
        ts = [rng(0.0, 9.0, c) for c in 1:n]
        li = lane_inputs(lp, n)
        gather_lane_inputs!(li, lp, pc, 0.0, fs, cells, n)
        for from in (fs, li)
            du = zeros(nu * n)
            rhs!(du, lp, rhs_workspace(lp), u, Float64[], pc, ts, from, cells, n; inputs = vals)
            for c in 1:n
                q = copy(p0)
                q[at] = vals[:, c]
                one = zeros(nu)
                rhs!(one, lp, rhs_workspace(lp), u[c:n:end], Float64[], q, ts[c], fs, cells[:, c:c], 1)
                @test _cp_bits.(du[c:n:end]) == _cp_bits.(one)
            end
        end
    end

    @testset "an observed with no value of one cell refuses cells that differ in it" begin
        wprob = esm_problem(model(; whole = true), (0.0, 1.0))
        wprog = rhs_program(wprob)
        cp = cell_program(wprog, ["lev"]; chunk = 4, inputs = own)
        ws = rhs_workspace(cp)
        u, C = state(1), Int32[1 2 3]
        wfs = default_forcing_set(wprog)
        call(vals) = rhs!(fill(NaN, L.n_u), cp, ws, u, zeros(L.n_aux), p0, 0.5, wfs, C; inputs = vals)
        same = repeat(p0[at], 1, 3)
        moved = copy(same)
        moved[2, 3] += 0.5
        @test_throws "'M.mass'" call(moved)
        # `w` does not reach the sum, so cells may differ in it.
        other = copy(same)
        other[1, 2] += 0.5
        du = call(other)
        for c in 1:3
            q = copy(p0)
            q[at] = other[:, c]
            whole = reference(wprog, u, q, 0.5)
            @test _cp_bits.(du[on(c)]) == _cp_bits.(whole[on(c)])
        end
    end

    @testset "names and sizes are checked" begin
        @test_throws "'M.none'" cell_program(prog, ["lev"]; inputs = ["M.none"])
        @test_throws "'M.c'" cell_program(prog, ["lev"]; inputs = ["M.c"])
        @test_throws "twice" cell_program(prog, ["lev"]; inputs = ["M.w", "M.w"])
        cp = cell_program(prog, ["lev"]; chunk = 4, inputs = own)
        ws = rhs_workspace(cp)
        u, a, C = state(1), zeros(L.n_aux), Int32[1 2]
        bad(t, vals) = rhs!(zeros(L.n_u), cp, ws, u, a, p0, t, fs, C; inputs = vals)
        @test_throws DimensionMismatch bad([0.0], nothing)
        @test_throws DimensionMismatch bad(0.0, zeros(1, 2))
        @test_throws DimensionMismatch bad(0.0, zeros(2, 1))
        U = [u u]
        two(buffers) = rhs!(zeros(L.n_u, 2), cp, ws, U, zeros(L.n_aux, 2), p0, 0.0, fs, C, buffers)
        @test_throws DimensionMismatch two([1])
        @test_throws ArgumentError two([1, 3])
    end

    @testset "singleton calls do not clear a previous large table" begin
        cp = cell_program(prog, ["lev"]; chunk = 8, inputs = own)
        ws, u, a, du = rhs_workspace(cp), state(1), zeros(L.n_aux), zeros(L.n_u)
        rhs!(du, cp, ws, u, a, p0, zeros(nlev), fs, reshape(1:nlev, 1, :))
        large = ws.seen
        for c in 1:nlev
            rhs!(du, cp, ws, u, a, p0, [0.0], fs, fill(c, 1, 1))
        end
        @test length(large) == nlev
        @test length(ws.seen) == 1
    end

    @testset "a call allocates nothing per cell" begin
        cp = cell_program(prog, ["lev"]; chunk = 8, inputs = own)
        ws, u, a, du = rhs_workspace(cp), state(1), zeros(L.n_aux), zeros(L.n_u)
        cost(n) = (
            C = Int32[c for _ in 1:1, c in 1:n]; ts = zeros(n); vals = ones(2, n);
            f = () -> rhs!(du, cp, ws, u, a, p0, ts, fs, C; inputs = vals); f(); @allocated f()
        )
        @test cost(59) == cost(1)
    end
end
