# A gather of a computed array outside its extent is 0 (esm-spec §4.3.3),
# whatever the arrays the expression is made of would do there: a constant
# array read by its own name raises, wraps or clamps, and a state is 0 for its
# own term only. src/tree_walk/computed_reads.jl decides it before any route of
# the build pushes the read onto the operands.

using Test
using EarthSciAST

const _CG_N = 8
const _CG_X = [0.5k for k in 1:_CG_N]
const _CG_U = [k^2 + 3.0 for k in 1:_CG_N]
const _CG_NB = [mod1(3k, _CG_N) for k in 1:_CG_N]
const _CG_M = [k + 0.25j for k in 1:_CG_N, j in 1:2]
const _CG_TERMS = [sum(_CG_M[k, :]) for k in 1:_CG_N]

_cg(op, args...; kw...) = Dict{String, Any}("op" => op, "args" => Any[args...], (string(k) => v for (k, v) in kw)...)
_cg_ix(args...) = _cg("index", args...)
_cg_faq(out, ranges, expr; kw...) = _cg(
    "faq"; output_idx = Any[out...],
    ranges = Dict(k => (v isa String ? Dict("from" => v) : v) for (k, v) in ranges), expr = expr, kw...
)
_cg_over(k, expr) = _cg_faq([k], [k => "lev"], expr)

# D(y[i]) = rhs, u held at `_CG_U`; `extra` equations and operators as given.
function _cg_file(rhs; operators = Dict{String, Any}())
    var(; kw...) = Dict{String, Any}("units" => "1", (string(k) => v for (k, v) in kw)...)
    d(y, r) = Dict("lhs" => _cg("D", y; wrt = "t"), "rhs" => r)
    return Dict{String, Any}(
        "esm" => "2.4.0", "metadata" => Dict("name" => "computed_gather", "authors" => ["test"]),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => _CG_N), "col" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict(
            "M" => Dict(
                "operators" => operators,
                "variables" => Dict(
                    "x" => var(type = "parameter", shape = ["lev"], default = _CG_X),
                    "nb" => var(type = "parameter", shape = ["lev"], default = _CG_NB),
                    "m" => var(type = "parameter", shape = ["lev", "col"], default = [_CG_M[k, :] for k in 1:_CG_N]),
                    "s" => var(type = "unknown", default = 1.0),
                    "u" => var(type = "unknown", shape = ["lev"]),
                    "y" => var(type = "unknown", shape = ["lev"], default = 0.0)
                ),
                "equations" => Any[
                    d("s", 0.0), d("u", 0.0), d("y", rhs),
                    Dict(
                        "lhs" => _cg("ic", "u"),
                        "rhs" => _cg_over("k", _cg("+", _cg("*", "k", "k"), 3.0))
                    ),
                ]
            )
        )
    )
end

function _cg_rhs(file, compiler; kw...)
    (f!, u0, p, _, vm), counts = EarthSciAST._with_counts() do
        EarthSciAST.Internal.build(file; compiler = compiler, kw...)
    end
    du = zero(u0)
    f!(du, u0, p, 0.0)
    return [du[vm["M.y[$k]"]] for k in 1:_CG_N], get(counts, :computed_reads_guarded, 0)
end

# (name, the array over k, its element at a cell read from cell `i`)
const _CG_ARRAYS = [
    ("elementwise", _cg("*", 2, "x"), (k, i) -> 2 * _CG_X[k]),
    ("elementwise with a state", _cg("+", "u", "x"), (k, i) -> _CG_U[k] + _CG_X[k]),
    ("faq of a constant", _cg_over("k", _cg("*", 2, _cg_ix("x", "k"))), (k, i) -> 2 * _CG_X[k]),
    ("faq of its symbol", _cg_over("k", _cg("*", 3, "k")), (k, i) -> 3.0 * k),
    ("faq with the cell's own value", _cg("+", _cg_over("k", _cg_ix("u", "k")), _cg_ix("u", "i")), (k, i) -> _CG_U[k] + _CG_U[i]),
    ("reduction", _cg_faq(["k"], ["k" => "lev", "j" => "col"], _cg_ix("m", "k", "j")), (k, i) -> _CG_TERMS[k]),
    ("branch", _cg("ifelse", _cg(">", "i", 2), "x", "u"), (k, i) -> i > 2 ? _CG_X[k] : _CG_U[k]),
    ("broadcast", _cg("broadcast", "x", 1; fn = "+"), (k, i) -> _CG_X[k] + 1),
    ("reshape", _cg("reshape", "x"; shape = [_CG_N]), (k, i) -> _CG_X[k]),
]
# (name, the subscript, the position it names at cell `i`)
const _CG_SUBS = [
    ("above", _cg("+", "i", 1), i -> i + 1),
    ("below", _cg("-", "i", 2), i -> i - 2),
    ("beyond", 2 * _CG_N, i -> 2 * _CG_N),
    ("table", _cg("+", _cg_ix("nb", "i"), 1), i -> _CG_NB[i] + 1),
    ("state", _cg("+", "i", "s"), i -> i + 1),
]

