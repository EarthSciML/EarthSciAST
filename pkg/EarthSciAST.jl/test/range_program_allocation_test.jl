# A steady-state call of a cell program, a lane program and the whole-domain
# program allocates nothing, at every width up to the chunk and past it; and a
# cell call's values are the whole-domain program's, bit for bit, whichever
# cells the lanes held before (a call runs only its active lanes).
#
# The document is a small relaxation-style operator of the kind a planner
# derives for a section-by-section solve: cells are `[lev, bin]`; a residual
# state relaxes toward a value two templates (operators) compute;
# a Jacobian-style state over an extra axis carries the derivative of that
# residual (a makearray over its full extent, as a derived Jacobian document
# spells it); an array parameter over the levels and a table over other sets
# are read at each cell; and a chain of observeds, each reading the one before,
# makes more fill levels than inference follows through a flat tuple of them
# (rhs_assembly.jl, `_fill_obs_levels!`).
#
# Allocation is measured inside a function, after warm-up calls, as the
# smallest of several samples (`rhs_alloc_bytes`'s discipline), with the
# serial path pinned (tree_walk_allocation_test.jl explains why).

using Test
include("testutils.jl")
using EarthSciAST

const _RPA_NLEV = 5
const _RPA_NBIN = 3
const _RPA_CHAIN = 36      # past inference's limit of 32 for following a tuple

_rpa_ix(v, subs...) = Dict("op" => "index", "args" => Any[v, subs...])
_rpa_faq(out, ranges, expr) = Dict(
    "op" => "faq", "args" => Any[], "output_idx" => Any[out...], "ranges" => ranges,
    "expr" => expr
)
_rpa_deq(var, out, ranges, rhs) = Dict(
    "lhs" => _rpa_faq(out, ranges, Dict("op" => "D", "args" => Any[_rpa_ix(var, out...)], "wrt" => "t")),
    "rhs" => _rpa_faq(out, ranges, rhs)
)
_rpa_op(op, args...) = Dict("op" => op, "args" => Any[args...])

