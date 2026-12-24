# Common-subexpression elimination on the tree-walk evaluator.
#
# Approach (a) eval-time memo: a subexpression that occurs K times is compiled
# once into a prelude that fills a per-call scratch cache, and each occurrence
# reads it via an `_NK_CACHED` ref. These tests pin the three load-bearing
# acceptance criteria:
#
#   #2 evaluate-once   — the build diagnostic reports `n_cse_slots` (distinct
#                        canonical subexpressions, each evaluated once per RHS)
#                        and `n_cse_occurrences` (total occurrences). They are
#                        the instrumented count "distinct evaluations == distinct
#                        canonical subexpressions, not total occurrences".
#   #3 numeric identity — CSE only dedupes byte-identical computations, so f!
#                        output is bit-for-bit unchanged; a model with nothing
#                        to share gets an empty prelude.
#   reuse/no-new-infra — keyed on canonicalize.jl `canonical_json` (verified by
#                        commutative/structural sharing matching that identity).

using Test
using EarthSciAST
using ForwardDiff
using JSON3
import OrdinaryDiffEqTsit5
const ESM = EarthSciAST

include("testutils.jl")  # zero_alloc_harness.jl → rhs_alloc_bytes

_cse_n(x) = NumExpr(Float64(x))
_cse_v(n) = VarExpr(n)
_cse_op(op, args...; kw...) = OpExpr(op, ESM.ASTExpr[args...]; kw...)
_cse_D(varname) = _cse_op("D", _cse_v(varname); wrt = "t")
_cse_const(v) = OpExpr("const", ESM.ASTExpr[]; value = v)

@testset "tree_walk common-subexpression elimination" begin

    # ----------------------------------------------------------------
    # #2 evaluate-once: intra-RHS + cross-equation sharing of `a+b`.
    #   D(a) = sin(a+b) + cos(a+b)   (a+b twice in one RHS)
    #   D(b) = k * (a+b)             (a+b again, across equations) → 3 total
    # ----------------------------------------------------------------
    @testset "instrumented count: K occurrences → 1 cached subexpression" begin
        vars = Dict{String, ModelVariable}(
            "a" => ModelVariable(UnknownVariable; default = 0.3),
            "b" => ModelVariable(UnknownVariable; default = 0.5),
            "k" => ModelVariable(ParameterVariable; default = 2.0),
        )
        apb = _cse_op("+", _cse_v("a"), _cse_v("b"))
        eqs = ESM.Equation[
            ESM.Equation(
                _cse_D("a"),
                _cse_op("+", _cse_op("sin", apb), _cse_op("cos", apb))
            ),
            ESM.Equation(_cse_D("b"), _cse_op("*", _cse_v("k"), apb)),
        ]
        f!, u0, p, _tspan, var_map, rep = ESM.Internal.build(ESM.Model(vars, eqs))

        # Exactly one distinct canonical subexpression (a+b) is cached, across
        # its three textual occurrences — the evaluate-once witness.
        @test rep.stats.n_cse_slots == 1
        @test rep.stats.n_cse_occurrences == 3

        # Bit-exact: CSE dedupes the identical `a+b`, so the result equals the
        # naive hand-evaluation to the last bit.
        a, b, k = 0.3, 0.5, 2.0
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[var_map["M.a"]] === sin(a + b) + cos(a + b)
        @test du[var_map["M.b"]] === k * (a + b)
    end

    # ----------------------------------------------------------------
    # Nested sharing: the cached `(a+b)*(a+b)` def must itself reference the
    # cached `a+b` slot. Exercises topological prelude ordering (a child slot is
    # always lower than its parent's, so each prelude read is already filled).
    #   D(a) = sin((a+b)*(a+b));  D(b) = cos((a+b)*(a+b));  D(c) = a+b
    # ----------------------------------------------------------------
    @testset "nested cached subexpressions are topologically ordered" begin
        vars = Dict{String, ModelVariable}(
            "a" => ModelVariable(UnknownVariable; default = 0.7),
            "b" => ModelVariable(UnknownVariable; default = 0.2),
            "c" => ModelVariable(UnknownVariable; default = 0.0),
        )
        s = _cse_op("+", _cse_v("a"), _cse_v("b"))
        ss = _cse_op(
            "*", _cse_op("+", _cse_v("a"), _cse_v("b")),
            _cse_op("+", _cse_v("a"), _cse_v("b"))
        )
        eqs = ESM.Equation[
            ESM.Equation(_cse_D("a"), _cse_op("sin", ss)),
            ESM.Equation(_cse_D("b"), _cse_op("cos", ss)),
            ESM.Equation(_cse_D("c"), s),
        ]
        f!, u0, p, _tspan, var_map, rep = ESM.Internal.build(ESM.Model(vars, eqs))

        # Both `a+b` and `(a+b)*(a+b)` are shared, so ≥2 slots are allocated and
        # the dedup removed strictly more occurrences than slots.
        @test rep.stats.n_cse_slots >= 2
        @test rep.stats.n_cse_occurrences > rep.stats.n_cse_slots

        a, b = 0.7, 0.2
        sval = a + b
        ssval = sval * sval
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[var_map["M.a"]] === sin(ssval)
        @test du[var_map["M.b"]] === cos(ssval)
        @test du[var_map["M.c"]] === sval
    end

    # ----------------------------------------------------------------
    # #3 numeric identity: a model with no repeated subexpression gets an empty
    # prelude — the compiled rhs nodes are byte-identical to the pre-CSE path.
    # ----------------------------------------------------------------
    @testset "no common subexpressions → empty prelude (unchanged f!)" begin
        vars = Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0),
            "y" => ModelVariable(UnknownVariable; default = 2.0),
            "r" => ModelVariable(ParameterVariable; default = 0.5),
        )
        eqs = ESM.Equation[
            ESM.Equation(_cse_D("x"), _cse_op("*", _cse_op("neg", _cse_v("r")), _cse_v("x"))),
            ESM.Equation(_cse_D("y"), _cse_op("*", _cse_v("r"), _cse_v("y"))),
        ]
        f!, u0, p, _tspan, var_map, rep = ESM.Internal.build(ESM.Model(vars, eqs))
        @test rep.stats.n_cse_slots == 0
        @test rep.stats.n_cse_occurrences == 0

        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[var_map["M.x"]] === -0.5 * 1.0
        @test du[var_map["M.y"]] === 0.5 * 2.0
    end

    # ----------------------------------------------------------------
    # Cross-equation CSE on a realistic reaction network. The two reaction fluxes appear in every species' balance.
    #   d[A] = -f1 + f2 ; d[B] = -f1 + f2 ; d[C] = f1 - f2
    #   f1 = k1*A*B , f2 = k2*C
    # ----------------------------------------------------------------
    @testset "reaction-network fluxes shared across species balances" begin
        vars = Dict{String, ModelVariable}(
            "A" => ModelVariable(UnknownVariable; default = 1.5),
            "B" => ModelVariable(UnknownVariable; default = 0.8),
            "C" => ModelVariable(UnknownVariable; default = 0.4),
            "k1" => ModelVariable(ParameterVariable; default = 0.3),
            "k2" => ModelVariable(ParameterVariable; default = 0.7),
        )
        f1() = _cse_op("*", _cse_v("k1"), _cse_v("A"), _cse_v("B"))
        f2() = _cse_op("*", _cse_v("k2"), _cse_v("C"))
        eqs = ESM.Equation[
            ESM.Equation(_cse_D("A"), _cse_op("-", f2(), f1())),
            ESM.Equation(_cse_D("B"), _cse_op("-", f2(), f1())),
            ESM.Equation(_cse_D("C"), _cse_op("-", f1(), f2())),
        ]
        f!, u0, p, _tspan, var_map, rep = ESM.Internal.build(ESM.Model(vars, eqs))

        # Both fluxes (k1*A*B and k2*C) recur across the three balances.
        @test rep.stats.n_cse_slots >= 2
        @test rep.stats.n_cse_occurrences >= 6

        A, B, C, k1, k2 = 1.5, 0.8, 0.4, 0.3, 0.7
        f1v = k1 * A * B
        f2v = k2 * C
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[var_map["M.A"]] === f2v - f1v
        @test du[var_map["M.B"]] === f2v - f1v
        @test du[var_map["M.C"]] === f1v - f2v

        # Cache freshness: a second call at a different state must recompute the
        # prelude (no stale cache carried across calls). Fill u in var_map order
        # so state slots line up regardless of layout.
        uu = similar(u0)
        statevals = Dict("M.A" => 2.0, "M.B" => 1.0, "M.C" => 0.5)
        for (nm, i) in var_map
            uu[i] = statevals[nm]
        end
        f!(du, uu, p, 0.0)
        A2, B2, C2 = 2.0, 1.0, 0.5
        @test du[var_map["M.A"]] === k2 * C2 - k1 * A2 * B2
        @test du[var_map["M.C"]] === k1 * A2 * B2 - k2 * C2
    end

    # ----------------------------------------------------------------
    # End-to-end: CSE must not change the integrated trajectory. Analytic decay
    # D(N) = -λN with a deliberately duplicated rate term still integrates to
    # N0·exp(-λt).
    # ----------------------------------------------------------------
    @testset "integration unchanged by CSE (analytic decay)" begin
        λ = 0.9
        N0 = 5.0
        vars = Dict{String, ModelVariable}(
            "N" => ModelVariable(UnknownVariable; default = N0),
            "lam" => ModelVariable(ParameterVariable; default = λ),
        )
        # D(N) = -(lam*N) - (lam*N) + (lam*N)  ≡ -(lam*N); lam*N appears 3×.
        lamN() = _cse_op("*", _cse_v("lam"), _cse_v("N"))
        rhs = _cse_op(
            "+", _cse_op("neg", lamN()),
            _cse_op("+", _cse_op("neg", lamN()), lamN())
        )
        f!, u0, p, _tspan, var_map, rep = ESM.Internal.build(
            ESM.Model(vars, ESM.Equation[ESM.Equation(_cse_D("N"), rhs)])
        )
        @test rep.stats.n_cse_slots >= 1
        @test rep.stats.n_cse_occurrences >= 3

        prob = OrdinaryDiffEqTsit5.ODEProblem(f!, u0, (0.0, 1.5), p)
        sol = OrdinaryDiffEqTsit5.solve(
            prob, OrdinaryDiffEqTsit5.Tsit5();
            reltol = 1.0e-10, abstol = 1.0e-12
        )
        @test isapprox(sol.u[end][var_map["M.N"]], N0 * exp(-λ * 1.5); rtol = 1.0e-6)
    end
