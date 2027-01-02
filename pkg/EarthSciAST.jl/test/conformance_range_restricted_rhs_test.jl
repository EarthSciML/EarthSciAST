# Conformance: range-restricted, operator-restricted right-hand sides
# (CONFORMANCE_SPEC §5.50; API_SPEC §5.8; issue #540).
#
# Consumes tests/conformance/range_restricted_rhs/manifest.json case by case,
# as its README specifies. Every check is BITWISE against this binding's own
# whole-domain evaluation of the same selected program under `compiler =
# :native`. `RANGE_RHS_CASES` (comma-separated case ids) narrows the run.

using Test
using JSON3
using EarthSciAST

const RRC = EarthSciAST

@testset "Single-cell writers take two linear passes" begin
    for side in (8, 64, 256)
        boxes = [[(i, i), (j, j)] for i in 1:side for j in 1:side]
        visits = Ref(0)
        order = ((visits[] += 1; k) for k in eachindex(boxes))
        stop = length(boxes) + 1
        @test RRC._cell_hits(boxes, order) == (fill((stop, stop), length(boxes)), Int[])
        @test visits[] == 2 * length(boxes)
        push!(boxes, copy(first(boxes)))
        hits, _ = RRC._cell_hits(boxes, eachindex(boxes))
        @test findall(!=((stop + 1, stop + 1)), hits) == [1]
    end
end

@testset "Grid regions skip zero background" begin
    T = RRC._Totals(String[], Dict(), Dict(), Dict(), Set(), Set(), Dict(), Dict(), Dict())
    w = RRC._Walk([], Dict(), [], 0)
    for n in (64, 4096, 65536), width in (1, 2)
        regions = [[[1, n]]]
        values = RRC.ASTExpr[RRC.NumExpr(0.0)]
        for i in 1:width:n
            push!(regions, [[i, i + width - 1]])
            push!(values, RRC.NumExpr(1.0))
        end
        m = RRC.OpExpr("makearray", RRC.ASTExpr[]; regions, values)
        pieces = RRC._regions(T, m, [RRC._At(0, 1)], w, (_, _) -> error("indexed grid"))
        @test length(pieces) == 1
    end
end

const _RRC_DIR = joinpath(
    @__DIR__, "..", "..", "..", "tests", "conformance",
    "range_restricted_rhs"
)

# ---- the generated state (README "The state") ----

function _rrc_fnv1a32(s::AbstractString)
    h = 0x811c9dc5
    for b in codeunits(s)
        h = (h ⊻ UInt32(b)) * 0x01000193
    end
    return h
end

function _rrc_h(hash::UInt32, k::Integer)
    x = hash + 0x9e3779b1 * UInt32(k % UInt32)
    x ⊻= x >> 16
    x *= 0x85ebca6b
    x ⊻= x >> 13
    x *= 0xc2b2ae35
    x ⊻= x >> 16
    return Float64(x) / 2.0^32
end

# The global value of element `g` (global indices) of `v`, whose full shape has
# the extents `ext`.
function _rrc_value(hash::UInt32, g, ext::Vector{Int})
    k = 1
    stride = 1
    for d in eachindex(ext)
        k += (g[d] - 1) * stride
        stride *= ext[d]
    end
    return 0.5 + _rrc_h(hash, k)
end

# Every program is a type of its own, so the helpers that take one mark it
# `@nospecialize`: they compile once, and only the calls into the package
# (`rhs!`, `element_reads`, …) compile per program.

# The global extents of every block of a whole-domain program.
_rrc_extents(@nospecialize(op)) = Dict{String, Vector{Int}}(
    b.name => Int[last(r) for r in b.storage] for b in vcat(
            RRC.tile_layout(op).u,
            RRC.tile_layout(op).aux
        )
)

# A buffer in `blocks`' layout holding the global state; a storage cell outside
# the domain takes its periodic image or NaN.
function _rrc_fill(blocks, n::Int, ext, wrap)
    buf = fill(NaN, n)
    for b in blocks
        hash = _rrc_fnv1a32(b.name)
        if isempty(b.storage)
            buf[b.base] = 0.5 + _rrc_h(hash, 1)
            continue
        end
        extents = ext[b.name]
        for c in CartesianIndices(Tuple(b.storage))
            g = wrap(b, Tuple(c))
            g === nothing && continue
            buf[RRC._tile_slot(b, Tuple(c))] = _rrc_value(hash, g, extents)
        end
    end
    return buf
end

_rrc_bits(x::Float64) = reinterpret(UInt64, x)

function _rrc_dec(d)
    return RRC.Decomposition(
        axes = [
            String(a.index_set) => (period = a.period === nothing ? nothing : Int(a.period),)
                for a in d.axes
        ],
        faces = [String(f[1]) => String(f[2]) for f in d.faces]
    )
end

_rrc_terms(t) = t == "all" ? :all :
    [
        haskey(o, :component) ? RRC.TermOrigin(component = String(o.component)) :
        RRC.TermOrigin(coupling = Int(o.coupling)) for o in t
    ]
_rrc_writes(w) = w == "all" ? :all : String[String(x) for x in w]
_rrc_box(b) = [String(k) => Int(v[1]):Int(v[2]) for (k, v) in pairs(b)]

function _rrc_problem(c, problems)
    mp = haskey(c, :metaparameters) ?
        Dict{String, Int}(String(k) => Int(v) for (k, v) in pairs(c.metaparameters)) :
        Dict{String, Int}()
    document = String(c.document)
    return get!(problems, (document, mp)) do
        RRC.esm_problem(
            joinpath(_RRC_DIR, document), (0.0, 1.0);
            metaparameters = mp, compiler = :native, program_build = true
        )
    end