function _rpa_doc()
    kbi = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"), "i" => Dict("from" => "ion"))
    kbij = Dict(
        "k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"),
        "i" => Dict("from" => "ion"), "j" => Dict("from" => "ion")
    )
    kb = Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin"))
    # The operator: the equilibrium value of ion `i` at cell `(k, b)`, a sum
    # over the other ions through a table.
    target_body = _rpa_op(
        "+", _rpa_ix("dz", "k"),
        Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[],
            "ranges" => Dict("j" => Dict("from" => "ion")), "reduce" => "+",
            "expr" => _rpa_op("*", _rpa_ix("tab", "i", "j"), _rpa_ix("x", "k", "b", "j"))
        )
    )
    target = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "target",
        "bindings" => Dict("x" => "x", "k" => "k", "b" => "b", "i" => "i", "tab" => "tab", "dz" => "dz")
    )
    # A second template, of a scalar: a smooth relaxation rate.
    rate(a) = Dict(
        "op" => "apply_operator", "args" => Any[], "name" => "rate",
        "bindings" => Dict{String, Any}("a" => a)
    )
    var(shape; kw...) = Dict{String, Any}("type" => "unknown", "units" => "1", "shape" => shape, (String(k) => v for (k, v) in kw)...)
    # The chain: `o1` reads the state, `oj` reads `o(j-1)`, and `w` relaxes
    # toward the last.
    chain_vars = Dict{String, Any}("o$j" => var(["lev", "bin"]) for j in 1:_RPA_CHAIN)
    chain_eqs = Any[
        Dict(
            "lhs" => "o$j", "rhs" => _rpa_faq(
                ["k", "b"], kb,
                _rpa_op("+", _rpa_op("*", 0.5, _rpa_ix(j == 1 ? "w" : "o$(j - 1)", "k", "b")), 0.25)
            )
        ) for j in 1:_RPA_CHAIN
    ]
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "range_program_allocation", "authors" => ["test"]),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => _RPA_NLEV),
            "bin" => Dict("kind" => "interval", "size" => _RPA_NBIN),
            "ion" => Dict("kind" => "interval", "size" => 3)
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict(
                    "target" => Dict("params" => Any["x", "k", "b", "i", "tab", "dz"], "body" => target_body),
                    "rate" => Dict(
                        "params" => Any["a"],
                        "body" => _rpa_op("/", "a", _rpa_op("+", 1.0, _rpa_op("*", "a", "a")))
                    )
                ),
                "variables" => Dict(
                    "x" => var(["lev", "bin", "ion"]; default = 1.0),
                    "J" => var(["lev", "bin", "ion", "ion"]; default = 0.0),
                    "w" => var(["lev", "bin"]; default = 0.7),
                    chain_vars...,
                    "resid" => var(["lev", "bin", "ion"]),
                    "wet" => var(["lev", "bin"]),
                    "dz" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["lev"],
                        "default" => [1.0, 1.5, 2.25, 3.0, 4.5]
                    ),
                    "tab" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => ["ion", "ion"],
                        "default" => [[0.1, 0.2, 0.0], [0.05, 0.3, 0.1], [0.0, 0.2, 0.4]]
                    )
                ),
                "equations" => Any[
                    Dict("lhs" => "resid", "rhs" => _rpa_faq(["k", "b", "i"], kbi, _rpa_op("-", target, _rpa_ix("x", "k", "b", "i")))),
                    Dict("lhs" => "wet", "rhs" => _rpa_op("ifelse", _rpa_op(">", "w", 0.5), 1.0, 0.0)),
                    # The residual, relaxed through the template.
                    _rpa_deq(
                        "x", ["k", "b", "i"], kbi,
                        _rpa_op("*", _rpa_ix("wet", "k", "b"), rate(_rpa_ix("resid", "k", "b", "i")))
                    ),
                    # Its Jacobian: d(resid[i])/d(x[j]) = tab[i, j] - (i == j).
                    _rpa_deq(
                        "J", ["k", "b", "i", "j"], kbij,
                        _rpa_op(
                            "-", _rpa_op("-", _rpa_ix("tab", "i", "j"), _rpa_op("ifelse", _rpa_op("==", "i", "j"), 1.0, 0.0)),
                            _rpa_ix("J", "k", "b", "i", "j")
                        )
                    ),
                    _rpa_deq(
                        "w", ["k", "b"], kb,
                        _rpa_op(
                            "-", _rpa_op("+", _rpa_ix("wet", "k", "b"), _rpa_ix("o$(_RPA_CHAIN)", "k", "b")),
                            _rpa_ix("w", "k", "b")
                        )
                    ),
                    chain_eqs...,
                ]
            )
        )
    )
end

# Steady-state bytes of `f()`: the smallest of `samples` calls after `warmup`.
function _rpa_bytes(f; warmup::Int = 3, samples::Int = 5)
    for _ in 1:warmup
        f()
    end
    best = typemax(Int)
    for _ in 1:samples
        best = min(best, @allocated f())
    end
    return best
end

function _rpa_whole_bytes(prog, p, u, aux, fs)
    du = similar(u)
    ws = rhs_workspace(prog)
    return _rpa_bytes(() -> rhs!(du, prog, ws, u, aux, p, 0.0, fs))
end

function _rpa_cell_bytes(cp, p, u, aux, fs, cells)
    du = similar(u)
    ws = rhs_workspace(cp)
    return _rpa_bytes(() -> rhs!(du, cp, ws, u, aux, p, 0.0, fs, cells))
end

function _rpa_lane_bytes(lp, p, cells)
    LL = lane_layout(lp)
    n = size(cells, 2)
    lu = [0.5 + 0.01 * k for k in 1:(LL.n_u * n)]
    laux = zeros(LL.n_aux * n)
    ldu = similar(lu)
    ws = rhs_workspace(lp)
    fs = default_forcing_set(lp)
    plain = _rpa_bytes(() -> rhs!(ldu, lp, ws, lu, laux, p, 0.0, fs, cells, n))
    li = lane_inputs(lp, n)
    gather_lane_inputs!(li, lp, p, 0.0, fs, cells, n)
    gathered = _rpa_bytes(() -> rhs!(ldu, lp, ws, lu, laux, p, 0.0, li, cells, n))
    return plain, gathered
end

