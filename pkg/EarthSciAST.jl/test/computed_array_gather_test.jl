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

@testset "what a template's body reads is proved from its calls ($c)" for c in (:interpreter, :native)
    arr = _cg_over("k", _cg("*", 2, _cg_ix("x", "k")))
    next = Dict("params" => ["at"], "body" => _cg("+", _cg_ix(arr, "at"), _cg_ix("u", "at")))
    outer = Dict(
        "params" => ["at"],
        "body" => _cg("apply_operator"; name = "next", bindings = Dict("at" => _cg("+", "at", 1)))
    )
    ops = Dict{String, Any}("next" => next, "outer" => outer)
    call(name, at) = _cg("apply_operator"; name = name, bindings = Dict("at" => at))
    run(rhs; ops = ops) = _cg_rhs(_cg_file(rhs; operators = ops), c)
    at(k) = 1 <= k <= _CG_N ? 2 * _CG_X[k] + _CG_U[k] : 0.0

    got, n = run(_cg_over("i", call("next", "i")))
    @test (got, n) == (at.(1:_CG_N), 0)
    got, n = run(_cg_over("i", call("outer", _cg("max", _cg("-", "i", 1), 0))))
    @test (got, n) == ([at(max(i, 1)) for i in 1:_CG_N], 0)
    # One call outside is enough, also through another body.
    got, n = run(_cg_over("i", _cg("+", call("next", "i"), call("next", _cg("+", "i", 1)))))
    @test got == [at(i) + at(i + 1) for i in 1:_CG_N]
    @test n > 0
    got, n = run(_cg_over("i", call("outer", "i")))
    @test got == [at(i + 1) for i in 1:_CG_N]
    @test n > 0
    # An argument's name that the body binds is the body's: `j` is 1 or 2 at the
    # call and runs past the array inside.
    past = Dict(
        "params" => ["at"],
        "body" => _cg_faq([], ["j" => [1, _CG_N + 1]], _cg_ix(_cg_over("k", _cg("*", 3, "k")), "at"))
    )
    both = _cg_over("i", _cg_faq([], ["j" => "col"], call("past", "j")))
    got, n = run(both; ops = Dict{String, Any}("past" => past))
    @test got == fill(2 * 3.0 * sum(1:_CG_N), _CG_N)
    @test n > 0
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