end

function _rrc_op(c, prob, full_selections)
    prog = RRC.rhs_program(prob)
    writes = _rrc_writes(c.selection.writes)
    terms = _rrc_terms(c.selection.terms)
    if writes === :all && terms === :all
        # Cases sharing the same whole program can reuse its full selection.
        return get!(full_selections, prog) do
            RRC.select(prog; writes, terms)
        end
    end
    return RRC.select(prog; writes, terms)
end

# G: the whole-domain evaluation at the generated state.
function _rrc_whole(@nospecialize(op), @nospecialize(p), t = 0.0)
    L = RRC.tile_layout(op)
    ext = _rrc_extents(op)
    id = (b, g) -> g
    u = _rrc_fill(L.u, L.n_u, ext, id)
    aux = _rrc_fill(L.aux, L.n_aux, ext, id)
    du = fill(NaN, L.n_u)
    RRC.rhs!(du, op, RRC.rhs_workspace(op), u, aux, p, t, RRC.default_forcing_set(op))
    return du, ext
end

# The global coordinates of storage cell `c` of block `b` of a tile, or
# `nothing` for a dead halo cell.
function _rrc_tile_wrap(m, b, c)
    g = c
    for d in eachindex(b.sets)
        cut = get(m.cut, b.sets[d], nothing)
        cut === nothing && continue
        axis, face = cut
        dom = RRC._axis_domain(m, axis, face)
        g[d] in dom && continue
        P = m.period[axis]
        P === nothing && return nothing
        g = Base.setindex(g, g[d] + P * cld(first(dom) - g[d], P), d)
        g[d] in dom || return nothing
    end
    return g
end

# Run one tile against G; return the G slots its owned rows covered.
function _rrc_check_tile!(
        @nospecialize(op), dec, @nospecialize(tile), G, ext, @nospecialize(p); du_shared = nothing
    )
    L = RRC.tile_layout(tile)
    m = RRC._axis_model(op, dec)
    wrap = (b, c) -> _rrc_tile_wrap(m, b, c)
    u = _rrc_fill(L.u, L.n_u, ext, wrap)
    aux = _rrc_fill(L.aux, L.n_aux, ext, wrap)
    u0, aux0 = copy(u), copy(aux)
    du = du_shared === nothing ? fill(NaN, L.n_u) : du_shared
    RRC.rhs!(du, tile, RRC.rhs_workspace(tile), u, aux, p, 0.0, RRC.default_forcing_set(tile))
    @test isequal(u, u0)
    @test isequal(aux, aux0)
    # §5 layout: contiguous bases, column-major strides over storage.
    for (blocks, n) in ((L.u, L.n_u), (L.aux, L.n_aux))
        base = 1
        for b in blocks
            @test b.base == base
            s, len = RRC._box_strides(b.storage)
            @test b.strides == s
            base += isempty(b.storage) ? 1 : len
        end
        @test base - 1 == n
    end
    W = Dict(b.name => b for b in RRC.tile_layout(op).u)
    owned_slots = BitSet()
    covered = Int[]
    for b in L.u
        wb = W[b.name]
        cells = isempty(b.storage) ? [()] : CartesianIndices(Tuple(b.owned))
        for c in cells
            s = isempty(b.storage) ? b.base : RRC._tile_slot(b, Tuple(c))
            gs = isempty(b.storage) ? wb.base : RRC._tile_slot(wb, Tuple(c))
            push!(owned_slots, s)
            push!(covered, gs)
            @test _rrc_bits(du[s]) == _rrc_bits(G[gs])
        end
    end
    if du_shared === nothing
        @test all(k -> k in owned_slots || isnan(du[k]), eachindex(du))
    end
    return covered, owned_slots, L
end

function _rrc_tile_partition(c, prob, full_selections)
    op = _rrc_op(c, prob, full_selections)
    dec = _rrc_dec(c.decomposition)
    want = Dict((String(r.variable), String(r.index_set)) => (Int(r.lo), Int(r.hi)) for r in c.halo)
    @test RRC.halo(op, dec) == want
    G, ext = _rrc_whole(op, prob.p)
    @test all(isfinite, G)
    for tiling in c.tilings
        @testset "tiling $(tiling.id)" begin
            shared = get(tiling, :shared_storage, false) === true
            counts = zeros(Int, length(G))
            du_shared = nothing
            owned_all = BitSet()
            for t in tiling.tiles
                tile = RRC.restrict(op, dec; owned = _rrc_box(t.owned), storage = _rrc_box(t.storage))
                if shared && du_shared === nothing
                    du_shared = fill(NaN, RRC.tile_layout(tile).n_u)
                end
                cov, os, _ = _rrc_check_tile!(op, dec, tile, G, ext, prob.p; du_shared = du_shared)
                union!(owned_all, os)
                for gs in cov
                    counts[gs] += 1
                end
            end
            shared && @test all(k -> k in owned_all || isnan(du_shared[k]), eachindex(du_shared))
            @test all(==(1), counts)
        end
    end
    return
end

function _rrc_expect_error(f, c)
    err = try
        f()
        nothing
    catch e
        e
    end
    # `compiler_refused_rule` is a TreeWalkError, the range_* codes SimulateErrors.
    @test err isa RRC.EarthSciASTError && hasproperty(err, :code)
    (err isa RRC.EarthSciASTError && hasproperty(err, :code)) || return
    @test err.code == String(c.expect_error.code)
    msg = sprint(showerror, err)
    for k in (:variable, :index_set)
        haskey(c.expect_error, k) && @test occursin(String(c.expect_error[k]), msg)
    end
    return