end

# ====================================================================
# CSE MUST NOT HOIST OUT FROM BEHIND A GUARD.
#
# The prelude is UNCONDITIONAL (`_make_rhs` fills every slot at the top of every
# call) while the scalar walkers are LAZY: `ifelse` walks only the taken branch and
# `and`/`or` short-circuit. So a subexpression that occurs ONLY under a guard must
# never become a cache slot — hoisting it evaluates it when no guard fires, which
# turned `ifelse(a >= 0, sqrt(a), 0)` at `a = -1` (when `sqrt` of a negative still
# threw) into a `DomainError` *as soon as a second occurrence appeared elsewhere in
# the model*. Whether a guard protected its
# operand depended on how many times that operand happened to be written.
#
# The rule (`_cse_count!` / `_cse_compile_scalar`): hoist a key iff
# `total_occurrences >= 2` AND `unconditional_occurrences >= 1`. The second clause is
# what makes the prelude safe (an unconditional occurrence is evaluated by the walk
# anyway); the first makes it worth doing. Both halves are pinned below — the crash
# must be gone, AND a subexpression with one unconditional occurrence must still be
# shared with its guarded ones.
# ====================================================================
@testset "tree_walk CSE respects lazy guards (ifelse / and / or)" begin

    # `_guard_rhs(model)` → the `du` vector. The scalar walker must SHORT-CIRCUIT
    # the guard ops (`ifelse`/`and`/`or`): an eager walk that filled every child
    # into a buffer before dispatch would evaluate the guarded branch and throw on
    # models the lazy one runs fine, with or without CSE.
    function _guard_rhs(model)
        f, u0, p, _ts, var_map, rep = ESM.Internal.build(model)
        du = (d = similar(u0); f(d, u0, p, 0.0); d)
        return du, var_map, rep
    end

    # ----------------------------------------------------------------
    # A guarded `acosh(a)` at `a` below 1, written twice. (`acosh` outside its
    # domain still throws, esm-spec §4.2 leaving it binding-defined; `sqrt` and
    # `log` of a negative are NaN.)
    #   D(a) =     ifelse(a >= 1, acosh(a), 0)
    #   D(b) = 2 * ifelse(a >= 1, acosh(a), 0)     ← the second occurrence
    # Two occurrences must not hoist it into the prelude, where it would throw
    # `DomainError with -1.0`.
    # ----------------------------------------------------------------
    @testset "a guarded acosh is not hoisted out of its ifelse" begin
        guarded() = _cse_op(
            "ifelse", _cse_op(">=", _cse_v("a"), _cse_n(1)),
            _cse_op("acosh", _cse_v("a")), _cse_n(0)
        )
        model(a0) = ESM.Model(
            Dict{String, ModelVariable}(
                "a" => ModelVariable(UnknownVariable; default = a0),
                "b" => ModelVariable(UnknownVariable; default = 0.0),
            ),
            ESM.Equation[
                ESM.Equation(_cse_D("a"), guarded()),
                ESM.Equation(_cse_D("b"), _cse_op("*", _cse_n(2), guarded())),
            ]
        )

        # Guard NOT taken (a < 1): `acosh(a)` must never be evaluated.
        du, vm, rep = _guard_rhs(model(-1.0))
        @test du[vm["M.a"]] === 0.0
        @test du[vm["M.b"]] === 0.0
        # The guarded `acosh(a)` is left inline (behind its guard), but the whole
        # `ifelse` — which IS unconditional, twice — is still shared.
        @test rep.stats.n_cse_slots >= 1
        @test !isnan(du[vm["M.a"]])

        # Guard TAKEN (a >= 1): the shared branch still computes, and shares.
        du4, vm4, _ = _guard_rhs(model(4.0))
        @test du4[vm4["M.a"]] === acosh(4.0)
        @test du4[vm4["M.b"]] === 2.0 * acosh(4.0)
    end

    # ----------------------------------------------------------------
    # Same story for a short-circuiting `or`: `acosh(a)` sits in arg 2, which is
    # only evaluated when arg 1 is false. Two occurrences must not hoist it into
    # the prelude, where it would throw at `a = -1`.
    #   D(a) = D(b) = or(a < 1, acosh(a) > 1)
    # ----------------------------------------------------------------
    @testset "a short-circuited acosh is not hoisted out of its `or`" begin
        disj() = _cse_op(
            "or", _cse_op("<", _cse_v("a"), _cse_n(1)),
            _cse_op(">", _cse_op("acosh", _cse_v("a")), _cse_n(1))
        )
        m = ESM.Model(
            Dict{String, ModelVariable}(
                "a" => ModelVariable(UnknownVariable; default = -1.0),
                "b" => ModelVariable(UnknownVariable; default = 0.0),
            ),
            ESM.Equation[
                ESM.Equation(_cse_D("a"), disj()),
                ESM.Equation(_cse_D("b"), disj()),
            ]
        )

        du, vm, _rep = _guard_rhs(m)
        # `a < 1` is true, so the disjunction short-circuits to 1.0 without ever
        # touching `acosh(-1.0)`.
        @test du[vm["M.a"]] === 1.0
        @test du[vm["M.b"]] === 1.0
    end

    # `and` is the mirror image: arg 2 runs only when arg 1 is TRUE.
    #   D(a) = D(b) = and(a >= 1, acosh(a) > 1)      at a = -1 → 0.0, no acosh(-1)
    @testset "a short-circuited acosh is not hoisted out of an `and`" begin
        conj() = _cse_op(
            "and", _cse_op(">=", _cse_v("a"), _cse_n(1)),
            _cse_op(">", _cse_op("acosh", _cse_v("a")), _cse_n(1))
        )
        m = ESM.Model(
            Dict{String, ModelVariable}(
                "a" => ModelVariable(UnknownVariable; default = -1.0),
                "b" => ModelVariable(UnknownVariable; default = 0.0),
            ),
            ESM.Equation[
                ESM.Equation(_cse_D("a"), conj()),
                ESM.Equation(_cse_D("b"), conj()),
            ]
        )
        du, vm, _ = _guard_rhs(m)
        @test du[vm["M.a"]] === 0.0
        @test du[vm["M.b"]] === 0.0
    end

    # ----------------------------------------------------------------
    # The OTHER half of the rule — the fix must not over-restrict. A key with ONE
    # unconditional occurrence is still hoisted, and its GUARDED occurrences read the
    # cache: the unconditional occurrence makes the prelude evaluation safe (the walk
    # performs it regardless), so there is nothing left to protect.
    #   D(a) = ifelse(a >= 0, sin(a+b), 0)   ← guarded occurrence of `a+b`
    #   D(c) = a + b                         ← unconditional occurrence
    # A "don't recurse into guarded arms" fix would lose this sharing.
    # ----------------------------------------------------------------
    @testset "1 unconditional + 1 guarded occurrence is still shared" begin
        apb() = _cse_op("+", _cse_v("a"), _cse_v("b"))
        m = ESM.Model(
            Dict{String, ModelVariable}(
                "a" => ModelVariable(UnknownVariable; default = 0.3),
                "b" => ModelVariable(UnknownVariable; default = 0.5),
                "c" => ModelVariable(UnknownVariable; default = 0.0),
            ),
            ESM.Equation[
                ESM.Equation(
                    _cse_D("a"),
                    _cse_op(
                        "ifelse", _cse_op(">=", _cse_v("a"), _cse_n(0)),
                        _cse_op("sin", apb()), _cse_n(0)
                    )
                ),
                ESM.Equation(_cse_D("c"), apb()),
                ESM.Equation(_cse_D("b"), _cse_n(0)),
            ]
        )
        f!, u0, p, _ts, var_map, rep = ESM.Internal.build(m)
        @test rep.stats.n_cse_slots >= 1            # `a+b` IS cached
        @test rep.stats.n_cse_occurrences >= 2      # both occurrences replaced

        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[var_map["M.a"]] === sin(0.3 + 0.5)
        @test du[var_map["M.c"]] === 0.3 + 0.5
    end
