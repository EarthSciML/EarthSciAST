# One-pass scatter for an equality filter on an output index (scatter.jl,
# esm-spec §4.3.1).
#
# A `faq` whose filter pins an output index by equality (`j == i + 1`) admits
# each contracted point into one output cell. `compiler = :native` folds it as
# one pass over the contracted box (a build-time TABLE when every key is static,
# a generated pass when a key reads a run-time value); `compiler = :interpreter`
# keeps the naive guarded fold over the whole output × contracted box. A key
# that is a ±1 shift of its own contracted index takes the SHIFT form instead:
# the equation is split into pieces the cascade takes as ordinary equations. What is
# pinned here:
#
#   * BIT-IDENTITY of native against the interpreter, on data whose sum changes
#     with the association (`[1e16, 1, -1e16, 1]`), under +, *, max and min
#     (with a NaN in a window), for every shape the rule names;
#   * that the scatter actually FIRED (`:equality_scatter_shift`,
#     `:equality_scatter_table` or `:equality_scatter_pass` in the cascade
#     tally) — a silent decline would make every comparison pass trivially;
#   * that a steady call on a large domain allocates nothing.

using Test
include("testutils.jl")
using EarthSciAST
using ForwardDiff
using JSON3

const ESX = EarthSciAST

_sx(op, args...; kw...) = Dict{String, Any}(
    "op" => op, "args" => Any[args...],
    (String(k) => v for (k, v) in kw)...
)
_sxi(v, is...) = _sx("index", v, is...)
_sxD(v, is...) = _sx("D", _sxi(v, is...); wrt = "t")

# The left-hand side `D(v[is…])` over the index sets `sets`.
_sx_lhs(v, is, sets) = _sx(
    "faq"; output_idx = Any[is...], expr = _sxD(v, is...),
    ranges = Dict{String, Any}(i => Dict("from" => s) for (i, s) in zip(is, sets))
)

# A document with the state `u` (shape `ushape`, held fixed), an optional
# key state `s` (shape `[length(s_vals)]`, held fixed), and `c` over the output
# sets with `D(c[outs…]) = rhs`. `zp` is a scalar parameter with default 0.0
# that a key adds to make itself a run-time key.
function _sx_doc(
        rhs; outs::Vector{String}, osizes::Vector{Int}, ushape::Vector{Int},
        nkeys::Int = 0, rhs_is_whole::Bool = false
    )
    isets = Dict{String, Any}()
    osets = String["O$(d)" for d in eachindex(outs)]
    for (s, n) in zip(osets, osizes)
        isets[s] = Dict("kind" => "interval", "size" => n)
    end
    usets = String["U$(d)" for d in eachindex(ushape)]
    for (s, n) in zip(usets, ushape)
        isets[s] = Dict("kind" => "interval", "size" => n)
    end
    uis = String["a$(d)" for d in eachindex(ushape)]
    zero_u = _sx(
        "faq"; output_idx = Any[uis...], expr = 0.0,
        ranges = Dict{String, Any}(i => Dict("from" => s) for (i, s) in zip(uis, usets))
    )
    vars = Dict{String, Any}(
        "u" => Dict("type" => "unknown", "shape" => usets, "default" => 0.0),
        "c" => Dict("type" => "unknown", "shape" => osets, "default" => 0.0),
        "zp" => Dict("type" => "parameter", "default" => 0.0)
    )
    eqs = Any[
        Dict("lhs" => _sx_lhs("u", uis, usets), "rhs" => zero_u),
        Dict(
            "lhs" => rhs_is_whole ? _sx("D", "c"; wrt = "t") : _sx_lhs("c", outs, osets),
            "rhs" => rhs
        ),
    ]
    if nkeys > 0
        isets["K"] = Dict("kind" => "interval", "size" => nkeys)
        vars["s"] = Dict("type" => "unknown", "shape" => ["K"], "default" => 0.0)
        push!(
            eqs, Dict(
                "lhs" => _sx_lhs("s", ["q"], ["K"]),
                "rhs" => _sx("faq"; output_idx = Any["q"], expr = 0.0, ranges = Dict("q" => Dict("from" => "K")))
            )
        )
    end
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "sx"),
        "index_sets" => isets,
        "models" => Dict("M" => Dict{String, Any}("variables" => vars, "equations" => eqs))
    )
end

# The scattering faq itself.
_sx_faq(; outs, osizes, cr, filt, body, reduce = "+") = _sx(
    "faq"; output_idx = Any[outs...], expr = body, reduce = reduce, filter = filt,
    ranges = merge(
        Dict{String, Any}(o => Dict("from" => "O$(d)") for (d, o) in enumerate(outs)),
        Dict{String, Any}(k => Any[v...] for (k, v) in cr)
    )
)

# Initial conditions: `u` from `uval(idx...)`, `s` from `svals`.
function _sx_ics(ushape, uval; svals = Float64[])
    ics = Dict{String, Any}()
    for I in CartesianIndices(Tuple(ushape))
        t = Tuple(I)
        ics["M.u[" * join(t, ",") * "]"] = Float64(uval(t...))
    end
    for (q, v) in enumerate(svals)
        ics["M.s[$q]"] = v
    end
    return ics
end

function _sx_run(doc, ics; compiler = :native)
    f!, u0, p, _t, vm, rep = ESX.Internal.build(doc; initial_conditions = ics, compiler = compiler)
    tally = rep.counts
    du = fill(NaN, length(u0))
    f!(du, u0, p, 0.0)
    names = sort!(String[k for k in keys(vm) if startswith(k, "M.c[")])
    return (
        du = Float64[du[vm[k]] for k in names], names = names, tally = tally,
        f! = f!, u0 = u0, p = p, vm = vm,
    )
end