withenv("ESS_THREADS_MIN_WORK" => string(typemax(Int))) do
    @testset "merged lane-fastest outputs use the warmed call's width" begin
        # The twin equations merge into one listed-slot kernel. Each array
        # contributes a run of lanes, so the kernel must cut each run.
        vars = Dict(
            v => Dict("type" => "unknown", "units" => "1", "shape" => ["lev"], "default" => 1.0)
                for v in ("a", "b")
        )
        ranges = Dict("k" => Dict("from" => "lev"))
        eqs = [
            _rpa_deq(v, ["k"], ranges, _rpa_op("*", -0.5, _rpa_op("*", _rpa_ix(v, "k"), _rpa_ix(v, "k"))))
                for v in ("a", "b")
        ]
        doc = jdoc(vars, eqs; index_sets = Dict("lev" => Dict("kind" => "interval", "size" => 5)))
        prob = esm_problem(doc, (0.0, 1.0))
        prog = rhs_program(prob)
        L = tile_layout(prog)
        u = collect(1.0:L.n_u)
        aux = zeros(L.n_aux)
        fs = default_forcing_set(prog)
        whole = similar(u)
        rhs!(whole, prog, rhs_workspace(prog), u, aux, prob.p, 0.0, fs)

        cp = cell_program(prog, ["lev"]; chunk = 4)
        ws = rhs_workspace(cp)
        du = fill(NaN, length(u))
        rhs!(du, cp, ws, u, aux, prob.p, 0.0, fs, reshape(Int32[1, 2, 3, 4], 1, :))
        rhs!(du, cp, ws, u, aux, prob.p, 0.0, fs, reshape(Int32[5], 1, :))
        @test ws.ws.glanes == 1
        @test bitsame(du, whole)
    end

    @testset "range programs: a steady-state call allocates nothing" begin
        prob = esm_problem(_rpa_doc(), (0.0, 1.0))
        prog = rhs_program(prob)
        p = prob.p
        L = tile_layout(prog)
        u = [0.1 + ((k * 7919) % 101) / 101 for k in 0:(L.n_u - 1)]
        aux = zeros(L.n_aux)
        fs = default_forcing_set(prog)
        @test _rpa_whole_bytes(prog, p, u, aux, fs) == 0
        chunks = (2, 4)
        cell_programs = [cell_program(prog, ["lev", "bin"]; chunk = c) for c in chunks]
        lane_programs = [lanes(prog, :columns, ["lev", "bin"]; chunk = c) for c in chunks]
        all_cells = vec(collect(Iterators.product(1:_RPA_NLEV, 1:_RPA_NBIN)))
        @testset "cell values are the whole domain's" begin
            whole = fill(NaN, length(u))
            rhs!(whole, prog, rhs_workspace(prog), u, aux, p, 0.0, fs)
            xb = only(b for b in L.u if b.name == "M.x")
            jb = only(b for b in L.u if b.name == "M.J")
            wb = only(b for b in L.u if b.name == "M.w")
            slots(b) = reshape(b.base:(b.base + prod(length.(b.storage)) - 1), length.(b.storage)...)
            xslots, jslots, wslots = slots(xb), slots(jb), slots(wb)
            for cp in cell_programs
                ws = rhs_workspace(cp)
                # Widths that grow and shrink, over cells that move, so a
                # call's inactive lanes hold an earlier call's values.
                for (width, shift) in ((4, 0), (1, 5), (3, 2), (9, 1), (1, 0), (4, 7))
                    sel = circshift(all_cells, shift)[1:width]
                    cells = Int32[c[d] for d in 1:2, c in sel]
                    expected_x = [xslots[k, b, i] for (k, b) in sel, i in axes(xslots, 3)]
                    expected_j = [jslots[k, b, i, j] for (k, b) in sel, i in axes(jslots, 3), j in axes(jslots, 4)]
                    expected_w = [wslots[k, b] for (k, b) in sel]
                    du = fill(NaN, length(u))
                    rhs!(du, cp, ws, u, aux, p, 0.0, fs, cells)
                    for expected in (expected_x, expected_j, expected_w)
                        @test all(isfinite, du[expected])
                        @test reinterpret(UInt64, du[expected]) == reinterpret(UInt64, whole[expected])
                    end
                end
            end
        end
        for (chunk, cp, lp) in zip(chunks, cell_programs, lane_programs), width in (1, 3, 4, 9)
            cells = Int32[c[d] for d in 1:2, c in all_cells[1:width]]
            @testset "chunk $chunk, width $width" begin
                @test _rpa_cell_bytes(cp, p, u, aux, fs, cells) == 0
                plain, gathered = _rpa_lane_bytes(lp, p, cells)
                @test plain == 0
                @test gathered == 0
            end
        end
    end
end