end

_rrc_lane_kind(c) = Symbol(String(c.lane_kind))

function _rrc_lanes(c, prob, full_selections)
    op = _rrc_op(c, prob, full_selections)
    G, ext = _rrc_whole(op, prob.p)
    W = Dict(b.name => b for b in RRC.tile_layout(op).u)
    sets = String[String(s) for s in c.lane_sets]
    lp = RRC.lanes(op, _rrc_lane_kind(c), sets)
    LL = RRC.lane_layout(lp)
    cap = Int(c.capacity)
    ws = RRC.rhs_workspace(lp)
    fs = RRC.default_forcing_set(lp)
    whole = Dict(b.name => b for b in vcat(RRC.tile_layout(op).u, RRC.tile_layout(op).aux))
    # The lane buffer of `blocks` gathered at `cells`.
    function gather(blocks, nper, cells)
        L = size(cells, 2)
        buf = fill(NaN, nper * L)
        for b in blocks
            wb = whole[b.name]
            hash = _rrc_fnv1a32(b.name)
            extents = ext[b.name]
            for l in 1:L
                for (e, rest) in enumerate(CartesianIndices(Tuple(1:x for x in b.extents)))
                    g = _rrc_lane_cell(wb.sets, sets, cells[:, l], b.sets, Tuple(rest))
                    buf[(b.offset + e - 1) * L + l] = _rrc_value(hash, g, extents)
                end
            end
        end
        return buf
    end
    # Lane `l` against `Gs[l]`: `G`, or the whole-domain program at its time.
    function check(du, cells, n; Gs = fill(G, n))
        L = size(cells, 2)
        ok = true
        for b in LL.u
            wb = W[b.name]
            for l in 1:n
                for (e, rest) in enumerate(CartesianIndices(Tuple(1:x for x in b.extents)))
                    g = _rrc_lane_cell(wb.sets, sets, cells[:, l], b.sets, Tuple(rest))
                    gs = RRC._tile_slot(wb, Tuple(g))
                    ok &= _rrc_bits(du[(b.offset + e - 1) * L + l]) == _rrc_bits(Gs[l][gs])
                end
            end
        end
        return ok
    end
    for batch in c.batches
        @testset "batch $(batch.id)" begin
            cells = Int32[Int32(x[d]) for d in eachindex(sets), x in batch.cells]
            n = Int(batch.n)
            u = gather(LL.u, LL.n_u, cells)
            aux = gather(LL.aux, LL.n_aux, cells)
            du = fill(NaN, LL.n_u * size(cells, 2))
            if haskey(batch, :expect_mixed_times)
                # Lanes at different times, refused naming each observed,
                # plain and pre-gathered.
                ts = Float64[Float64(x) for x in batch.times]
                li = RRC.lane_inputs(lp, size(cells, 2))
                RRC.gather_lane_inputs!(li, lp, prob.p, ts[1], fs, cells, n)
                for call in (
                        () -> RRC.rhs!(du, lp, ws, u, aux, prob.p, ts, fs, cells, n),
                        () -> RRC.rhs!(du, lp, ws, u, aux, prob.p, ts, li, cells, n),
                    )
                    err = try
                        call()
                        nothing
                    catch e
                        e
                    end
                    @test err isa ArgumentError &&
                        all(x -> occursin("'$x'", err.msg), batch.expect_mixed_times)
                end
            elseif haskey(batch, :times)
                # A time per lane (U19): lane `l` against the whole-domain
                # program at `times[l]`, plain and pre-gathered.
                ts = Float64[Float64(x) for x in batch.times]
                Gs = [_rrc_whole(op, prob.p, ts[l])[1] for l in 1:n]
                RRC.rhs!(du, lp, ws, u, aux, prob.p, ts, fs, cells, n)
                @test check(du, cells, n; Gs)
                li = RRC.lane_inputs(lp, size(cells, 2))
                RRC.gather_lane_inputs!(li, lp, prob.p, ts[1], fs, cells, n)
                du2 = fill(NaN, LL.n_u * size(cells, 2))
                RRC.rhs!(du2, lp, ws, u, aux, prob.p, ts, li, cells, n)
                @test check(du2, cells, n; Gs)
            else
                RRC.rhs!(du, lp, ws, u, aux, prob.p, 0.0, fs, cells, n)
                @test check(du, cells, n)
                li = RRC.lane_inputs(lp, size(cells, 2))
                RRC.gather_lane_inputs!(li, lp, prob.p, 0.0, fs, cells, n)
                du2 = fill(NaN, LL.n_u * size(cells, 2))
                RRC.rhs!(du2, lp, ws, u, aux, prob.p, 0.0, li, cells, n)
                @test check(du2, cells, n)
                if haskey(c, :negative_control) &&
                        String(batch.id) == String(c.negative_control.batch)
                    a, b = Int.(c.negative_control.swap_lanes)
                    L = size(cells, 2)
                    swap!(buf, nper) = for e in 0:(nper - 1)
                        buf[e * L + a], buf[e * L + b] = buf[e * L + b], buf[e * L + a]
                    end
                    u2, aux2 = copy(u), copy(aux)
                    swap!(u2, LL.n_u)
                    swap!(aux2, LL.n_aux)
                    du3 = fill(NaN, LL.n_u * L)
                    RRC.rhs!(du3, lp, ws, u2, aux2, prob.p, 0.0, fs, cells, n)
                    @test !check(du3, cells, n)
                end
            end
        end
    end
    return