end

# ====================================================================
# Canonical comparison flattens and sorts sums. CSE retains the written order
# and grouping so each equation keeps its value regardless of its neighbors.
# ====================================================================
@testset "tree_walk CSE keys on structure as written (reassociation is not shared)" begin
    # (1e16 + -1e16) + 1.0 == 1.0   but   1e16 + (-1e16 + 1.0) == 0.0
    A, B, C = 1.0e16, -1.0e16, 1.0
    @test (A + B) + C === 1.0
    @test A + (B + C) === 0.0

    _vars() = Dict{String, ModelVariable}(
        "a" => ModelVariable(UnknownVariable; default = A),
        "b" => ModelVariable(UnknownVariable; default = B),
        "c" => ModelVariable(UnknownVariable; default = C),
        "x" => ModelVariable(UnknownVariable; default = 0.0),
        "y" => ModelVariable(UnknownVariable; default = 0.0),
        "z" => ModelVariable(UnknownVariable; default = 0.0),
    )
    _held() = ESM.Equation[ESM.Equation(_cse_D(s), _cse_n(0)) for s in ("a", "b", "c")]
    left() = _cse_op("+", _cse_op("+", _cse_v("a"), _cse_v("b")), _cse_v("c"))
    right() = _cse_op("+", _cse_v("a"), _cse_op("+", _cse_v("b"), _cse_v("c")))
    sorted() = _cse_op("+", _cse_v("b"), _cse_v("c"), _cse_v("a"))

    # The trees are one canonical expression, but three computations: an n-ary
    # `+` is the left fold of its operands as written (esm-spec §4.2).
    @test ESM.canonical_json(left()) == ESM.canonical_json(right()) ==
        ESM.canonical_json(sorted())

    _du(eqs) = begin
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(ESM.Model(_vars(), eqs))
        du = similar(u0); f!(du, u0, p, 0.0)
        (du, vm, rep)
    end

    # Alone, each evaluates exactly as written.
    du1, vm1, rep1 = _du(
        ESM.Equation[
            _held()...,
            ESM.Equation(_cse_D("x"), _cse_n(0)),
            ESM.Equation(_cse_D("y"), right()),
            ESM.Equation(_cse_D("z"), _cse_n(0)),
        ]
    )
    @test rep1.stats.n_cse_slots == 0
    @test du1[vm1["M.y"]] === 0.0

    # Together, in either order, none shares a slot with another, and each keeps
    # its own value: adding an equation never changes another equation's value.
    for order in ((:x, :y, :z), (:z, :y, :x))
        rhs = Dict(:x => left, :y => right, :z => sorted)
        du, vm, rep = _du(
            ESM.Equation[
                _held()..., (ESM.Equation(_cse_D(String(s)), rhs[s]()) for s in order)...,
            ]
        )
        @test rep.stats.n_cse_slots == 0
        @test du[vm["M.x"]] === 1.0
        @test du[vm["M.y"]] === 0.0
        @test du[vm["M.z"]] === (B + C) + A
    end

    # The same tree written twice still shares its slots: one for `(a+b)+c`
    # and one for its operand `a+b`.
    du4, vm4, rep4 = _du(
        ESM.Equation[
            _held()...,
            ESM.Equation(_cse_D("x"), _cse_op("sin", left())),
            ESM.Equation(_cse_D("y"), _cse_op("cos", left())),
            ESM.Equation(_cse_D("z"), _cse_n(0)),
        ]
    )
    @test rep4.stats.n_cse_slots == 2
    @test du4[vm4["M.x"]] === sin(1.0)
    @test du4[vm4["M.y"]] === cos(1.0)
end

@testset "CSE distinguishes the signs of zero const payloads" begin
    vars = Dict{String, ModelVariable}(
        "x" => ModelVariable(UnknownVariable; default = 0.0),
        "y" => ModelVariable(UnknownVariable; default = 0.0),
        "p" => ModelVariable(ParameterVariable; default = 2.0),
    )
    reciprocal(z) = _cse_op(
        "/", _cse_n(1.0),
        _cse_op("*", _cse_v("p"), _cse_op("const"; value = z, units = "1"))
    )
    eqs = ESM.Equation[
        ESM.Equation(_cse_D("x"), reciprocal(-0.0)),
        ESM.Equation(_cse_D("y"), reciprocal(0.0)),
    ]
    for compiler in (:interpreter, :native)
        f!, u0, p, _ts, vm, _rep = ESM.Internal.build(ESM.Model(vars, eqs); compiler)
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === -Inf
        @test du[vm["M.y"]] === Inf
    end
end

@testset "inline const arrays differing only in a zero's sign are not interned together" begin
    # `[0.0, -0.0] == [0.0, 0.0]`, but the two read different elements, so
    # interning one literal for both would make `1/(p*z[2])` read `-0.0` in the
    # equation that wrote `0.0`.
    vars = Dict{String, ModelVariable}(
        "x" => ModelVariable(UnknownVariable; default = 0.0),
        "y" => ModelVariable(UnknownVariable; default = 0.0),
        "p" => ModelVariable(ParameterVariable; default = 2.0),
    )
    reciprocal(z) = _cse_op(
        "/", _cse_n(1.0),
        _cse_op("*", _cse_v("p"), _cse_op("index", _cse_const(z), IntExpr(2)))
    )
    eqs = ESM.Equation[
        ESM.Equation(_cse_D("x"), reciprocal([0.0, -0.0])),
        ESM.Equation(_cse_D("y"), reciprocal([0.0, 0.0])),
    ]
    for compiler in (:interpreter, :native)
        f!, u0, p, _ts, vm, _rep = ESM.Internal.build(ESM.Model(vars, eqs); compiler)
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === -Inf
        @test du[vm["M.y"]] === Inf
    end
end