@testset "a computed array is 0 outside its extent" begin
    @testset "$an, $sn, $c" for (an, arr, at) in _CG_ARRAYS, (sn, sub, pos) in _CG_SUBS, c in (:interpreter, :native)
        want = [pos(i) in 1:_CG_N ? at(pos(i), i) : 0.0 for i in 1:_CG_N]
        got, _ = _cg_rhs(_cg_file(_cg_over("i", _cg_ix(arr, sub))), c)
        @test got == want
    end

    @testset "the operand's own boundary rule does not decide ($b, $c)" for b in (:error, :clamp, :periodic),
            c in (:interpreter, :native)

        file = _cg_file(_cg_over("i", _cg_ix(_cg("*", 2, "x"), _cg("+", "i", 1))))
        got, _ = _cg_rhs(file, c; const_array_boundaries = Dict("x" => [b]))
        @test got == [i < _CG_N ? 2 * _CG_X[i + 1] : 0.0 for i in 1:_CG_N]
    end

    @testset "a constant array read by its name keeps its rule ($c)" for c in (:interpreter, :native)
        file = _cg_file(_cg_over("i", _cg_ix("x", _cg("+", "i", 1))))
        @test_throws EarthSciAST.TreeWalkError _cg_rhs(file, c)
        got, _ = _cg_rhs(file, c; const_array_boundaries = Dict("x" => [:periodic]))
        @test got == circshift(_CG_X, -1)
    end

    @testset "nested, several axes, in a sum, in a template ($c)" for c in (:interpreter, :native)
        inner = _cg_over("k", _cg_ix(_cg("*", 2, "x"), _cg("+", "k", 1)))
        got, _ = _cg_rhs(_cg_file(_cg_over("i", _cg_ix(_cg("+", inner, "x"), _cg("-", "i", 1)))), c)
        @test got == [i == 1 ? 0.0 : 2 * _CG_X[i] + _CG_X[i - 1] for i in 1:_CG_N]

        two = _cg_faq([], ["j" => "col"], _cg_ix(_cg("*", 2, "m"), _cg("+", "i", 1), _cg("+", "j", 1)))
        got, _ = _cg_rhs(_cg_file(_cg_over("i", two)), c)
        @test got == [i < _CG_N ? 2 * _CG_M[i + 1, 2] : 0.0 for i in 1:_CG_N]

        total = _cg_faq([], ["j" => "lev"], _cg_ix(_cg("*", 2, "x"), _cg("+", "j", "i")))
        got, _ = _cg_rhs(_cg_file(_cg_over("i", total)), c)
        @test got == [sum((2 * _CG_X[k] for k in (i + 1):_CG_N); init = 0.0) for i in 1:_CG_N]

        body = _cg_ix(_cg_over("k", _cg("+", _cg_ix("a", "k"), 1)), _cg("+", "at", 1))
        ops = Dict{String, Any}("next" => Dict("params" => ["a", "at"], "body" => body))
        call = _cg("apply_operator"; name = "next", bindings = Dict("a" => "x", "at" => "i"))
        got, _ = _cg_rhs(_cg_file(_cg_over("i", call); operators = ops), c)
        @test got == [i < _CG_N ? _CG_X[i + 1] + 1 : 0.0 for i in 1:_CG_N]
    end
end

@testset "a position proved inside gets no test" begin
    arr = _cg("*", 2, "x")
    guards(rhs) = _cg_rhs(_cg_file(rhs), :native)[2]
    @test guards(_cg_over("i", _cg_ix(arr, "i"))) == 0
    @test guards(_cg_over("i", _cg_ix(arr, _cg("-", _CG_N + 1, "i")))) == 0
    @test guards(_cg_over("i", _cg_ix(arr, _cg_ix("nb", "i")))) == 0
    @test guards(_cg_over("i", _cg_ix(arr, _cg("min", _cg("+", "i", 1), _CG_N)))) == 0
    @test guards(
        _cg_over("i", _cg("ifelse", _cg("<", "i", _CG_N), _cg_ix(arr, _cg("+", "i", 1)), 0.0))
    ) == 0
    # A loop with a step numbers its elements by a quotient.
    half(k) = _cg("+", _cg("/", _cg("-", k, 1), 2), 1)
    @test guards(_cg_over("i", _cg_ix(arr, half(_cg("-", _cg("*", 2, "i"), 1))))) == 0
    @test guards(_cg_over("i", _cg_ix(arr, _cg("+", "i", 1)))) == 1