end

# An operator with 0-d states: each share against the whole-domain program's term
# of that cell, and the shares of every cell against its total.
function _rrc_lanes_shares(c, prob, full_selections, rel)
    op = _rrc_op(c, prob, full_selections)
    sets = String[String(s) for s in c.lane_sets]
    terms = Dict{String, String}(String(k) => String(v) for (k, v) in pairs(c.shares))
    TL = RRC.tile_layout(op)
    ext = _rrc_extents(op)
    whole = Dict(b.name => b for b in vcat(TL.u, TL.aux))
    gu, gaux = (_rrc_fill(b, n, ext, (b, g) -> g) for (b, n) in ((TL.u, TL.n_u), (TL.aux, TL.n_aux)))
    fs = RRC.default_forcing_set(op)
    wws = RRC.rhs_workspace(op)
    for batch in c.batches
        @testset "batch $(batch.id)" begin
            L, n = Int(batch.capacity), Int(batch.n)
            lp = RRC.lanes(op, _rrc_lane_kind(c), sets; chunk = min(L, 8), shares = true)
            LL = RRC.lane_layout(lp)
            blocks = Dict(b.name => b for b in vcat(LL.u, LL.aux))
            given = Dict{String, Vector{Float64}}(String(k) => Float64.(v) for (k, v) in pairs(batch.given))
            @test all(b -> b.share == haskey(terms, b.name), values(blocks))
            @test all(name -> isempty(blocks[name].sets), union(keys(terms), keys(given)))
            @test !any(name -> haskey(blocks, String(name)), c.left_out)
            cells = Int32[Int32(x[d]) for d in eachindex(sets), x in batch.cells]
            times = haskey(batch, :times) ? Float64.(batch.times) : zeros(L)
            at(b, name, l, rest) = (
                wb = whole[name];
                isempty(wb.sets) ? wb.base :
                    RRC._tile_slot(wb, Tuple(_rrc_lane_cell(wb.sets, sets, cells[:, l], b.sets, Tuple(rest))))
            )
            # Each lane's state is that of its cell in a whole domain holding the
            # lane's values of the given states. What no rule reads, and every
            # lane past `n`, is NaN.
            function gather(blocks, nper, G)
                buf = fill(NaN, nper * L)
                for b in blocks, l in 1:n
                    b.share && !haskey(given, b.name) && continue
                    for (e, rest) in enumerate(CartesianIndices(Tuple(1:x for x in b.extents)))
                        buf[(b.offset + e - 1) * L + l] =
                            haskey(given, b.name) ? given[b.name][l] : G[at(b, b.name, l, rest)]
                    end
                end
                return buf
            end
            u, aux = gather(LL.u, LL.n_u, gu), gather(LL.aux, LL.n_aux, gaux)
            wholes = map(1:n) do l
                x, y = copy(gu), copy(gaux)
                for (name, v) in given
                    (any(b -> b.name == name, TL.u) ? x : y)[whole[name].base] = v[l]
                end
                RRC.rhs!(fill(NaN, TL.n_u), op, wws, x, y, prob.p, times[l], fs)
            end
            function check(du)
                for b in LL.u
                    of = get(terms, b.name, b.name)
                    @test all(1:n) do l
                        all(enumerate(CartesianIndices(Tuple(1:x for x in b.extents)))) do (e, rest)
                            _rrc_bits(du[(b.offset + e - 1) * L + l]) == _rrc_bits(wholes[l][at(b, of, l, rest)])
                        end
                    end
                    (b.share && get(batch, :every_cell, false)) || continue
                    shares = du[(b.offset * L) .+ (1:n)]
                    @test abs(foldl(+, shares) - wholes[1][whole[b.name].base]) <= rel * sum(abs, shares)
                end
                return
            end
            ws = RRC.rhs_workspace(lp)
            lfs = RRC.default_forcing_set(lp)
            check(RRC.rhs!(fill(NaN, LL.n_u * L), lp, ws, u, aux, prob.p, times, lfs, cells, n))
            li = RRC.lane_inputs(lp, L)
            RRC.gather_lane_inputs!(li, lp, prob.p, times[1], lfs, cells, n)
            check(RRC.rhs!(fill(NaN, LL.n_u * L), lp, ws, u, aux, prob.p, times, li, cells, n))
        end
    end
    return
end