_sx_bits(v) = reinterpret(UInt64, v)
_sx_fired(t) = get(t, :equality_scatter_table, 0) + get(t, :equality_scatter_pass, 0) +
    get(t, :equality_scatter_shift, 0)

# native ≡ interpreter bit for bit, with the scatter fired (`form` = :table or
# :pass, or `nothing` to only require one of them).
function _sx_check(doc, ics; form = nothing, nfired = 1)
    a = _sx_run(doc, ics)
    b = _sx_run(doc, ics; compiler = :interpreter)
    @test a.names == b.names
    @test _sx_bits(a.du) == _sx_bits(b.du)
    if form === :shift
        @test get(a.tally, :equality_scatter_shift, 0) == nfired
    elseif form === :table
        @test get(a.tally, :equality_scatter_table, 0) == nfired
    elseif form === :pass
        @test get(a.tally, :equality_scatter_pass, 0) == nfired
    else
        @test _sx_fired(a.tally) == nfired
    end
    @test _sx_fired(b.tally) == 0
    return a, b
end

# A static key `e`, and the same key read through the parameter `zp`
# (default 0.0), which makes it a run-time key.
_sx_rt(e) = _sx("+", e, "zp")

const _SX_CANCEL = (1.0e16, 1.0, -1.0e16, 1.0)

# A scatter whose box is a NEST: `D(c[j(, m)]) = ⊕_{p, k ∈ members(p) : j == key}`,
# `k` ranging over the ragged `members` of the contracted parent `p` (row `p`'s
# members are `rows[p]`, stored as the offsets `rowLen` and the padded values
# `rowMem`). The body reads `u` at the member; `keyf(member)` is the key.
function _sx_ragged_doc(
        ncell::Int, rows::Vector{Vector{Int}}; pname = "r", cname = "k",
        keyf = m -> m, nfree = 0, reduce = "+", child_first = true, extra = nothing,
        rt = false
    )
    nrow = length(rows)
    nmem = max(1, maximum(r -> isempty(r) ? 0 : maximum(r), rows; init = 0), ncell)
    maxlen = max(1, maximum(length, rows; init = 0))
    mem = [vcat(r, zeros(Int, maxlen - length(r))) for r in rows]
    outs = nfree > 0 ? ["j", "m"] : ["j"]
    osets = nfree > 0 ? ["O1", "F"] : ["O1"]
    isets = Dict{String, Any}(
        "O1" => Dict("kind" => "interval", "size" => ncell),
        "U1" => Dict("kind" => "interval", "size" => nmem),
        "rows" => Dict("kind" => "interval", "size" => nrow),
        "maxLen" => Dict("kind" => "interval", "size" => maxlen),
        "members" => Dict(
            "kind" => "ragged", "of" => ["rows"], "offsets" => "rowLen", "values" => "rowMem"
        ),
    )
    nfree > 0 && (isets["F"] = Dict("kind" => "interval", "size" => nfree))
    vars = Dict{String, Any}(
        "u" => Dict("type" => "unknown", "shape" => ["U1"], "default" => 0.0),
        "c" => Dict("type" => "unknown", "shape" => osets, "default" => 0.0),
        "rowLen" => Dict("type" => "unknown", "shape" => ["rows"]),
        "rowMem" => Dict("type" => "unknown", "shape" => ["rows", "maxLen"]),
        "zp" => Dict("type" => "parameter", "default" => 0.0),
    )
    member = _sxi("rowMem", pname, cname)
    e = keyf(member)
    filt = _sx("==", "j", rt ? _sx_rt(e) : e)
    extra === nothing || (filt = _sx("and", filt, extra))
    body = _sx("*", _sxi("u", member), _sx("+", 1.0, _sx("*", 0.0, pname)))
    nfree > 0 && (body = _sx("*", body, _sx("+", "m", 0.5)))
    cr = cname => Dict("from" => "members", "of" => [pname])
    pr = pname => Dict("from" => "rows")
    rng = Pair{String, Any}[(child_first ? (cr, pr) : (pr, cr))...]
    for (o, s) in zip(outs, osets)
        push!(rng, o => Dict("from" => s))
    end
    rhs = _sx("faq"; output_idx = Any[outs...], expr = body, reduce = reduce, filter = filt, ranges = Dict{String, Any}(rng))
    eqs = Any[
        Dict("lhs" => _sx_lhs("u", ["a"], ["U1"]), "rhs" => _sx("faq"; output_idx = Any["a"], expr = 0.0, ranges = Dict("a" => Dict("from" => "U1")))),
        Dict("lhs" => "rowLen", "rhs" => jconst(Int[length(r) for r in rows])),
        Dict("lhs" => "rowMem", "rhs" => jconst(mem)),
        Dict("lhs" => _sx_lhs("c", outs, osets), "rhs" => rhs),
    ]
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "sxr"), "index_sets" => isets,
        "models" => Dict("M" => Dict{String, Any}("variables" => vars, "equations" => eqs))
    )
end

_sx_ragged_ics(uval) = Dict{String, Any}("M.u[$i]" => v for (i, v) in enumerate(uval))