end

@testset "tiles and cell programs" begin
    # `x` is a constant array, so no halo of a state is involved.
    rhs = _cg_over("i", _cg("+", _cg_ix(_cg("*", 2, "x"), _cg("+", "i", 1)), _cg_ix("u", "i")))
    want = [(i < _CG_N ? 2 * _CG_X[i + 1] : 0.0) + _CG_U[i] for i in 1:_CG_N]
    # No tile owns a state without a level.
    file = _cg_file(rhs)
    delete!(file["models"]["M"]["variables"], "s")
    popfirst!(file["models"]["M"]["equations"])
    prob = esm_problem(file, (0.0, 1.0); compiler = :native, program_build = true)
    prog = rhs_program(prob)
    at(L, n, k) = (b = only(b for b in L.u if b.name == n); b.base + (k - first(b.storage[1])) * b.strides[1])

    dec = Decomposition(axes = ["lev" => (period = nothing,)], faces = Pair{String, String}[])
    for own in (1:3, 4:_CG_N)
        t = restrict(prog, dec; owned = ["lev" => own], storage = ["lev" => own])
        L = tile_layout(t)
        u = ones(L.n_u)
        foreach(k -> (u[at(L, "M.u", k)] = _CG_U[k]), own)
        du = fill(NaN, L.n_u)
        rhs!(du, t, rhs_workspace(t), u, zeros(L.n_aux), prob.p, 0.0, default_forcing_set(t))
        @test [du[at(L, "M.y", k)] for k in own] == want[own]
    end

    cp = cell_program(prog, ["lev"]; chunk = 3)
    L = tile_layout(prog)
    u = ones(L.n_u)
    foreach(k -> (u[at(L, "M.u", k)] = _CG_U[k]), 1:_CG_N)
    du = fill(NaN, L.n_u)
    C = Int32[k for _ in 1:1, k in _CG_N:-1:1]
    rhs!(du, cp, rhs_workspace(cp), u, zeros(L.n_aux), prob.p, 0.0, default_forcing_set(prog), C)
    @test [du[at(L, "M.y", k)] for k in 1:_CG_N] == want
end

@testset "initial conditions, observeds and event kernels" begin
    next = _cg("+", "i", 1)
    want = [k < _CG_N ? 2 * _CG_X[k + 1] : 0.0 for k in 1:_CG_N]
    read = _cg_over("i", _cg_ix(_cg("*", 2, "x"), next))
    @testset "$c" for c in (:interpreter, :native)
        d = _cg_file(0.0)
        m = d["models"]["M"]
        delete!(m["variables"]["y"], "default")
        push!(m["equations"], Dict("lhs" => _cg("ic", "y"), "rhs" => read))
        prob = esm_problem(d, (0.0, 1.0); compiler = c)
        @test [prob.u0[prob.var_map["M.y[$k]"]] for k in 1:_CG_N] == want

        d = _cg_file(_cg_over("i", _cg_ix("o", "i")))
        d["models"]["M"]["variables"]["o"] = Dict("type" => "unknown", "units" => "1", "shape" => ["lev"])
        push!(d["models"]["M"]["equations"], Dict("lhs" => "o", "rhs" => read))
        @test _cg_rhs(d, c)[1] == want

        d = _cg_file(0.0)
        d["models"]["M"]["discrete_events"] = Any[
            Dict(
                "name" => "set", "trigger" => Dict("type" => "periodic", "interval" => 0.5),
                "affects" => Any[Dict("lhs" => "y", "rhs" => read)]
            ),
        ]
        prob = esm_problem(d, (0.0, 1.0); compiler = c, strip = ["discrete_events"])
        ks = compile_kernels(prob, [Dict("name" => "set", "outputs" => Any[Dict("affect" => "M.set")])])
        k = ks["set"]
        out = zeros(length(k))
        kernel!(
            out, k, kernel_workspace(k), copy(prob.u0), Float64[], parameter_vector(ks), 0.0, 0.0,
            default_forcing_set(ks)
        )
        y = only(b for b in kernel_layout(k) if b.label == "M.y")
        @test out[y.offset .+ (0:(_CG_N - 1))] == want
    end
end