# Array states held as contributions: their blocks, and every cell's contributions
# added against the whole-domain program, at a state that is not zero anywhere and
# at states that are zero but at one cell.
function _rrc_lanes_array_shares(c, prob, full_selections, rel)
    op = _rrc_op(c, prob, full_selections)
    sets = String[String(s) for s in c.lane_sets]
    want = Dict(
        String(name) => [
            (
                [(Symbol(x.kind), x.kind == "cell" ? findfirst(==(x.lane_set), sets) : 0, Int(x.offset)) for x in b.positions],
                Int.(b.extents),
            )
                for b in blocks
        ]
            for (name, blocks) in pairs(c.shares)
    )
    TL = RRC.tile_layout(op)
    ext = _rrc_extents(op)
    whole = Dict(b.name => b for b in vcat(TL.u, TL.aux))
    gu, gaux = (_rrc_fill(b, n, ext, (b, g) -> g) for (b, n) in ((TL.u, TL.n_u), (TL.aux, TL.n_aux)))
    fs = RRC.default_forcing_set(op)
    wws = RRC.rhs_workspace(op)
    evaluate(u) = RRC.rhs!(fill(NaN, TL.n_u), op, wws, u, gaux, prob.p, 0.0, fs)
    size_of(b) = prod(ext[b.name]; init = 1)
    elements(name) = whole[name].base .+ (0:(size_of(whole[name]) - 1))
    cells = Int32[Int32(x[d]) for d in eachindex(sets), x in c.cells]
    N = size(cells, 2)
    # The state with one variable zero but at one cell.
    var = whole[String(c.one_cell.variable)]
    one_cell = map(c.one_cell.cells) do cell
        u = copy(gu)
        u[elements(var.name)] .= 0.0
        for g in CartesianIndices(Tuple(1:e for e in ext[var.name]))
            all(d -> g[findfirst(==(sets[d]), var.sets)] == cell[d], eachindex(sets)) || continue
            slot = RRC._tile_slot(var, Tuple(g))
            u[slot] = gu[slot]
        end
        u
    end
    bits = nothing
    for L in Int.(c.capacities)
        lp = RRC.lanes(op, _rrc_lane_kind(c), sets; chunk = min(L, 8), shares = true)
        LL = RRC.lane_layout(lp)
        for (name, blocks) in want
            @test [([(x.kind, x.set, x.offset) for x in b.positions], b.extents) for b in RRC.lane_blocks(LL, name)] == blocks
        end
        @test all(b -> b.share == haskey(want, b.name) && (b.share || isempty(b.positions)), vcat(LL.u, LL.aux))
        for name in c.own_cell
            b = only(RRC.lane_blocks(LL, String(name)))
            @test !b.share && isempty(b.sets)
        end
        ws = RRC.rhs_workspace(lp)
        lfs = RRC.default_forcing_set(lp)
        # What every cell contributes to each state, and the sum of its sizes.
        function add(G)
            out = Dict(name => zeros(length(elements(name))) for name in keys(want))
            sizes = Dict(name => zeros(length(elements(name))) for name in keys(want))
            for from in 1:L:N
                n = min(L, N - from + 1)
                here = ones(Int32, length(sets), L)
                here[:, 1:n] = cells[:, from:(from + n - 1)]
                function gather(blocks, nper, G)
                    buf = fill(NaN, nper * L)
                    for b in blocks, l in 1:n
                        b.share && continue
                        wb = whole[b.name]
                        for (e, rest) in enumerate(CartesianIndices(Tuple(1:x for x in b.extents)))
                            at = isempty(wb.sets) ? wb.base : RRC._tile_slot(
                                    wb, Tuple(_rrc_lane_cell(wb.sets, sets, here[:, l], b.sets, Tuple(rest)))
                                )
                            buf[(b.offset + e - 1) * L + l] = G[at]
                        end
                    end
                    return buf
                end
                du = fill(NaN, LL.n_u * L)
                RRC.rhs!(du, lp, ws, gather(LL.u, LL.n_u, G), gather(LL.aux, LL.n_aux, gaux), prob.p, 0.0, lfs, here, n)
                for name in keys(want)
                    # By hand, from the element of each slot.
                    by_hand = copy(out[name])
                    bs = RRC.lane_blocks(LL, name)
                    at = [RRC.share_elements!(zeros(Int, prod(b.extents; init = 1) * L), lp, b, here, n) for b in bs]
                    for l in 1:n, (b, els) in zip(bs, at), e in 1:prod(b.extents; init = 1)
                        by_hand[els[(e - 1) * L + l]] += du[(b.offset + e - 1) * L + l]
                    end
                    RRC.add_shares!(out[name], lp, name, du, here, n)
                    RRC.add_shares!(sizes[name], lp, name, abs.(du), here, n)
                    @test _rrc_bits.(by_hand) == _rrc_bits.(out[name])
                end
            end
            return out, sizes
        end
        function close(out, sizes, G)
            for name in keys(want)
                of = G[elements(name)]
                @test all(isfinite, of) && all(abs.(out[name] .- of) .<= rel .* sizes[name])
            end
            return
        end
        out, sizes = add(gu)
        close(out, sizes, evaluate(gu))
        for u in one_cell
            o, s = add(u)
            close(o, s, evaluate(u))
            @test all(x -> any(!iszero, x), values(o))
        end
        # The same cells in the same order: the same bits at every capacity.
        now = Dict(name => _rrc_bits.(x) for (name, x) in out)
        bits === nothing && (bits = now)
        @test bits == now
    end
    return
end

function _rrc_lanes_shares_error(c, prob, full_selections)
    op = _rrc_op(c, prob, full_selections)
    kind, sets = _rrc_lane_kind(c), String[String(s) for s in c.lane_sets]
    _rrc_expect_error(() -> RRC.lanes(op, kind, sets; shares = true), c)
    # Without shares, no lanes hold a 0-d state that a rule writes or reads.
    _rrc_expect_error(() -> RRC.lanes(op, kind, sets), (; expect_error = (; code = "range_box_invalid")))
    return
end

# The global cell of a lane element: the lane sets from `cell`, the others from
# `rest` (in the variable's own set order).
function _rrc_lane_cell(vsets, lane_sets, cell, rest_sets, rest)
    g = Vector{Int}(undef, length(vsets))
    for d in eachindex(vsets)
        k = findfirst(==(vsets[d]), lane_sets)
        if k === nothing
            g[d] = rest[findfirst(==(vsets[d]), rest_sets)]
        else
            g[d] = Int(cell[k])
        end
    end
    return g