# ================================================================
# CSE over LIVE forcing buffers.
#
# A resolved `param_arrays` gather is an argless `index` node carrying a
# `_PGatherRef` runtime payload in `value`. `canonical_json` emits `value`, and
# a `_PGatherRef` is not a JSON type, so keying an ancestor of a live gather
# through it would throw `E_CANONICAL_BAD_CONST` and silently switch CSE off for
# every expression built over a forcing buffer (the met→physics stack, i.e. the
# biggest CSE target there is). The gather therefore keys as a leaf with a
# canonicalizable `(buffer name, linear offset)` identity, and stays CSE-opaque
# so it is never itself hoisted.
# ================================================================
@testset "tree_walk CSE over live forcing buffers" begin

    # `F[1]*k` three times over: twice inside D(x), once as D(y).
    #   D(x) = sin(F[1]*k) + cos(F[1]*k);   D(y) = F[1]*k
    _pg_shared_model() = ESM.Model(
        Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0),
            "y" => ModelVariable(UnknownVariable; default = 1.0),
            "k" => ModelVariable(ParameterVariable; default = 2.0),
        ),
        begin
            fk() = _cse_op("*", _idx("F", _i(1)), _cse_v("k"))
            ESM.Equation[
                ESM.Equation(
                    _cse_D("x"),
                    _cse_op("+", _cse_op("sin", fk()), _cse_op("cos", fk()))
                ),
                ESM.Equation(_cse_D("y"), fk()),
            ]
        end
    )

    @testset "a shared expression over a LIVE forcing buffer is cached" begin
        # Baseline: bound as a FROZEN const array the gather folds to a literal, so
        # `F[1]*k` is a plain parameter product — 1 slot, 3 occurrences.
        _, _, _, _, _, d_const = ESM.Internal.build(
            _pg_shared_model();
            const_arrays = Dict("F" => [5.0, 6.0])
        )
        @test d_const.stats.n_cse_slots == 1
        @test d_const.stats.n_cse_occurrences == 3

        # The SAME model with `F` bound as a LIVE buffer must share identically.
        buf = [5.0, 6.0]
        f!, u0, p, _ts, vm, d_live = ESM.Internal.build(
            _pg_shared_model();
            param_arrays = Dict("F" => buf)
        )
        @test d_live.stats.n_cse_slots == 1
        @test d_live.stats.n_cse_occurrences == 3

        # Bit-exact against the un-CSE'd evaluation: the cached slot holds exactly
        # the `F[1]*k` an inline walk would have computed, so `===`, not `≈`.
        k, F1 = 2.0, 5.0
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === sin(F1 * k) + cos(F1 * k)
        @test du[vm["M.y"]] === F1 * k
    end

    @testset "live-gather keys are distinct per OFFSET and per BUFFER" begin
        # The one way this change could be catastrophic: if two gathers collided on a
        # key, CSE would MERGE two different reads into one slot and the model would
        # compute silently wrong numbers. Three products that must NOT share —
        # `F[1]*k` (buffer F, offset 1), `F[2]*k` (SAME buffer, different offset), and
        # `G[1]*k` (DIFFERENT buffer, SAME offset) — each duplicated so each is a
        # hoist candidate in its own right. Distinct buffer VALUES make a merge show
        # up as a wrong number, not just a wrong slot count.
        vars = Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0),
            "y" => ModelVariable(UnknownVariable; default = 1.0),
            "z" => ModelVariable(UnknownVariable; default = 1.0),
            "w" => ModelVariable(UnknownVariable; default = 1.0),
            "k" => ModelVariable(ParameterVariable; default = 2.0),
        )
        prod(buf, off) = _cse_op("*", _idx(buf, _i(off)), _cse_v("k"))
        both(e) = _cse_op("+", _cse_op("sin", e), _cse_op("cos", e))
        eqs = ESM.Equation[
            ESM.Equation(_cse_D("x"), both(prod("F", 1))),
            ESM.Equation(_cse_D("y"), both(prod("F", 2))),
            ESM.Equation(_cse_D("z"), both(prod("G", 1))),
            ESM.Equation(_cse_D("w"), prod("F", 1)),   # 3rd occurrence of F[1]*k
        ]
        F = [3.0, 5.0]
        G = [7.0, 11.0]
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(
            ESM.Model(vars, eqs);
            param_arrays = Dict("F" => F, "G" => G)
        )

        # THREE slots, not one: F[1]*k, F[2]*k, G[1]*k are three distinct values.
        @test rep.stats.n_cse_slots == 3
        @test rep.stats.n_cse_occurrences == 7   # 3 + 2 + 2

        # And — the assertion that actually matters — every equation still computes
        # its OWN gather. A key collision would make two of these four agree.
        k = 2.0
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === sin(3.0 * k) + cos(3.0 * k)
        @test du[vm["M.y"]] === sin(5.0 * k) + cos(5.0 * k)
        @test du[vm["M.z"]] === sin(7.0 * k) + cos(7.0 * k)
        @test du[vm["M.w"]] === 3.0 * k
    end

    @testset "a CSE'd live gather still reads the buffer LIVE" begin
        # Hoisting caches the value for one `(p, t, forcing-epoch)` stamp (B3): the
        # buffer cannot change mid-call, and an in-place refresh BETWEEN calls must
        # show through the cached slot — through the epoch bump when the refresh
        # lands at an already-seen `t` (a refresh callback fires AT its tstop and
        # announces its write to the build), and through the `t` key at any new `t`.
        buf = [5.0, 6.0]
        (f!, u0, p, _ts, vm, rep) = b = ESM.Internal.build(
            _pg_shared_model();
            param_arrays = Dict("F" => buf)
        )
        @test rep.stats.n_cse_slots >= 1          # the expression IS cached...
        k = 2.0
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[vm["M.y"]] === 5.0 * k

        buf[1] = 42.0                        # ...and still tracks the live buffer:
        ESM.notify_forcing_refresh!(b)       # refresh at the SAME t, epoch-keyed
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === sin(42.0 * k) + cos(42.0 * k)
        @test du[vm["M.y"]] === 42.0 * k

        buf[1] = 9.0                         # refresh seen at a NEW t, t-keyed
        f!(du, u0, p, 0.5)
        @test du[vm["M.y"]] === 9.0 * k
    end

    # ---- discrete-cadence caches ride the same `pgather` channel ----
    # `_build_discrete_materializer!` registers each discrete var's cache buffer in
    # the SAME `pgather` dict, so a reader's `index(g, j)` resolves to a live gather
    # over the cache and gets a `_PGatherRef` exactly like a raw forcing read. These
    # must key distinctly from each other AND refresh (their contents change on a
    # data-refresh event, between calls — a `materialize!`).
    _PG_W = [1.0 2.0 3.0; 4.0 5.0 6.0]   # W[i,j], i=1..2, j=1..3
    _pg_agg(scale) = OpExpr(
        "faq", ESM.ASTExpr[];
        output_idx = Any["j"], reduce = "+", ranges = Dict("j" => [1, 3], "i" => [1, 2]),
        expr_body = _cse_op(
            "*", _cse_n(scale),
            _cse_op("*", _idx("W", _v("i"), _v("j")), _idx("src", _v("i")))
        )
    )
    # g[j] = Σᵢ W[i,j]·src[i];  h[j] = Σᵢ 3·W[i,j]·src[i]  (both state-free +
    # param-tainted ⇒ discrete caches). Scalar readers:
    #   D(x) = sin(g[1]*k) + cos(g[1]*k);  D(y) = g[1]*k;  D(z) = sin(h[1]*k) + cos(h[1]*k)
    _pg_discrete_model() = ESM.Model(
        Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0),
            "y" => ModelVariable(UnknownVariable; default = 1.0),
            "z" => ModelVariable(UnknownVariable; default = 1.0),
            "k" => ModelVariable(ParameterVariable; default = 2.0),
            # esm 1.0.0: `g` / `h` are plain unknowns; their defining bodies are
            # the bare-variable-LHS equations below (esm-spec §6.3.1).
            "g" => ModelVariable(UnknownVariable; shape = ["j"]),
            "h" => ModelVariable(UnknownVariable; shape = ["j"]),
        ),
        begin
            gk() = _cse_op("*", _idx("g", _i(1)), _cse_v("k"))
            hk() = _cse_op("*", _idx("h", _i(1)), _cse_v("k"))
            ESM.Equation[
                ESM.Equation(_cse_v("g"), _pg_agg(1.0)),
                ESM.Equation(_cse_v("h"), _pg_agg(3.0)),
                ESM.Equation(
                    _cse_D("x"),
                    _cse_op("+", _cse_op("sin", gk()), _cse_op("cos", gk()))
                ),
                ESM.Equation(_cse_D("y"), gk()),
                ESM.Equation(
                    _cse_D("z"),
                    _cse_op("+", _cse_op("sin", hk()), _cse_op("cos", hk()))
                ),
            ]
        end
    )

    @testset "discrete-cadence cache gathers are CSE'd, distinct, and refresh" begin
        src = [1.0, 1.0]
        dm = ESM.DiscreteMaterializer()
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(
            _pg_discrete_model();
            const_arrays = Dict("W" => _PG_W), param_arrays = Dict("src" => src),
            materialize_out = dm
        )
        @test haskey(dm.caches, "M.g") && haskey(dm.caches, "M.h")

        # TWO slots — `g[1]*k` and `h[1]*k` gather two DIFFERENT cache buffers at the
        # SAME offset, so a name-blind key would collapse them into one.
        @test rep.stats.n_cse_slots == 2
        @test rep.stats.n_cse_occurrences == 5   # 3 × g[1]*k + 2 × h[1]*k

        k = 2.0
        du = similar(u0)
        f!(du, u0, p, 0.0)
        g1, h1 = dm.caches["M.g"][1], dm.caches["M.h"][1]
        @test g1 ≈ 1.0 * 1.0 + 4.0 * 1.0      # Σᵢ W[i,1]·src[i]
        @test h1 ≈ 3.0 * g1
        @test du[vm["M.x"]] === sin(g1 * k) + cos(g1 * k)
        @test du[vm["M.y"]] === g1 * k
        @test du[vm["M.z"]] === sin(h1 * k) + cos(h1 * k)

        # A data-refresh event: the raw buffer changes in place and `materialize!`
        # refills the caches. The CSE'd readers must track — the prelude re-gathers
        # the cache on every call.
        src .= [2.0, 3.0]
        dm.materialize!()
        g1n, h1n = dm.caches["M.g"][1], dm.caches["M.h"][1]
        @test g1n ≈ 1.0 * 2.0 + 4.0 * 3.0
        @test g1n != g1
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === sin(g1n * k) + cos(g1n * k)
        @test du[vm["M.y"]] === g1n * k
        @test du[vm["M.z"]] === sin(h1n * k) + cos(h1n * k)
    end