# A field refreshed during the run takes the ordinary gather rule (esm-spec
# §4.3.3, CONFORMANCE_SPEC §5.5.5), and so does an observed the run keeps in a
# buffer because only refreshed fields decide it. A parameter fixed for the run
# is a const array wherever its values are kept.
@testset "a field refreshed during the run is 0 outside its extent" begin
    F = [10.0k for k in 1:_CG_N]
    ahead(v, s = 1) = [k < _CG_N ? s * v[k + 1] : 0.0 for k in 1:_CG_N]
    function doc(rhs; g = nothing, ic = nothing)
        d = _cg_file(
            rhs; operators = Dict{String, Any}(
                "ahead" => Dict("params" => ["a", "at"], "body" => _cg_ix("a", _cg("+", "at", 1)))
            )
        )
        d["data_sources"] = Dict(
            "met" => Dict("kind" => "grid", "source" => Dict("url_template" => "file:///met.nc"))
        )
        m = d["models"]["M"]
        var = Dict{String, Any}("units" => "1", "shape" => ["lev"])
        m["variables"]["F"] = merge(
            var, Dict(
                "type" => "parameter", "default" => 0.5,
                "update" => Dict("kind" => "data", "source" => "met", "from" => Dict("file_variable" => "F"))
            )
        )
        if g !== nothing
            m["variables"]["g"] = merge(var, Dict("type" => "unknown"))
            push!(m["equations"], Dict("lhs" => "g", "rhs" => g))
        end
        if ic !== nothing
            delete!(m["variables"]["y"], "default")
            push!(m["equations"], Dict("lhs" => _cg("ic", "y"), "rhs" => ic))
        end
        return d
    end
    problem(d, c, buf; kw...) = esm_problem(
        d, (0.0, 1.0); compiler = c, param_arrays = Dict{String, Any}("M.F" => buf), kw...
    )
    function rate(prob)
        du = zero(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        return [du[prob.var_map["M.y[$k]"]] for k in 1:_CG_N]
    end
    next = _cg("+", "i", 1)
    double = _cg_over("k", _cg("*", 2, _cg_ix("F", "k")))
    call(a) = _cg("apply_operator"; name = "ahead", bindings = Dict("a" => a, "at" => "i"))

    @testset "$c, program_build = $pb" for c in (:interpreter, :native), pb in (false, true)
        reads = [
            ("by name", _cg_ix("F", next), nothing, 1),
            ("at a subscript of a state", _cg_ix("F", _cg("+", "i", "s")), nothing, 1),
            ("in an expression", _cg_ix(_cg("*", 2, "F"), next), nothing, 2),
            ("in a template", call("F"), nothing, 1),
            ("under a guard", _cg("ifelse", _cg("<", "i", _CG_N), _cg_ix("F", next), 0.0), nothing, 1),
            ("an observed of it", _cg_ix("g", next), double, 2),
            ("an observed of it in a template", call("g"), double, 2),
            ("in an observed", _cg_ix("g", "i"), _cg_over("k", _cg_ix("F", _cg("+", "k", 1))), 1),
        ]
        for (name, expr, g, s) in reads
            @testset "$name" begin
                prob = problem(doc(_cg_over("i", expr); g), c, copy(F); program_build = pb)
                @test rate(prob) == ahead(F, s)
            end
        end
        buf = copy(F)
        prob = problem(doc(_cg_over("i", _cg_ix("F", next))), c, buf; program_build = pb)
        buf .= 7 .* F
        @test rate(prob) == ahead(F, 7)

        # A run's initial state reads the field at its start.
        for (e, s) in ((_cg_ix("F", next), 1), (_cg_ix(_cg("*", 2, "F"), next), 2))
            prob = problem(doc(0.0; ic = _cg_over("i", e)), c, copy(F); program_build = pb)
            @test [prob.u0[prob.var_map["M.y[$k]"]] for k in 1:_CG_N] == ahead(F, s)
        end
    end

    @testset "a parameter fixed for the run is not one ($c)" for c in (:interpreter, :native)
        d = _cg_file(_cg_over("i", _cg_ix("x", next)))
        @test_throws EarthSciAST.EarthSciASTError rate(
            esm_problem(d, (0.0, 1.0); compiler = c, runtime_array_parameters = true)
        )
    end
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

@testset "an outside gather still evaluates its subscript ($c)" for c in (:interpreter, :native)
    sub = _cg_ix("nb", _cg("+", "i", 1))
    file = _cg_file(_cg_over("i", _cg_ix(_cg("*", 2, "x"), sub)))
    file["models"]["M"]["variables"]["nb"]["default"] = fill(_CG_N + 1, _CG_N)
    @test_throws "E_TREEWALK_CONSTARRAY_OOB" _cg_rhs(file, c)
end

@testset "a nested call sees the enclosing template's loop ($c)" for c in (:interpreter, :native)
    arr = _cg_faq(["k"], ["k" => [1, 2]], "k")
    ops = Dict{String, Any}(
        "inner" => Dict("params" => ["at"], "body" => _cg_ix(arr, "at")),
        "outer" => Dict("params" => ["p"], "body" => _cg_faq([], ["j" => [1, 2]], "p"))
    )
    inner = _cg("apply_operator"; name = "inner", bindings = Dict("at" => "j"))
    outer = _cg("apply_operator"; name = "outer", bindings = Dict("p" => inner))
    rhs = _cg_over("i", _cg_faq([], ["j" => [3, 4]], outer))
    got, _ = _cg_rhs(_cg_file(rhs; operators = ops), c)
    @test got == fill(6.0, _CG_N)
end

@testset "shared conditional branches reuse guard visits" begin
    g = EarthSciAST._ReadGuards(nothing, nothing, nothing; named = Dict("x" => Any[2]))
    e = EarthSciAST.expression_from_json(_cg_ix("x", "i"))
    op(name, args...) = EarthSciAST.OpExpr(name, EarthSciAST.ASTExpr[args...])
    one = EarthSciAST.NumExpr(1.0)
    for k in 1:12
        e = op("ifelse", EarthSciAST.VarExpr("flag$k"), op("+", e, one), op("-", e, one))
    end
    EarthSciAST._guard_computed_reads(g, e)
    @test sum(length, values(g.memo)) == 3 * 12 + 1
end