end

function _rrc_selection_sum(c, prob)
    prog = RRC.rhs_program(prob)
    F, ext = _rrc_whole(prog, prob.p)
    Wf = Dict(b.name => b for b in RRC.tile_layout(prog).u)
    sumG = zeros(length(F))
    sumA = zeros(length(F))
    for o in c.operators
        op = RRC.select(prog; writes = _rrc_writes(o.writes), terms = _rrc_terms(o.terms))
        @test [b.name for b in RRC.tile_layout(op).aux] == String[String(x) for x in o.aux]
        G, _ = _rrc_whole(op, prob.p)
        for b in RRC.tile_layout(op).u
            fb = Wf[b.name]
            for cc in (isempty(b.storage) ? [()] : CartesianIndices(Tuple(b.storage)))
                s = isempty(b.storage) ? b.base : RRC._tile_slot(b, Tuple(cc))
                fs = isempty(b.storage) ? fb.base : RRC._tile_slot(fb, Tuple(cc))
                sumG[fs] += G[s]
                sumA[fs] += abs(G[s])
            end
        end
    end
    rel = Float64(c.tolerance.rel)
    return @test all(k -> abs(sumG[k] - F[k]) <= rel * sumA[k], eachindex(F))
end

function _rrc_selection_ok(c, prob, full_selections)
    op = _rrc_op(c, prob, full_selections)
    @test [b.name for b in RRC.tile_layout(op).aux] == String[String(x) for x in c.aux]
    G, _ = _rrc_whole(op, prob.p)
    for b in RRC.tile_layout(op).u
        String(b.name) in String.(c.zero_rows) || continue
        n = isempty(b.storage) ? 1 : prod(length, b.storage)
        @test all(==(0.0), G[b.base:(b.base + n - 1)])
    end
    return
end

# ---- element reads ----

# The program of case `c`, its array parameters as forcing slots, so that a
# test can change them.
function _rrc_reads_op(c; metaparameters = get(c, :metaparameters, (;)))
    prob = RRC.esm_problem(
        joinpath(_RRC_DIR, String(c.document)), (0.0, 1.0);
        metaparameters = Dict{String, Int}(String(k) => Int(v) for (k, v) in pairs(metaparameters)),
        compiler = :native, program_build = true, runtime_array_parameters = true
    )
    prog = RRC.rhs_program(prob)
    haskey(c, :selection) || return RRC.select(prog; writes = :all, terms = :all), prob.p
    op = RRC.select(
        prog; writes = _rrc_writes(c.selection.writes), terms = _rrc_terms(c.selection.terms)
    )
    return op, prob.p
end

# Whole-domain inputs a test can change elements of: per state and array
# parameter, its elements in column-major order.
struct _RRCInputs
    op::Any
    p::Any
    ws::Any
    extents::Dict{String, Vector{Int}}
    where_::Dict{String, Tuple{Symbol, Int}}      # (:u | :aux, base) or (:forcing, slot)
end

function _RRCInputs(@nospecialize(op), @nospecialize(p))
    L = RRC.tile_layout(op)
    extents = _rrc_extents(op)
    where_ = Dict{String, Tuple{Symbol, Int}}()
    foreach(b -> where_[b.name] = (:u, b.base), L.u)
    foreach(b -> where_[b.name] = (:aux, b.base), L.aux)
    for (k, s) in enumerate(RRC.forcing_slots(op))
        isempty(s.shape) && continue
        extents[s.name] = s.shape
        where_[s.name] = (:forcing, k)
    end
    return _RRCInputs(op, p, RRC.rhs_workspace(op), extents, where_)
end

# The generated state of trial `seed` (0: the manifest's).
function _rrc_trial(x::_RRCInputs, seed)
    L = RRC.tile_layout(x.op)
    u, aux = zeros(L.n_u), zeros(L.n_aux)
    for (blocks, buf) in ((L.u, u), (L.aux, aux)), b in blocks
        hash = _rrc_fnv1a32(b.name)
        for k in 1:prod(x.extents[b.name]; init = 1)
            buf[b.base + k - 1] = 0.5 + _rrc_h(hash, k + 1000 * seed)
        end
    end
    fs = RRC.default_forcing_set(x.op)
    return (; u, aux, forcing = Dict(k => copy(b) for (k, b) in enumerate(fs.bufs)))
end

function _rrc_change!(f, x::_RRCInputs, v, name, at)
    kind, base = x.where_[name]
    buf = kind === :forcing ? v.forcing[base] : getfield(v, kind)
    off = kind === :forcing ? 0 : base - 1
    for k in at
        buf[off + k] = f(buf[off + k])
    end
    return v
end

function _rrc_rhs(x::_RRCInputs, v)
    fs = RRC.default_forcing_set(x.op)
    isempty(v.forcing) || (fs = RRC.forcing_set(x.op, [v.forcing[k] for k in 1:length(v.forcing)]))
    du = fill(NaN, RRC.tile_layout(x.op).n_u)
    RRC.rhs!(du, x.op, x.ws, v.u, v.aux, x.p, 0.0, fs)
    return du
end

_rrc_only_output(r, output) = RRC.ElementReads(
    filter(e -> e.output == output, r.reads), r.evaluations, r.output_sets,
    r.output_extents, r.extents
)