end

# ================================================================
# The CONST-CADENCE tier of the prelude.
#
# Many prelude slots are pure parameter
# algebra — an Arrhenius factor `A*exp(-Ea/(R*Tref))`, all four leaves parameters —
# and `p` does not move between the stages of a step. `f!` refills the CONST slots
# only when `p` has changed (`_classify_const_slots` / `_cse_const_stale`).
#
# THE FAILURE MODE THESE TESTS EXIST FOR IS SILENT. A const tier that freezes too much
# passes every Float64 test that never changes `p` and then returns WRONG DERIVATIVES.
# So the load-bearing assertions here are the AD ones, and they assert VALUES (against
# finite differences, and against zero) — not just the slot classification.
# ================================================================

# `f!` with a `du` of whatever value type the call induces (`Dual` under AD).
_ct_call(f!, u, p, t, ::Type{T} = Float64) where {T} =
    (d = zeros(T, length(u)); f!(d, u, p, t); d)

# The model's `p` with every value lifted to a 1-partial `Dual` — the shape ForwardDiff
# hands `f!` when differentiating w.r.t. the PARAMETERS.
_ct_dualp(p) = NamedTuple{keys(p)}(map(v -> ForwardDiff.Dual{Nothing}(v, 1.0), values(p)))

# The audit's probe model. `k = A*exp(-Ea/(R*Tref))` — every leaf a PARAMETER — shared
# across two equations, so CSE names the whole chain (neg · * · / · exp · *) and all
# five slots are const-cadence.
#   D(x) = k*x ;  D(y) = (-k)*y
_ct_arrhenius() = ESM.Model(
    Dict{String, ModelVariable}(
        "x" => ModelVariable(UnknownVariable; default = 1.5),
        "y" => ModelVariable(UnknownVariable; default = 2.5),
        "A" => ModelVariable(ParameterVariable; default = 3.2e5),
        "Ea" => ModelVariable(ParameterVariable; default = 5.0e4),
        "R" => ModelVariable(ParameterVariable; default = 8.314),
        "Tref" => ModelVariable(ParameterVariable; default = 300.0),
    ),
    begin
        arr() = _cse_op(
            "*", _cse_v("A"),
            _cse_op(
                "exp", _cse_op(
                    "/", _cse_op("neg", _cse_v("Ea")),
                    _cse_op("*", _cse_v("R"), _cse_v("Tref"))
                )
            )
        )
        ESM.Equation[
            ESM.Equation(_cse_D("x"), _cse_op("*", arr(), _cse_v("x"))),
            ESM.Equation(_cse_D("y"), _cse_op("*", _cse_op("neg", arr()), _cse_v("y"))),
        ]
    end
)

_ct_k(p) = p.var"M.A" * exp(-p.var"M.Ea" / (p.var"M.R" * p.var"M.Tref"))