@testset "one-pass equality scatter (scatter.jl)" begin

    @testset "+ on cancelling data keeps the visit order" begin
        # Cell j receives the points (i = j, k = 1..4): `((1e16 + 1) - 1e16) + 1`
        # is 1.0 in the naive order and something else in any other.
        for key in ("i", _sx("+", _sx("-", "i", 1), 1)), rt in (false, true)
            e = rt ? _sx_rt(key) : key
            rhs = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 4], "k" => [1, 4]),
                filt = _sx("==", "j", e), body = _sxi("u", "i", "k")
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [4, 4])
            a, _ = _sx_check(doc, _sx_ics([4, 4], (i, k) -> _SX_CANCEL[k]); form = rt ? :pass : :shift)
            @test all(==(1.0), a.du)
        end
        # Pinned by the SLOW contracted index (k), the terms of a cell run along
        # the fast one.
        rhs = _sx_faq(
            outs = ["j"], osizes = [4], cr = Dict("i" => [1, 4], "k" => [1, 4]),
            filt = _sx("==", "k", "j"), body = _sxi("u", "i", "k")
        )
        doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [4, 4])
        a, _ = _sx_check(doc, _sx_ics([4, 4], (i, k) -> _SX_CANCEL[i]); form = :shift)
        @test all(==(1.0), a.du)
        # Many points to one cell through a `const` gather (a static key the
        # build evaluates through the compiled node, not an affine form).
        map8 = [1, 1, 1, 1, 2, 2, 2, 2]
        for rt in (false, true)
            e = _sxi(jconst(map8), "i")
            rhs = _sx_faq(
                outs = ["j"], osizes = [3], cr = Dict("i" => [1, 8]),
                filt = _sx("==", rt ? _sx_rt(e) : e, "j"), body = _sxi("u", "i")
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [3], ushape = [8])
            a, _ = _sx_check(doc, _sx_ics([8], i -> _SX_CANCEL[mod1(i, 4)]); form = rt ? :pass : :table)
            @test a.du == [1.0, 1.0, 0.0]
        end
    end

    @testset "⊕ ∈ {+, *, max, min}, NaN in a window" begin
        map8 = [2, 2, 2, 1, 1, 3, 3, 3]
        vals = [1.0, NaN, 3.0, -2.0, 5.0, 0.5, -0.0, 4.0]
        for red in ("+", "*", "max", "min"), rt in (false, true)
            e = _sxi(jconst(map8), "i")
            rhs = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 8]), reduce = red,
                filt = _sx("==", "j", rt ? _sx_rt(e) : e),
                body = _sx("*", _sxi("u", "i"), 1.5)
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [8])
            _sx_check(doc, _sx_ics([8], i -> vals[i]); form = rt ? :pass : :table)
        end
    end

    @testset "2-D output, both indices pinned" begin
        for rt in (false, true)
            e1 = _sx("+", "i", 1)
            rhs = _sx_faq(
                outs = ["j1", "j2"], osizes = [5, 4], cr = Dict("i" => [1, 4], "k" => [1, 4]),
                filt = _sx("and", _sx("==", "j1", rt ? _sx_rt(e1) : e1), _sx("==", "k", "j2")),
                body = _sx("*", _sxi("u", "i", "k"), _sx("+", "j1", _sx("*", 0.25, "j2")))
            )
            doc = _sx_doc(rhs; outs = ["j1", "j2"], osizes = [5, 4], ushape = [4, 4])
            _sx_check(doc, _sx_ics([4, 4], (i, k) -> 0.1 * i - 0.3 * k); form = rt ? :pass : :shift)
        end
        # Two pinned keys mapping several points onto each cell, cancelling.
        rhs = _sx_faq(
            outs = ["j1", "j2"], osizes = [2, 2], cr = Dict("i" => [1, 4], "k" => [1, 4]),
            filt = _sx(
                "and", _sx("==", "j1", _sxi(jconst([1, 1, 2, 2]), "k")),
                _sx("==", "j2", _sxi(jconst([2, 1, 2, 1]), "i"))
            ),
            body = _sxi("u", "i", "k")
        )
        doc = _sx_doc(rhs; outs = ["j1", "j2"], osizes = [2, 2], ushape = [4, 4])
        _sx_check(doc, _sx_ics([4, 4], (i, k) -> _SX_CANCEL[i] * k); form = :table)
    end

    @testset "a free output index stays an outer loop" begin
        for rt in (false, true), red in ("+", "max")
            e = _sx("+", "i", 1)
            rhs = _sx_faq(
                outs = ["j", "m"], osizes = [5, 3], cr = Dict("i" => [1, 4]), reduce = red,
                filt = _sx("==", "j", rt ? _sx_rt(e) : e),
                body = _sx("*", _sxi("u", "i", "m"), _sx("+", "m", 0.5))
            )
            doc = _sx_doc(rhs; outs = ["j", "m"], osizes = [5, 3], ushape = [4, 3])
            _sx_check(doc, _sx_ics([4, 3], (i, m) -> _SX_CANCEL[i] + m); form = rt ? :pass : :shift)
        end
        # The free index read by a remaining conjunct.
        rhs = _sx_faq(
            outs = ["m", "j"], osizes = [3, 4], cr = Dict("i" => [1, 4], "k" => [1, 3]),
            filt = _sx("and", _sx("<=", "k", "m"), _sx("==", "j", "i")),
            body = _sxi("u", "i", "k")
        )
        doc = _sx_doc(rhs; outs = ["m", "j"], osizes = [3, 4], ushape = [4, 3])
        _sx_check(doc, _sx_ics([4, 3], (i, k) -> _SX_CANCEL[mod1(i + k, 4)]); form = :shift)
    end

    @testset "a key outside the range, or not an integer, is skipped" begin
        for key in (
                    _sx("+", "i", 3), _sx("-", "i", 3), _sx("/", "i", 2),
                    _sx("*", "i", 0.5), _sx("-", 0, "i"),
                ),
                rt in (false, true)
            rhs = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 6]),
                filt = _sx("==", "j", rt ? _sx_rt(key) : key),
                body = _sx("+", _sxi("u", "i"), 1.0)
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [6])
            _sx_check(doc, _sx_ics([6], i -> 10.0 * i); form = rt ? :pass : nothing)
        end
        # Run-time keys read from a state: in range, out of range, non-integer,
        # NaN, negative.
        svals = [2.0, 7.0, 2.5, 1.0, NaN, -1.0, 4.0, 2.0]
        for red in ("+", "min")
            rhs = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 8]), reduce = red,
                filt = _sx("==", _sxi("s", "i"), "j"), body = _sxi("u", "i")
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [8], nkeys = 8)
            a, _ = _sx_check(doc, _sx_ics([8], i -> _SX_CANCEL[mod1(i, 4)] * i; svals = svals); form = :pass)
        end
    end

    @testset "equality together with an ordering conjunct folds ascending" begin
        for rt in (false, true)
            e = "k"
            rhs = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 4], "k" => [1, 4]),
                filt = _sx("and", _sx("==", "j", rt ? _sx_rt(e) : e), _sx("<=", "j", "i")),
                body = _sxi("u", "i", "k")
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [4, 4])
            _sx_check(doc, _sx_ics([4, 4], (i, k) -> _SX_CANCEL[i]); form = rt ? :pass : :table)
        end
        # `i >= j` with an equality: not a reverse scan (the filter is a
        # conjunction), so it folds ascending too.
        rhs = _sx_faq(
            outs = ["j"], osizes = [3], cr = Dict("i" => [1, 8]),
            filt = _sx("and", _sx(">=", "i", "j"), _sx("==", "j", _sxi(jconst([1, 1, 2, 2, 1, 1, 3, 3]), "i"))),
            body = _sxi("u", "i")
        )
        doc = _sx_doc(rhs; outs = ["j"], osizes = [3], ushape = [8])
        _sx_check(doc, _sx_ics([8], i -> _SX_CANCEL[mod1(i, 4)]); form = :table)
    end

    @testset "one output index pinned twice" begin
        for rt in (false, true)
            rhs = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 4], "k" => [1, 4]),
                filt = _sx("and", _sx("==", "j", rt ? _sx_rt("k") : "k"), _sx("==", "j", _sx("-", 5, "i"))),
                body = _sx("+", _sxi("u", "i", "k"), 0.5)
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [4], ushape = [4, 4])
            _sx_check(doc, _sx_ics([4, 4], (i, k) -> 3.0 * i + k); form = rt ? :pass : :shift, nfired = rt ? 1 : 2)
        end
    end

    @testset "a step range on the pinned axis" begin
        # The output axis is the even cells 2, 4, …, 10 of a [2, 2, 10] range.
        for rt in (false, true)
            rhs = _sx(
                "faq"; output_idx = Any["j"], expr = _sxi("u", "i"),
                filter = _sx("==", "j", rt ? _sx_rt(_sx("+", "i", 1)) : _sx("+", "i", 1)),
                ranges = Dict{String, Any}("j" => Any[2, 2, 10], "i" => Any[1, 10])
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [5], ushape = [10])
            doc["models"]["M"]["equations"][2]["lhs"] = _sx(
                "faq"; output_idx = Any["j"], expr = _sxD("c", _sx("/", "j", 2)),
                ranges = Dict{String, Any}("j" => Any[2, 2, 10])
            )
            _sx_check(doc, _sx_ics([10], i -> 1.5 * i); form = rt ? :pass : :table)
        end
    end

    @testset "dual numbers take the same fold" begin
        for rt in (false, true)
            e = _sxi(jconst([1, 1, 1, 1, 2, 2, 2, 2]), "i")
            rhs = _sx_faq(
                outs = ["j"], osizes = [2], cr = Dict("i" => [1, 8]),
                filt = _sx("==", "j", rt ? _sx_rt(e) : e),
                body = _sx("*", _sxi("u", "i"), _sxi("u", "i"))
            )
            doc = _sx_doc(rhs; outs = ["j"], osizes = [2], ushape = [8])
            ics = _sx_ics([8], i -> (-1.0)^i * 10.0^(i - 4))
            a = _sx_run(doc, ics)
            b = _sx_run(doc, ics; compiler = :interpreter)
            seed = Float64[isodd(k) ? 1.0 : -0.5 for k in 1:length(a.u0)]
            jd(r) = ForwardDiff.derivative(
                s -> (du = zeros(typeof(s), length(r.u0)); r.f!(du, r.u0 .+ s .* seed, r.p, 0.0); du), 0.0
            )
            # The two builds lay the state out identically here (same names).
            @test sort(collect(a.vm)) == sort(collect(b.vm))
            @test _sx_bits(jd(a)) == _sx_bits(jd(b))
        end
    end

    @testset "inside an expression: lifted, then scattered" begin
        # The band-transpose shape: `D(c[j]) = -(Σ_{i+1=j} a[i]u[i] +
        # Σ_{i-1=j} b[i]u[i] + c[j]u[j])`, the two sums nested rank-0
        # reductions over the whole set.
        n = 9
        coef(lbl) = _sx("+", 1.0, _sx("*", lbl, _sx("sin", "i")))
        nest(shift, lbl) = _sx(
            "faq"; output_idx = Any[], expr = _sx("*", coef(lbl), _sxi("u", "i")),
            ranges = Dict{String, Any}("i" => Dict("from" => "U1")),
            filter = _sx("==", _sx("+", "i", shift), "j")
        )
        body = _sx(
            "-", _sx(
                "+", nest(1, 0.3), nest(-1, 0.7),
                _sx("*", _sx("+", 2.0, _sx("cos", "j")), _sxi("u", "j"))
            )
        )
        rhs = _sx("faq"; output_idx = Any["j"], expr = body, ranges = Dict("j" => Dict("from" => "O1")))
        doc = _sx_doc(rhs; outs = ["j"], osizes = [n], ushape = [n])
        doc["index_sets"]["O1"] = doc["index_sets"]["U1"]   # one axis
        rhs["ranges"]["j"] = Dict("from" => "U1")
        doc["models"]["M"]["equations"][2]["lhs"] = _sx_lhs("c", ["j"], ["U1"])
        doc["models"]["M"]["variables"]["c"]["shape"] = ["U1"]
        _sx_check(doc, _sx_ics([n], i -> _SX_CANCEL[mod1(i, 4)] * i); nfired = 2)
        # The same with whole-array arithmetic over two array producers.
        prod(shift, lbl) = _sx(
            "faq"; output_idx = Any["j"], expr = _sx("*", coef(lbl), _sxi("u", "i")),
            ranges = Dict{String, Any}("j" => Dict("from" => "U1"), "i" => Dict("from" => "U1")),
            filter = _sx("==", _sx("+", "i", shift), "j")
        )
        whole = _sx("-", _sx("+", prod(1, 0.3), prod(-1, 0.7)))
        doc2 = deepcopy(doc)
        doc2["models"]["M"]["equations"][2] = Dict("lhs" => _sx("D", "c"; wrt = "t"), "rhs" => whole)
        _sx_check(doc2, _sx_ics([n], i -> _SX_CANCEL[mod1(i, 4)] * i); nfired = 2)
    end

    @testset "a makearray region value" begin
        n = 8
        scat = _sx(
            "faq"; output_idx = Any["j"], expr = _sxi("u", "i"),
            ranges = Dict{String, Any}("j" => Any[1, n - 1], "i" => Any[1, n]),
            filter = _sx("==", "j", _sx("-", "i", 1))
        )
        tail = _sx("faq"; output_idx = Any["j"], expr = 7.0, ranges = Dict{String, Any}("j" => Any[n, n]))
        # `D(c) = makearray(…)`: the region holding the scatter becomes its own
        # equation (`_makearray_region_equations`), which the scatter takes.
        ma = _sx("makearray"; regions = Any[Any[Any[1, n - 1]], Any[Any[n, n]]], values = Any[scat, tail])
        doc = _sx_doc(ma; outs = ["j"], osizes = [n], ushape = [n], rhs_is_whole = true)
        _sx_check(doc, _sx_ics([n], i -> _SX_CANCEL[mod1(i, 4)] * i); form = :shift)
    end

    @testset "a ragged range whose parent is contracted" begin
        # `pm[j] = Σ_{r, k ∈ row r : j == block(rowMem[r,k])}`: `k`'s range reads
        # the contracted `r`, so the box is a nest (parent outer), not a
        # product. The scatter walks that nest in its own order.
        path = joinpath(
            @__DIR__, "..", "..", "..", "tests", "conformance", "faq_equality_scatter",
            "fixtures", "ragged_contracted_parent.esm"
        )
        doc = JSON3.read(read(path, String), Dict{String, Any})
        dus = map((:native, :interpreter)) do c
            f!, u0, p, _t, vm, rep = ESX.Internal.build(doc; compiler = c)
            tally = rep.counts
            du = fill(NaN, length(u0))
            f!(du, u0, p, 0.0)
            names = sort!(collect(keys(vm)))
            (Float64[du[vm[nm]] for nm in names], tally)
        end
        @test _sx_bits(dus[1][1]) == _sx_bits(dus[2][1])
        @test get(dus[1][2], :equality_scatter_table, 0) == 1
        @test _sx_fired(dus[2][2]) == 0

        # Two cancelling pairs into cell 1 from two different parents (rows 1
        # and 2): `((1e16 + 1) - 1e16) + 1` is 1.0 only in the nest's order.
        # Members 5, 6 of row 3 go to cells 2 and 3; row 4 is empty.
        rows = [[1, 2], [3, 4], [5, 6], Int[]]
        cmap = [1, 1, 1, 1, 2, 3]
        uval = [1.0e16, 1.0, -1.0e16, 1.0, 2.5, -0.0]
        key(m) = _sxi(jconst(cmap), m)
        for rt in (false, true), pname in ("r", "a"), child_first in (true, false)
            # `r` sorts after the child `k`, `a` before it; the child range is
            # declared first or last.
            d = _sx_ragged_doc(3, rows; keyf = key, rt = rt, pname = pname, child_first = child_first)
            a, _ = _sx_check(d, _sx_ragged_ics(uval); form = rt ? :pass : :table)
            @test a.du == [1.0, 2.5, 0.0]
        end
        # max and min with a NaN in a cell's window; and *.
        uvn = [1.0, NaN, 3.0, -2.0, 5.0, 0.5]
        for red in ("+", "*", "max", "min"), rt in (false, true)
            d = _sx_ragged_doc(3, rows; keyf = key, rt = rt, reduce = red)
            _sx_check(d, _sx_ragged_ics(uvn); form = rt ? :pass : :table)
        end
        # A free output index stays an outer loop.
        for rt in (false, true)
            d = _sx_ragged_doc(3, rows; keyf = key, rt = rt, nfree = 3)
            _sx_check(d, _sx_ragged_ics(uval); form = rt ? :pass : :table)
        end
        # Keys outside the axis or not an integer are skipped.
        bad = [1, 0, 7, 2, -1, 3]
        for rt in (false, true), kf in (m -> _sxi(jconst(bad), m), m -> _sx("/", _sxi(jconst(cmap), m), 2))
            d = _sx_ragged_doc(3, rows; keyf = kf, rt = rt)
            _sx_check(d, _sx_ragged_ics(uval); form = rt ? :pass : :table)
        end
        # A remaining conjunct that reads the parent.
        for rt in (false, true)
            d = _sx_ragged_doc(3, rows; keyf = key, rt = rt, extra = _sx("<=", "r", 2))
            _sx_check(d, _sx_ragged_ics(uval); form = rt ? :pass : :table)
        end
    end

    @testset "integer-bound operands lift with the left-hand side's shape" begin
        # `D(v) = faq(_j1; _j1 ∈ [1, 8], i ∈ [2, 7]; i - 1 == _j1) … + faq(…)`
        # over an `[n8]` unknown: each operand's output bounds are integers, not
        # index sets, and they match `v`'s declared extents, so the hoisting
        # pass lifts each to an observed shaped like `v` and the scatter fills
        # it. Both forms must build and lift (a "(hoisted aggregate)" rule per
        # summed variable), and native must agree with the interpreter bit for
        # bit.
        path = joinpath(
            @__DIR__, "..", "..", "..", "tests", "conformance", "faq_equality_scatter",
            "fixtures", "derived_sum.esm"
        )
        dus = map((:native, :interpreter)) do c
            f!, u0, p, _t, vm, rep = ESX.Internal.build(path; compiler = c)
            du = fill(NaN, length(u0))
            f!(du, u0, p, 0.0)
            names = sort!(collect(keys(vm)))
            (Float64[du[vm[nm]] for nm in names], rep)
        end
        @test _sx_bits(dus[1][1]) == _sx_bits(dus[2][1])
        oop = ESX.Internal.build(path; compiler = :native, form = :oop)
        for rep in (dus[1][2], oop.report), v in ("v", "g", "q")
            @test any(
                r -> occursin("D(Scatter.$v) (hoisted aggregate)", r.rule),
                rep.compiler_report.rules
            )
        end
    end

    @testset "a ragged nest scatter: one scatter pass, and the call allocates nothing" begin
        for rt in (false, true)
            builds = Float64[]
            for n in (10_000, 100_000)
                # About five members per row, one row per cell, each cell
                # reached from several rows. The members stay near their row,
                # so the timing measures the pass and not cache misses.
                rows = [Int[mod1(r + 7 * q, n) for q in 1:(3 + r % 5)] for r in 1:n]
                d = _sx_ragged_doc(n, rows; rt = rt)
                bt = @elapsed (f!, u0, p, _t, vm, rep) = ESX.Internal.build(d; compiler = :native)
                t = rep.counts
                @test _sx_fired(t) == 1
                u = Float64[sin(1.3 * i) for i in eachindex(u0)]
                du = similar(u)
                f!(du, u, p, 0.0)
                f!(du, u, p, 0.0)
                @test (@allocated f!(du, u, p, 0.0)) == 0
                push!(builds, bt)
            end
            # The linear cost is the scatter pass firing (`_sx_fired`) with no
            # per-call allocation; the build bound is a hang guard.
            @test builds[2] < 120.0
        end
    end

    @testset "a free output index over a TABLE: one list per pinned cell" begin
        # A static key that is no shift (a `const` gather), with a free output
        # index: the table stores each pinned cell's list once and every free
        # coordinate folds it.
        map8 = [2, 2, 1, 1, 3, 3, 1, 4]
        for rt in (false, true), red in ("+", "max")
            e = _sxi(jconst(map8), "i")
            rhs = _sx_faq(
                outs = ["j", "m"], osizes = [4, 3], cr = Dict("i" => [1, 8]), reduce = red,
                filt = _sx("==", "j", rt ? _sx_rt(e) : e),
                body = _sx("*", _sxi("u", "i", "m"), _sx("+", "m", 0.5))
            )
            doc = _sx_doc(rhs; outs = ["j", "m"], osizes = [4, 3], ushape = [8, 3])
            _sx_check(doc, _sx_ics([8, 3], (i, m) -> _SX_CANCEL[mod1(i, 4)] * m); form = rt ? :pass : :table)
        end
        # The free index read by a remaining conjunct and by the term's
        # gather, so neither is fixed per shared entry; free index first.
        rhs = _sx_faq(
            outs = ["m", "j"], osizes = [3, 4], cr = Dict("i" => [1, 8]),
            filt = _sx("and", _sx("==", "j", _sxi(jconst(map8), "i")), _sx("<=", "m", _sx("+", "i", -3))),
            body = _sx("*", _sxi("u", "i", "m"), _sxi(jconst([0.5, -1.0, 2.0]), "m"))
        )
        doc = _sx_doc(rhs; outs = ["m", "j"], osizes = [3, 4], ushape = [8, 3])
        ics = _sx_ics([8, 3], (i, m) -> _SX_CANCEL[mod1(i + m, 4)])
        a, b = _sx_check(doc, ics; form = :table)
        seed = Float64[isodd(k) ? 1.0 : -0.5 for k in 1:length(a.u0)]
        jd(r) = ForwardDiff.derivative(
            s -> (du = zeros(typeof(s), length(r.u0)); r.f!(du, r.u0 .+ s .* seed, r.p, 0.0); du), 0.0
        )
        @test sort(collect(a.vm)) == sort(collect(b.vm))
        @test _sx_bits(jd(a)) == _sx_bits(jd(b))
    end

    @testset "a run-time pass called concurrently" begin
        # Overlapping calls of one build (an ensemble's threads, a threaded
        # Jacobian) each fold their own cells: Float64 and dual alike.
        e = _sx_rt(_sxi(jconst([1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3]), "i"))
        rhs = _sx_faq(
            outs = ["j"], osizes = [3], cr = Dict("i" => [1, 12]),
            filt = _sx("==", "j", e), body = _sx("*", _sxi("u", "i"), _sxi("u", "i"))
        )
        doc = _sx_doc(rhs; outs = ["j"], osizes = [3], ushape = [12])
        ics = _sx_ics([12], i -> (-1.0)^i * 10.0^(i - 6))
        a = _sx_run(doc, ics)
        @test get(a.tally, :equality_scatter_pass, 0) == 1
        seed = Float64[isodd(k) ? 1.0 : -0.5 for k in 1:length(a.u0)]
        jd() = ForwardDiff.derivative(
            s -> (du = zeros(typeof(s), length(a.u0)); a.f!(du, a.u0 .+ s .* seed, a.p, 0.0); du), 0.0
        )
        fd() = (du = fill(NaN, length(a.u0)); a.f!(du, a.u0, a.p, 0.0); du)
        ref_d = _sx_bits(jd())
        ref_f = _sx_bits(fd())
        n = 256
        ok = fill(false, n)
        Threads.@threads for k in 1:n
            ok[k] = isodd(k) ? _sx_bits(jd()) == ref_d : _sx_bits(fd()) == ref_f
        end
        @test all(ok)
        # A dual call allocates nothing once the pool holds a buffer.
        ud = ForwardDiff.Dual{Nothing}.(a.u0, seed)
        dud = similar(ud)
        a.f!(dud, ud, a.p, 0.0)
        a.f!(dud, ud, a.p, 0.0)
        if VERSION >= v"1.12"
            @test (@allocated a.f!(dud, ud, a.p, 0.0)) == 0
        end
    end

    @testset "an observed a scatter fills takes its state consumer" begin
        # `g[j]` filled by a scatter, read one to one by `D(w[j]) = g[j] - w[j]`:
        # the scatter computes w's cell from the value it stores, as the dense
        # nest does (`_ac_take_consumers`).
        map8 = [2, 2, 1, 1, 3, 3, 4, 4]
        for rt in (false, true)
            e = _sxi(jconst(map8), "i")
            g = _sx_faq(
                outs = ["j"], osizes = [4], cr = Dict("i" => [1, 8]),
                filt = _sx("==", "j", rt ? _sx_rt(e) : e), body = _sxi("u", "i")
            )
            zero_c = _sx("faq"; output_idx = Any["j"], expr = 0.0, ranges = Dict("j" => Dict("from" => "O1")))
            doc = _sx_doc(zero_c; outs = ["j"], osizes = [4], ushape = [8])
            m = doc["models"]["M"]
            m["variables"]["g"] = Dict("type" => "unknown", "shape" => ["O1"])
            m["variables"]["w"] = Dict("type" => "unknown", "shape" => ["O1"], "default" => 0.5)
            push!(m["equations"], Dict("lhs" => "g", "rhs" => g))
            push!(
                m["equations"], Dict(
                    "lhs" => _sx_lhs("w", ["j"], ["O1"]),
                    "rhs" => _sx(
                        "faq"; output_idx = Any["j"], ranges = Dict("j" => Dict("from" => "O1")),
                        expr = _sx("-", _sxi("g", "j"), _sxi("w", "j"))
                    )
                )
            )
            ics = _sx_ics([8], i -> _SX_CANCEL[mod1(i, 4)] * i)
            f!, u0, p, _t, vm, rep = ESX.Internal.build(doc; initial_conditions = ics, compiler = :native)
            tally = rep.counts
            fi, u0i, pi_, _ti, vmi = ESX.Internal.build(doc; initial_conditions = ics, compiler = :interpreter)
            @test get(tally, rt ? :equality_scatter_pass : :equality_scatter_table, 0) == 1
            @test get(tally, :array_contraction_consumer, 0) == 1
            du = fill(NaN, length(u0))
            f!(du, u0, p, 0.0)
            dui = fill(NaN, length(u0i))
            fi(dui, u0i, pi_, 0.0)
            @test all(_sx_bits(du[vm[k]]) == _sx_bits(dui[j]) for (k, j) in vmi)
            seed = Float64[0.2 + 0.01 * cos(k) for k in eachindex(u0)]
            seedi = similar(seed)
            for (k, j) in vmi
                seedi[j] = seed[vm[k]]
            end
            dd(f, u, pp, sd) = ForwardDiff.derivative(
                s -> (d = zeros(typeof(s), length(u)); f(d, u .+ s .* sd, pp, 0.0); d), 0.0
            )
            gn = dd(f!, u0, p, seed)
            gi = dd(fi, u0i, pi_, seedi)
            @test all(_sx_bits(gn[vm[k]]) == _sx_bits(gi[j]) for (k, j) in vmi)
            f!(du, u0, p, 0.0)
            if VERSION >= v"1.12"
                @test (@allocated f!(du, u0, p, 0.0)) == 0
            end
        end
    end

    @testset "EarthSciASTDiff product documents" begin
        # Copied from EarthSciASTDiff's tests/goldens (68fe059): Jᵀλ and hvp
        # products spelled as whole-array sums of equality-filtered faqs over
        # integer output bounds. Native refused every one of these before the
        # scatter; now it builds them and agrees with the interpreter at a
        # state of mixed 1e8 magnitudes.
        dir = joinpath(@__DIR__, "fixtures", "equality_scatter")
        for f in sort(readdir(dir))
            doc = JSON3.read(read(joinpath(dir, f), String), Dict{String, Any})
            model = String(first(keys(doc["models"])))
            file = ESX.load_document(doc; base_path = dir)
            dus = map((:native, :interpreter)) do c
                f!, u0, p, _t, vm, rep = ESX.Internal.build(file; compiler = c)
                tally = rep.counts
                names = sort!(collect(keys(vm)))
                u = copy(u0)
                for (r, nm) in enumerate(names)
                    u[vm[nm]] = (isodd(r) ? 1.0e8 : -0.5) * (0.5 + 0.3 * sin(1.7 * r))
                end
                du = fill(NaN, length(u0))
                f!(du, u, p, 0.0)
                (Float64[du[vm[nm]] for nm in names], tally)
            end
            @test _sx_bits(dus[1][1]) == _sx_bits(dus[2][1])
            @test _sx_fired(dus[1][2]) >= 1
            @test _sx_fired(dus[2][2]) == 0
        end
    end

    @testset "two scatter passes, and the call allocates nothing" begin
        band(n; rt = false) = begin
            sh(s) = rt ? _sx_rt(_sx("+", "i", s)) : _sx("+", "i", s)
            prod(shift, lbl) = _sx(
                "faq"; output_idx = Any["j"],
                expr = _sx("*", _sx("+", 1.0, _sx("*", lbl, _sx("sin", "i"))), _sxi("u", "i")),
                ranges = Dict{String, Any}("j" => Dict("from" => "U1"), "i" => Dict("from" => "U1")),
                filter = _sx("==", sh(shift), "j")
            )
            d = _sx_doc(_sx("-", _sx("+", prod(1, 0.3), prod(-1, 0.7))); outs = ["j"], osizes = [n], ushape = [n], rhs_is_whole = true)
            d["models"]["M"]["variables"]["c"]["shape"] = ["U1"]
            d
        end
        for rt in (false, true)
            # At this extent a dense fold would still visit 10^10 pairs per
            # term. One size suffices for the pass count and allocation check.
            bt = @elapsed (f!, u0, p, _t, vm, rep) = ESX.Internal.build(band(100_000; rt = rt); compiler = :native)
            @test _sx_fired(rep.counts) == 2
            du = similar(u0)
            f!(du, u0, p, 0.0)
            f!(du, u0, p, 0.0)
            @test (@allocated f!(du, u0, p, 0.0)) == 0
            @test bt < 120.0
        end
    end

    # The transposed product of an overlap-joined regrid, as EarthSciASTDiff
    # writes a regrid's vector-Jacobian product (the Rust twin is
    # scatter_tests.rs `a_gated_scatter_walks_the_gates_candidates_once`):
    # `D(c) = faq_j Σ_{q, r : r == j} inside(q, r)·λ[q]·X[r]`, the join over
    # `(r, q)`. Folded per output cell, every cell walks every candidate pair
    # (n·(n + 1) visits); the scatter walks the candidates once (n + 1: one
    # per record, two for the record on the edge of cells 1 and 2).
    @testset "an overlap-joined transpose walks the join's candidates once" begin
        gix(a, i) = _sxi(a, i)
        function gated(n)
            xs = [Float64((r * 7) % n) + 0.5 for r in 0:(n - 1)]
            xs[n] = 1.0
            inside = _sx(
                "ifelse", _sx(
                    "and", _sx("<=", gix("W", "q"), gix("X", "r")), _sx("<", gix("X", "r"), gix("E", "q")),
                    _sx("<=", gix("S", "q"), gix("Y", "r")), _sx("<", gix("Y", "r"), gix("N", "q"))
                ), 1.0, 0.0
            )
            par(v, set) = Dict("type" => "parameter", "units" => "1", "shape" => [set], "default" => v)
            return Dict{String, Any}(
                "esm" => "2.0.0", "metadata" => Dict("name" => "gated_scatter"),
                "index_sets" => Dict(
                    "cells" => Dict("kind" => "interval", "size" => n),
                    "recs" => Dict("kind" => "interval", "size" => n)
                ),
                "models" => Dict(
                    "M" => Dict{String, Any}(
                        "variables" => Dict(
                            "W" => par(Float64.(0:(n - 1)), "cells"), "E" => par(Float64.(1:n), "cells"),
                            "S" => par(zeros(n), "cells"), "N" => par(ones(n), "cells"),
                            "X" => par(xs, "recs"), "Y" => par(fill(0.5, n), "recs"),
                            "lam" => Dict("type" => "unknown", "units" => "1", "shape" => ["cells"], "default" => 1.0),
                            "c" => Dict("type" => "unknown", "units" => "1", "shape" => ["recs"], "default" => 0.0),
                        ),
                        "equations" => Any[
                            Dict("lhs" => _sx_lhs("lam", ["k"], ["cells"]), "rhs" => _sx("faq"; output_idx = Any["k"], expr = 0.0, ranges = Dict("k" => Dict("from" => "cells")))),
                            Dict(
                                "lhs" => _sx("D", "c"; wrt = "t"),
                                "rhs" => _sx(
                                    "faq"; output_idx = Any["j"], reduce = "+",
                                    ranges = Dict{String, Any}("j" => Any[1, n], "q" => Dict("from" => "cells"), "r" => Dict("from" => "recs")),
                                    filter = _sx("==", "r", "j"),
                                    join = Any[Dict("overlap" => Dict("src_env" => ["X", "Y"], "tgt_env" => ["W", "S", "E", "N"], "eps" => 0.0))],
                                    expr = _sx("*", _sx("*", inside, gix("lam", "q")), gix("X", "r"))
                                )
                            ),
                        ]
                    )
                )
            )
        end
        for n in (40, 80)
            # λ on cancelling magnitudes, so the record on the edge of cells
            # 1 and 2 folds its two terms in one order only.
            ics = Dict{String, Any}("M.lam[$k]" => (isodd(k) ? 1.0e16 : 1.0) * k for k in 1:n)
            a, b = _sx_check(gated(n), ics; form = :table)
            # The candidates once, not once per output cell.
            @test get(a.tally, :vi_enum_visits, 0) == n + 1

            # The level loop falls between q and r in the product.
            doc = gated(n)
            rhs = doc["models"]["M"]["equations"][2]["rhs"]
            rhs["ranges"]["qlevel"] = Any[1, 2]
            rhs["expr"] = _sx("*", rhs["expr"], "qlevel")
            layered, _ = _sx_check(doc, ics; form = :table)
            @test get(layered.tally, :vi_enum_visits, 0) == 2 * (n + 1)
        end
    end

end