# The report's elements at one cell, listed out, with whether they are exact.
function _rrc_listed(r, x::_RRCInputs, sets, cell)
    got = RRC.reads_at_cells(r, sets, reshape(Int32.(collect(Int, cell)), length(sets), 1))
    return Dict(
        n => (something(e.at, 1:prod(x.extents[n]; init = 1)), e.exact) for (n, e) in got
    )
end

# Cases for different outputs share the same selected program and trial states.
# Each perturbation below works on a deep copy, leaving the baselines intact.
_rrc_reads_key(c) = Tuple(
    JSON3.write(get(c, k, nothing)) for k in (:document, :metaparameters, :selection)
)

function _rrc_reads_baseline(c, seeds)
    op, p = _rrc_reads_op(c)
    inputs = _RRCInputs(op, p)
    states = [_rrc_trial(inputs, seed) for seed in seeds]
    return (inputs, RRC.element_reads(op), states, [_rrc_rhs(inputs, v) for v in states])
end

function _rrc_element_reads(c, baselines)
    x, report, trials, base = get!(baselines, _rrc_reads_key(c)) do
        _rrc_reads_baseline(c, 0:5)
    end
    output = String(c.output)
    report = _rrc_only_output(report, output)
    sets = String[String(s) for s in c.sets]
    b = only(b for b in RRC.tile_layout(x.op).u if b.name == output)
    all_exact = true
    for want in c.cells
        cell = Int.(collect(want.cell))
        got = _rrc_listed(report, x, sets, cell)
        expected = Dict{String, Vector{Int}}()
        for (n, at) in pairs(want.reads)
            n = String(n)
            L = LinearIndices(Tuple(x.extents[n]))
            ks = at == "every" ? collect(1:length(L)) :
                sort!(Int[isempty(g) ? 1 : L[Int.(collect(g))...] for g in at])
            isempty(ks) || (expected[n] = ks)
        end
        @test Dict(n => collect(at) for (n, (at, _)) in got) == expected
        # Where the elements are exactly those read, each one matters: a
        # change of it changes the output in one of a few trial states.
        slot = RRC._tile_slot(b, Tuple(cell))
        for (n, (at, exact)) in got
            all_exact &= exact
            exact || continue
            for k in at
                @test any(eachindex(trials)) do s
                    v = _rrc_change!(z -> z + 0.3125, x, deepcopy(trials[s]), n, k)
                    _rrc_bits(_rrc_rhs(x, v)[slot]) != _rrc_bits(base[s][slot])
                end
            end
        end
    end
    @test all_exact == c.exact
    return
end

# Every element of every output: with every state element and every array
# parameter element the report does not list set to NaN, the output keeps its
# bits.
function _rrc_unread_elements_do_not_matter(x::_RRCInputs, report, base, G)
    op = x.op
    checked = 0
    for b in RRC.tile_layout(op).u
        own = _rrc_only_output(report, b.name)
        for g in CartesianIndices(Tuple(b.storage))
            read = _rrc_listed(own, x, b.sets, Tuple(g))
            v = deepcopy(base)
            for (n, ext) in x.extents
                have = haskey(read, n) ? Set(read[n][1]) : Set{Int}()
                _rrc_change!(_ -> NaN, x, v, n, (k for k in 1:prod(ext; init = 1) if !(k in have)))
            end
            slot = isempty(b.storage) ? b.base : RRC._tile_slot(b, Tuple(g))
            same = _rrc_bits(_rrc_rhs(x, v)[slot]) == _rrc_bits(G[slot])
            same || @info "an unlisted element is read" output = b.name cell = Tuple(g) read
            @test same
            checked += 1
        end
    end
    return checked
end

# How far `r` reaches along each cut or face set, as `halo` reports it.
function _rrc_reach(r, @nospecialize(op), dec)
    m = RRC._axis_model(op, dec)
    sets = Dict(
        b.name => b.sets for b in vcat(RRC.tile_layout(op).u, RRC.tile_layout(op).aux)
    )
    out = Dict{Tuple{String, String}, Tuple{Int, Int}}()
    for e in r.reads
        e.kind === :state || continue
        for (d, s) in enumerate(sets[e.variable])
            haskey(m.cut, s) || continue
            axis = m.cut[s][1]
            lo, hi = get(out, (e.variable, s), (0, 0))
            o = findfirst(t -> haskey(m.cut, t) && m.cut[t][1] == axis, sets[e.output])
            if o !== nothing
                a = e.axes[d]
                @test a.kind !== :every
                deltas = if a.kind === :runs
                    @test a.axis == o
                    [(q.kind === :offset ? q.at : q.at - x) for q in a.runs for x in q.lo:q.hi]
                else
                    [g - x for xs in e.cells[o] for x in xs for gs in a.ranges for g in gs]
                end
                for k in deltas
                    k = RRC._wrap_offset(m, axis, k)
                    lo, hi = max(lo, -k), max(hi, k)
                end
            end
            out[(e.variable, s)] = (lo, hi)
        end
    end
    return out
end

# Every program of the suite, whatever its cases are about: the element-read
# report never refuses, an element it does not list never matters, and it
# reaches as far as `halo` says wherever `halo` gives an answer.
function _rrc_element_reads_of_every_case(cases, baselines)
    seen = Set{Any}()
    checked = halos = 0
    for c in cases
        String(c.kind) in ("selection_error", "element_reads_cost") && continue
        program = _rrc_reads_key(c)
        key = (program, JSON3.write(get(c, :decomposition, nothing)))
        key in seen && continue
        push!(seen, key)
        @testset "$(c.id)" begin
            x, report, trials, base = get(baselines, program) do
                _rrc_reads_baseline(c, 0:0)
            end
            op = x.op
            checked += _rrc_unread_elements_do_not_matter(x, report, first(trials), first(base))
            if haskey(c, :decomposition) && String(c.kind) != "halo_error"
                dec = _rrc_dec(c.decomposition)
                h = try
                    RRC.halo(op, dec)
                catch err
                    err isa RRC.EarthSciASTError || rethrow()
                    nothing
                end
                if h !== nothing
                    @test _rrc_reach(report, op, dec) == h
                    halos += 1
                end
            end
        end
    end
    @info "element reads of every case" checked halos
    return