@testset "tree_walk CSE const-cadence tier" begin

    # ----------------------------------------------------------------
    # (5) The probe. The audit measured "5 of 5 prelude slots state-free AND
    # time-free" and the prelude re-evaluated all five — including the `exp` — on
    # every stage of every step. All five are now CONST, and the numbers are
    # BIT-IDENTICAL to the untiered evaluator.
    # ----------------------------------------------------------------
    @testset "the Arrhenius probe: 5/5 prelude slots are const-cadence" begin
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(_ct_arrhenius())

        @test rep.stats.n_cse_slots == 5              # neg · * · / · exp · *
        @test rep.stats.n_const_slots == 5
        @test rep.stats.n_time_slots == 0
        @test rep.stats.n_dynamic_slots == 0
        # The three counters partition the FINAL prelude (its CSE slots).
        @test rep.stats.n_const_slots + rep.stats.n_time_slots + rep.stats.n_dynamic_slots ==
            rep.stats.n_cse_slots

        # Bit-exact — `===`, not `≈`. Skipping the const refill must not perturb a
        # single bit of the arithmetic the untiered prelude did.
        k = _ct_k(p)
        du = _ct_call(f!, u0, p, 0.0)
        @test du[vm["M.x"]] === k * u0[vm["M.x"]]
        @test du[vm["M.y"]] === -k * u0[vm["M.y"]]

        # ...and it stays bit-exact on the SECOND call, the one that actually takes
        # the skip. (A first call fills the const slots; a stale-but-plausible tier
        # would show up here, not above.)
        du2 = _ct_call(f!, u0, p, 0.0)
        @test du2 == du
    end

    # ----------------------------------------------------------------
    # (1) THE TEST THAT MATTERS. ForwardDiff over the PARAMETERS, where the RHS
    # depends on `A`/`Ea`/`R`/`Tref` ONLY through const-tier slots. Hoisting those
    # slots to build time — or keying their validity on `==` instead of `===` —
    # returns a ZERO (or stale-seed) derivative that still looks plausible.
    #
    # Chunk{1} is deliberate: it makes ForwardDiff call `f!` FOUR times, once per
    # parameter, with four DIFFERENT `Dual` NamedTuples that have the SAME values and
    # different PARTIALS. ForwardDiff's `==` on `Dual` compares values only — so a
    # validity stamp keyed on `==` would call chunks 2..4 "unchanged", reuse chunk 1's
    # seed, and silently return the wrong gradient. `===` (egal) sees the partials.
    # ----------------------------------------------------------------
    @testset "ForwardDiff over PARAMETERS through a const-tier slot" begin
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(_ct_arrhenius())
        @test rep.stats.n_const_slots == 5

        syms = keys(p)
        pv = collect(values(p))
        mk(v) = NamedTuple{syms}(Tuple(v))
        gfun = v -> sum(_ct_call(f!, u0, mk(v), 0.0, eltype(v)))

        cfg = ForwardDiff.GradientConfig(gfun, pv, ForwardDiff.Chunk{1}())
        g = ForwardDiff.gradient(gfun, pv, cfg)
        @test eltype(g) === Float64
        @test length(g) == length(pv)

        # A frozen const slot returns EXACTLY zero for every parameter sensitivity.
        # Assert it did not.
        @test all(!iszero, g)

        # And assert the actual values against central differences on `f!` itself.
        h = 1.0e-6
        for i in eachindex(pv)
            s = h * max(1.0, abs(pv[i]))
            up = copy(pv); up[i] += s
            um = copy(pv); um[i] -= s
            fd = (
                sum(_ct_call(f!, u0, mk(up), 0.0)) -
                    sum(_ct_call(f!, u0, mk(um), 0.0))
            ) / 2s
            @test isapprox(g[i], fd; rtol = 1.0e-5, atol = 1.0e-12)
        end

        # The closed form, for the one the chain rule makes easiest to get wrong:
        # ∂/∂A [k*x + (-k)*y] = exp(-Ea/(R*Tref)) * (x - y).
        E = exp(-p.var"M.Ea" / (p.var"M.R" * p.var"M.Tref"))
        @test isapprox(
            g[findfirst(==(Symbol("M.A")), collect(syms))],
            E * (u0[vm["M.x"]] - u0[vm["M.y"]]); rtol = 1.0e-12
        )
    end

    # ----------------------------------------------------------------
    # (2) ForwardDiff over the STATE still correct: the const slots must be PRESENT
    # and correctly typed in the Dual buffer. A freshly allocated `alt` buffer is
    # `undef` — if its stamp were not invalidated on allocation, the const slots would
    # be read as GARBAGE on the very first Dual call.
    # ----------------------------------------------------------------
    @testset "ForwardDiff over the STATE, through the const tier" begin
        f!, u0, p, _ts, vm, _rep = ESM.Internal.build(_ct_arrhenius())
        u = [1.25, -0.75]
        # One column of the Jacobian per seeded component.
        D1 = ForwardDiff.Dual{Nothing, Float64, 1}
        J = reduce(
            hcat, [
                ForwardDiff.partials.(_ct_call(f!, [ForwardDiff.Dual{Nothing}(u[i], Float64(i == k)) for i in 1:2], p, 0.0, D1), 1)
                    for k in 1:2
            ]
        )

        # D(x) = k*x, D(y) = -k*y ⇒ J = rep(k, -k) in var_map order.
        k = _ct_k(p)
        ix, iy = vm["M.x"], vm["M.y"]
        @test J[ix, ix] ≈ k
        @test J[iy, iy] ≈ -k
        @test J[ix, iy] == 0.0
        @test J[iy, ix] == 0.0
        @test all(isfinite, J)
    end

    # ----------------------------------------------------------------
    # (3) `p` CHANGED between calls — what `remake` and a parameter sweep do. The
    # const slots are keyed on `p`, so a new NamedTuple with different values must
    # refill them. This is the plain-Float64 half of the staleness question.
    # ----------------------------------------------------------------
    @testset "a changed `p` refills the const slots (remake / sweep)" begin
        f!, u0, p, _ts, vm, _rep = ESM.Internal.build(_ct_arrhenius())

        du1 = _ct_call(f!, u0, p, 0.0)
        @test du1[vm["M.x"]] === _ct_k(p) * u0[vm["M.x"]]

        # A DIFFERENT NamedTuple, same shape — exactly what `remake(prob; p = …)` hands
        # the RHS. Every equation depends on these only through const-tier slots.
        p2 = merge(p, (; var"M.A" = 2.0 * p.var"M.A", var"M.Tref" = 350.0))
        du2 = _ct_call(f!, u0, p2, 0.0)
        @test du2[vm["M.x"]] === _ct_k(p2) * u0[vm["M.x"]]
        @test du2[vm["M.y"]] === -_ct_k(p2) * u0[vm["M.y"]]
        @test du2[vm["M.x"]] != du1[vm["M.x"]]

        # ...and back again. A stamp that only ever moved forward would fail here.
        du3 = _ct_call(f!, u0, p, 0.0)
        @test du3 == du1

        # A SEPARATELY CONSTRUCTED NamedTuple with the same values. `===` on an
        # `isbits` immutable is a BITWISE compare, not an object-identity compare, so
        # this is egal to `p` and the tier skips the refill — which is exactly right,
        # and is why the stamp may use `===` at all: same bits ⇒ same parameter values
        # ⇒ same const slots. (Egal is strictly finer than `==`: it separates `0.0`
        # from `-0.0` and never merges two `p`s whose const slots could differ.)
        pdup = NamedTuple{keys(p)}(Tuple(collect(values(p))))
        @test pdup === p
        @test _ct_call(f!, u0, pdup, 0.0) == du1
    end

    # ----------------------------------------------------------------
    # (3b) A `p` that is not `isbits` — a plain parameter `Vector` — is stamped by
    # CONTENT (a deep copy compared element by element), so a steady call skips the
    # refill like a NamedTuple does, and an IN-PLACE change of one element (which an
    # identity compare could not see) refills.
    # ----------------------------------------------------------------
    @testset "a vector `p` is stamped by content, in-place changes included" begin
        f!, u0, p, _ts, vm, _rep = ESM.Internal.build(_ct_arrhenius())
        pm = ESM.param_map(p)
        pv = zeros(length(pm))
        for (k, i) in pm
            pv[i] = getfield(p, Symbol(k))
        end
        du1 = _ct_call(f!, u0, pv, 0.0)
        @test du1 == _ct_call(f!, u0, p, 0.0)
        pv[pm["M.A"]] *= 2.0                       # same object, new value
        du2 = _ct_call(f!, u0, pv, 0.0)
        @test du2[vm["M.x"]] === _ct_k(merge(p, (; var"M.A" = 2.0 * p.var"M.A"))) * u0[vm["M.x"]]
        pv[pm["M.A"]] /= 2.0
        @test _ct_call(f!, u0, pv, 0.0) == du1
        if VERSION >= v"1.12"
            du = similar(u0)
            @test rhs_alloc_bytes(f!, du, u0, pv, 0.0) == 0
        end
    end

    @testset "parameter stamps: egal for isbits, content for arrays" begin
        nt = (; a = 1.0, b = -0.0)
        @test ESM._pstamp(nt) === nt
        @test ESM._pstamp_same(ESM._pstamp(nt), (; a = 1.0, b = -0.0))
        @test !ESM._pstamp_same(ESM._pstamp(nt), (; a = 1.0, b = 0.0))
        v = [1.0, NaN, 3.0]
        s = ESM._pstamp(v)
        @test s !== v && ESM._pstamp_same(s, v)
        v[3] = 4.0
        @test !ESM._pstamp_same(s, v)
        mixed = (; k = 2.0, arr = [1.0, 2.0])
        sm = ESM._pstamp(mixed)
        @test ESM._pstamp_same(sm, mixed)
        mixed.arr[1] = 9.0
        @test !ESM._pstamp_same(sm, mixed)
        # A `p` it cannot compare safely is refused, not refilled every call.
        refused(x) = try
            ESM._pstamp(x); false
        catch e
            e isa ESM.TreeWalkError && e.code == "E_TREEWALK_PARAM_UNSTAMPABLE"
        end
        @test refused(Dict("k" => 1.0))
        @test refused((; k = 1.0, name = "a"))
        @test refused(zeros(ESM._PSTAMP_MAX_ELEMS + 1))
        @test ESM._pstamp_same(
            ESM._pstamp(zeros(ESM._PSTAMP_MAX_ELEMS)),
            zeros(ESM._PSTAMP_MAX_ELEMS)
        )
    end

    # ----------------------------------------------------------------
    # (4) THE BUFFER-STALENESS KILLER. `_CSECache` holds TWO buffers (`f64`, and the
    # lazily created `alt` for a non-Float64 value type), so the validity stamp must be
    # PER BUFFER. Alternate Float64 and Dual calls, repeatedly, in BOTH orders: a
    # single shared stamp would let a Float64 call's "p unchanged" mark the `undef`
    # Dual buffer valid (garbage), or vice versa.
    # ----------------------------------------------------------------
    @testset "alternating Float64 and Dual calls, both orders" begin
        for float_first in (true, false)
            f!, u0, p, _ts, vm, _rep = ESM.Internal.build(_ct_arrhenius())
            k = _ct_k(p)
            pd = _ct_dualp(p)
            D1 = ForwardDiff.Dual{Nothing, Float64, 1}
            kd = _ct_k(pd)

            float_first || _ct_call(f!, u0, pd, 0.0, D1)   # Dual buffer created first

            for _ in 1:3
                duf = _ct_call(f!, u0, p, 0.0)
                @test duf[vm["M.x"]] === k * u0[vm["M.x"]]
                @test duf[vm["M.y"]] === -k * u0[vm["M.y"]]

                dud = _ct_call(f!, u0, pd, 0.0, D1)
                # Primal AND partials — a garbage/stale const slot in the Dual buffer
                # shows up in one or the other.
                @test ForwardDiff.value(dud[vm["M.x"]]) ≈ ForwardDiff.value(kd * u0[vm["M.x"]])
                @test ForwardDiff.partials(dud[vm["M.x"]], 1) ≈
                    ForwardDiff.partials(kd * u0[vm["M.x"]], 1)
                @test ForwardDiff.partials(dud[vm["M.y"]], 1) ≈
                    ForwardDiff.partials(-kd * u0[vm["M.y"]], 1)
                @test all(isfinite ∘ ForwardDiff.value, dud)
                @test any(!iszero, ForwardDiff.partials.(dud, 1))
            end
        end
    end

    # ----------------------------------------------------------------
    # (6) TRAP, HALF ONE — `_NK_PARAM_GATHER`. A live forcing buffer is refreshed IN
    # PLACE between calls while `p` never moves, so a `p`-keyed stamp cannot see it
    # change: a slot reading one must NEVER be const. Since B3 it is TIME-cadence —
    # memoized on `(p, t, forcing epoch)`, so an in-place refresh is seen through the
    # epoch bump (a write announced with `notify_forcing_refresh!`, or a
    # `materialize!`) or at any new `t`, while `p` alone can never validate it.
    # The model carries BOTH a param-only chain (const) and a gather chain (time),
    # so "all dynamic" cannot pass this vacuously.
    #   D(x) = sin(F[1]*k) + cos(F[1]*k) ;  D(y) = F[1]*k ;  D(z) = exp(k*m) + 2*exp(k*m)
    # ----------------------------------------------------------------
    @testset "a slot reading a live forcing buffer is TIME-cadence, not const" begin
        vars = Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0),
            "y" => ModelVariable(UnknownVariable; default = 1.0),
            "z" => ModelVariable(UnknownVariable; default = 1.0),
            "k" => ModelVariable(ParameterVariable; default = 2.0),
            "m" => ModelVariable(ParameterVariable; default = 3.0),
        )
        km() = _cse_op("exp", _cse_op("*", _cse_v("k"), _cse_v("m")))   # → CONST
        fk() = _cse_op("*", _idx("F", _i(1)), _cse_v("k"))              # → TIME
        eqs = ESM.Equation[
            ESM.Equation(
                _cse_D("x"),
                _cse_op("+", _cse_op("sin", fk()), _cse_op("cos", fk()))
            ),
            ESM.Equation(_cse_D("y"), fk()),
            ESM.Equation(
                _cse_D("z"),
                _cse_op("+", km(), _cse_op("*", _cse_n(2.0), km()))
            ),
        ]
        buf = [5.0, 6.0]
        (f!, u0, p, _ts, vm, rep) = b = ESM.Internal.build(
            ESM.Model(vars, eqs);
            param_arrays = Dict("F" => buf)
        )

        # 3 slots: `k*m` and `exp(k*m)` are const; `F[1]*k` reads the live buffer.
        @test rep.stats.n_cse_slots == 3
        @test rep.stats.n_const_slots == 2
        @test rep.stats.n_time_slots == 1
        @test rep.stats.n_dynamic_slots == 0

        k, m = 2.0, 3.0
        du = _ct_call(f!, u0, p, 0.0)
        @test du[vm["M.y"]] === 5.0 * k
        @test du[vm["M.z"]] === exp(k * m) + 2.0 * exp(k * m)

        # THE ASSERTION, half A. Refresh the buffer in place and announce it to the
        # build (what a refresh callback given the build as its owner does).
        # `p` is unchanged and `t` is the SAME `t` as the last call — exactly when a
        # refresh callback fires — so a const classification of the gather slot (or a
        # stamp that ignored the epoch) would freeze `F[1]*k` at 10.0 forever.
        buf[1] = 42.0
        ESM.notify_forcing_refresh!(b)
        du = _ct_call(f!, u0, p, 0.0)
        @test du[vm["M.x"]] === sin(42.0 * k) + cos(42.0 * k)
        @test du[vm["M.y"]] === 42.0 * k
        @test du[vm["M.z"]] === exp(k * m) + 2.0 * exp(k * m)   # the const chain holds

        # Half B: a refresh is also seen WITHOUT a notify at any `t` the memo has
        # not stamped — the stamp is keyed on `t`, so moving `t` refills.
        buf[1] = 7.0
        du = _ct_call(f!, u0, p, 0.25)
        @test du[vm["M.y"]] === 7.0 * k
    end

    # ----------------------------------------------------------------
    # (6b) The forcing epoch is PER BUILD: a refresh announced to one build
    # invalidates that build's time tier (at the same `t`) and leaves a second
    # build alone.
    # ----------------------------------------------------------------
    @testset "a refresh invalidates only the build it is announced to" begin
        vars = Dict{String, ModelVariable}(
            "y" => ModelVariable(UnknownVariable; default = 1.0),
            "k" => ModelVariable(ParameterVariable; default = 2.0)
        )
        model = ESM.Model(
            vars, ESM.Equation[
                ESM.Equation(
                    _cse_D("y"),
                    _cse_op(
                        "+", _cse_op("*", _idx("F", _i(1)), _cse_v("k")),
                        _cse_op("*", _idx("F", _i(1)), _cse_v("k"))
                    )
                ),
            ]
        )
        bufA = [5.0, 6.0]
        bufB = [1.0, 2.0]
        (fA, uA, pA, _, vmA, dA) = bA = ESM.Internal.build(
            model;
            param_arrays = Dict("F" => bufA)
        )
        (fB, uB, pB, _, vmB, dB) = bB = ESM.Internal.build(
            model;
            param_arrays = Dict("F" => bufB)
        )
        @test dA.stats.n_time_slots >= 1
        eA = fA.state.scalars.cse_cache.epoch
        eB = fB.state.scalars.cse_cache.epoch
        @test eA !== eB
        @test _ct_call(fA, uA, pA, 0.5)[vmA["M.y"]] === 5.0 * 2.0 + 5.0 * 2.0
        _ct_call(fB, uB, pB, 0.5)
        a0, b0 = eA[], eB[]
        ESM._write_forcing!(bufA, "F", Dict("F" => [40.0, 6.0]))
        @test eA[] == a0                     # the write alone announces nothing
        ESM.notify_forcing_refresh!(bA)
        @test eA[] == a0 + 1
        @test eB[] == b0
        @test _ct_call(fA, uA, pA, 0.5)[vmA["M.y"]] === 40.0 * 2.0 + 40.0 * 2.0
        @test _ct_call(fB, uB, pB, 0.5)[vmB["M.y"]] === 1.0 * 2.0 + 1.0 * 2.0
        ESM.notify_forcing_refresh!(bB)
        @test eB[] == b0 + 1 && eA[] == a0 + 1
    end

    # ----------------------------------------------------------------
    # (7) TRAP, HALF TWO — `_NK_CACHED`. A cache ref carries NO leaf of its own, so a
    # def whose only child is one looks state-free to a naive leaf scan. Here
    #   slot 1 = a+b            (states → DYNAMIC)
    #   slot 2 = sin(cache[1])  (leaf-clean! but reads a DYNAMIC slot ⇒ DYNAMIC)
    # A naive classifier reports `n_const_slots == 1` and then freezes `sin(a+b)` at
    # its first-call value: `f!` keeps returning the u₀ answer for every later `u`.
    #   D(a) = sin(a+b) + cos(sin(a+b)) ;  D(b) = 2*sin(a+b)
    # ----------------------------------------------------------------
    @testset "a def reading a DYNAMIC slot through a cache ref is DYNAMIC" begin
        vars = Dict{String, ModelVariable}(
            "a" => ModelVariable(UnknownVariable; default = 0.3),
            "b" => ModelVariable(UnknownVariable; default = 0.5),
        )
        S() = _cse_op("+", _cse_v("a"), _cse_v("b"))
        Q() = _cse_op("sin", S())
        eqs = ESM.Equation[
            ESM.Equation(_cse_D("a"), _cse_op("+", Q(), _cse_op("cos", Q()))),
            ESM.Equation(_cse_D("b"), _cse_op("*", _cse_n(2.0), Q())),
        ]
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(ESM.Model(vars, eqs))

        # The classification itself: BOTH slots dynamic. The naive scan says 1 const.
        @test rep.stats.n_cse_slots == 2
        @test rep.stats.n_const_slots == 0
        @test rep.stats.n_dynamic_slots == 2

        # And the values, which is what the misclassification would actually corrupt.
        ia, ib = vm["M.a"], vm["M.b"]
        for u in ([0.3, 0.5], [1.1, -0.4], [-2.0, 0.25])
            uu = zeros(2); uu[ia] = u[1]; uu[ib] = u[2]
            s = uu[ia] + uu[ib]
            du = _ct_call(f!, uu, p, 0.0)
            @test du[ia] === sin(s) + cos(sin(s))
            @test du[ib] === 2.0 * sin(s)
        end
    end

    # ----------------------------------------------------------------
    # (7b) The same trap one level down: a state array read inside a
    # contraction loop is a gather at a subscript computed from the loop
    # counters, so its only children are those counters. A scalar observed
    # that sums an observed array times a state array (a product document's
    # cotangent of a scalar observed, as EarthSciASTDiff writes it) is such a
    # loop; read as CONST it froze at its first value while the state moved.
    # ----------------------------------------------------------------
    @testset "a contraction over a state array is DYNAMIC" begin
        idx = Any["i", "j", "k"]
        rng = Dict("i" => [1, 6], "j" => [1, 4], "k" => [1, 5])
        reg = Any[[1, 6], [1, 4], [1, 5]]
        ix(v) = Dict("op" => "index", "args" => Any[v, idx...])
        total(e) = Dict("op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => rng, "expr" => e)
        zeros3 = Dict("op" => "makearray", "args" => Any[], "regions" => Any[reg], "values" => Any[0.0])
        cells = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => idx, "ranges" => rng,
            "expr" => Dict("op" => "*", "args" => Any["k", ix("x"), ix("x")])
        )
        doc = Dict(
            "esm" => "1.1.0", "metadata" => Dict("name" => "StateContraction"),
            "index_sets" => Dict(
                "a" => Dict("kind" => "interval", "size" => 6),
                "b" => Dict("kind" => "interval", "size" => 4),
                "c" => Dict("kind" => "interval", "size" => 5)
            ),
            "models" => Dict(
                "M" => Dict(
                    "variables" => Dict(
                        "x" => Dict("type" => "unknown", "shape" => ["a", "b", "c"], "default" => 1.0),
                        "lam" => Dict("type" => "unknown", "shape" => ["a", "b", "c"], "default" => 0.0),
                        "k" => Dict("type" => "parameter", "default" => 2.0),
                        "J" => Dict("type" => "unknown", "shape" => ["a", "b", "c"]),
                        "vb" => Dict("type" => "unknown"),
                        "out" => Dict("type" => "unknown", "default" => 0.0)
                    ),
                    "equations" => Any[
                        Dict("lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"), "rhs" => zeros3),
                        Dict("lhs" => Dict("op" => "D", "args" => ["lam"], "wrt" => "t"), "rhs" => zeros3),
                        Dict(
                            "lhs" => "J",
                            "rhs" => Dict("op" => "makearray", "args" => Any[], "regions" => Any[reg, reg], "values" => Any[0.0, cells])
                        ),
                        Dict(
                            "lhs" => "vb",
                            "rhs" => Dict(
                                "op" => "+", "args" => Any[
                                    total(Dict("op" => "*", "args" => Any[Dict("op" => "-", "args" => Any[ix("J")]), ix("lam")])),
                                    total(Dict("op" => "*", "args" => Any[ix("J"), ix("lam")])),
                                    total(Dict("op" => "*", "args" => Any[ix("J"), ix("x")])),
                                ]
                            )
                        ),
                        Dict("lhs" => Dict("op" => "D", "args" => ["out"], "wrt" => "t"), "rhs" => Dict("op" => "*", "args" => Any["t", "vb"])),
                    ]
                )
            )
        )
        flat = ESM.flatten(ESM.load_string(JSON3.write(doc)))
        build() = ESM.esm_problem(flat, (0.0, 1.0); compiler = :native)
        prob = build()
        n = length(prob.u0)
        u1 = collect(1.0:n)
        u2 = 1.7 .* u1 .+ 0.3
        _ct_call(prob.f!, u1, prob.p, 0.5)
        # A second call at another state, against a problem that never saw the first.
        @test _ct_call(prob.f!, u2, prob.p, 0.5) == _ct_call(build().f!, u2, prob.p, 0.5)
    end

    # ----------------------------------------------------------------
    # (8) The const tier must not cost the Float64 hot path its zero-allocation
    # property. The stamp lives in an `Any` field, so ASSIGNING it boxes — but that
    # happens only when `p` CHANGES, never on the repeated same-`p` calls an
    # integrator makes. Reading it back and comparing with `===` must not box.
    # ----------------------------------------------------------------
    @testset "zero-allocation `f!` on repeated same-`p` calls" begin
        f!, u0, p, _ts, _vm, rep = ESM.Internal.build(_ct_arrhenius())
        @test rep.stats.n_const_slots == 5
        du = similar(u0)
        @test rhs_alloc_bytes(f!, du, u0, p, 0.0) == 0
    end

    # ----------------------------------------------------------------
    # (9) The `:native` `f!` ≡ the `:interpreter` `f!` (const_tier.jl): the same
    # emitter with every slot classified dynamic, so it refills the whole prelude
    # on every call and skips nothing. Bit-for-bit, across a `p` change and
    # repeated calls. (`tree_walk_untiered_test.jl` pins the interpreter's own
    # prelude — that every slot really is classified dynamic — which is what
    # makes it usable as an oracle here.)
    # ----------------------------------------------------------------
    @testset "`form=:inplace` (tiered) agrees bit-for-bit with the interpreter" begin
        fi, u0, p, _ts, _vm, di = ESM.Internal.build(_ct_arrhenius(); form = :inplace)
        fu, _u0, _p, _ts2, _vm2, dun = ESM.Internal.build(
            _ct_arrhenius();
            form = :inplace, compiler = :interpreter
        )

        # The classification is a property of the PRELUDE; the compiler only
        # changes which tier each slot is ROUTED to, and the interpreter routes
        # them all to dynamic.
        @test di.stats.n_const_slots == 5 && di.stats.n_dynamic_slots == 0
        @test dun.stats.n_const_slots == 0 && dun.stats.n_time_slots == 0
        @test dun.stats.n_dynamic_slots == 5
        @test di.stats.n_cse_slots == dun.stats.n_cse_slots

        p2 = merge(p, (; var"M.A" = 7.0 * p.var"M.A", var"M.R" = 8.0))
        for (u, pp) in ((u0, p), (u0, p2), ([0.4, -1.3], p), (u0, p), ([2.0, 2.0], p2))
            @test _ct_call(fi, u, pp, 0.0) == _ct_call(fu, u, pp, 0.0)
        end
    end
end