end

# The subscript evaluations of the report follow the lengths of the axes,
# whatever the number of cells: each grid takes `work` times the first's.
function _rrc_element_reads_cost(c)
    counts = map(c.grids) do g
        op, _ = _rrc_reads_op(c; metaparameters = (; NX = g.NX, NY = g.NY))
        RRC.element_reads(op).evaluations
    end
    @test first(counts) > 0
    @test counts == [first(counts) * Int(g.work) for g in c.grids]
    return
end

@testset "range_restricted_rhs conformance (§5.50)" begin
    manifest = JSON3.read(read(joinpath(_RRC_DIR, "manifest.json"), String))
    @test manifest.compiler == "native"
    only = get(ENV, "RANGE_RHS_CASES", "")
    pick = isempty(only) ? nothing : Set(split(only, ","))
    problems = Dict{Tuple{String, Dict{String, Int}}, RRC.EsmProblem}()
    full_selections = IdDict{RRC.RhsProgram, RRC.RhsProgram}()
    baselines = Dict{NTuple{3, String}, Tuple}()
    for c in manifest.cases
        pick === nothing || String(c.id) in pick || continue
        @testset "$(c.id)" begin
            k = String(c.kind)
            # Element-read cases build with runtime array parameters instead.
            if k != "element_reads" && k != "element_reads_cost"
                prob = _rrc_problem(c, problems)
            end
            if k == "tile_partition"
                _rrc_tile_partition(c, prob, full_selections)
            elseif k == "tile_ok"
                op = _rrc_op(c, prob, full_selections)
                G, ext = _rrc_whole(op, prob.p)
                dec = _rrc_dec(c.decomposition)
                tile = RRC.restrict(
                    op, dec; owned = _rrc_box(c.tile.owned), storage = _rrc_box(c.tile.storage)
                )
                _rrc_check_tile!(op, dec, tile, G, ext, prob.p)
            elseif k == "tile_error"
                op = _rrc_op(c, prob, full_selections)
                _rrc_expect_error(c) do
                    RRC.restrict(
                        op, _rrc_dec(c.decomposition); owned = _rrc_box(c.tile.owned),
                        storage = _rrc_box(c.tile.storage)
                    )
                end
            elseif k == "halo_ok"
                op = _rrc_op(c, prob, full_selections)
                want = Dict(
                    (String(r.variable), String(r.index_set)) => (Int(r.lo), Int(r.hi))
                        for r in c.halo
                )
                @test RRC.halo(op, _rrc_dec(c.decomposition)) == want
            elseif k == "halo_error"
                op = _rrc_op(c, prob, full_selections)
                _rrc_expect_error(() -> RRC.halo(op, _rrc_dec(c.decomposition)), c)
            elseif k == "selection_sum"
                _rrc_selection_sum(c, prob)
            elseif k == "selection_error"
                _rrc_expect_error(() -> _rrc_op(c, prob, full_selections), c)
            elseif k == "selection_ok"
                _rrc_selection_ok(c, prob, full_selections)
            elseif k == "lanes"
                _rrc_lanes(c, prob, full_selections)
            elseif k == "element_reads"
                _rrc_element_reads(c, baselines)
            elseif k == "element_reads_cost"
                _rrc_element_reads_cost(c)
            elseif k == "lanes_error"
                op = _rrc_op(c, prob, full_selections)
                _rrc_expect_error(c) do
                    RRC.lanes(op, _rrc_lane_kind(c), String[String(s) for s in c.lane_sets])
                end
            else
                @test k == "a case kind this binding recognizes"
            end
        end
    end
    @testset "shares of a total" begin
        rel = Float64(manifest.share_cases.sum_tolerance.rel)
        for c in manifest.share_cases.cases
            pick === nothing || String(c.id) in pick || continue
            @testset "$(c.id)" begin
                prob = _rrc_problem(c, problems)
                if c.kind == "lanes_shares"
                    _rrc_lanes_shares(c, prob, full_selections, rel)
                elseif c.kind == "lanes_array_shares"
                    _rrc_lanes_array_shares(c, prob, full_selections, rel)
                else
                    @test c.kind == "lanes_shares_error"
                    _rrc_lanes_shares_error(c, prob, full_selections)
                end
            end
        end
    end
    @testset "element reads of every case" begin
        cases = [c for c in manifest.cases if pick === nothing || String(c.id) in pick]
        if any(c -> c.kind == "element_reads", cases)
            @test length(baselines) == 1
        end
        _rrc_element_reads_of_every_case(cases, baselines)
    end
    if pick === nothing || "observed_chain" in pick
        @testset "observed chain uses a cached full selection" begin
            c = first(c for c in manifest.cases if c.id == "observed_chain")
            prob = _rrc_problem(c, problems)
            prog = RRC.rhs_program(prob)
            op = full_selections[prog]
            @test op !== prog
            @test op === _rrc_op(c, prob, full_selections)
        end
    end
end
