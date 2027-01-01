# DAG walks are linear in distinct nodes, not in root-to-leaf paths.
#
# `_resolve_observed` (tree_walk/build_classify.jl) inlines observed-into-observed
# with IDENTITY-PRESERVING substitution (`_sub_preserving`), so resolved
# bodies are compact DAGs: O(n) distinct nodes for a depth-n chain, but
# exponentially many root-to-leaf PATHS when each level references its
# predecessor more than once. A name scan over PATHS of the resolved depth-32
# doubling chain (o_k = o_{k-1} + o_{k-1}) would make ~2^31 node visits.
# `foreach_subexpr_once` (expression.jl) memoizes on `OpExpr` identity so the
# walk is O(distinct nodes + edges). These tests pin BOTH properties:
# memoization must not change the collected name set, and the trigger must
# complete instantly (asserted with a wall-clock bound generous enough that
# machine load can never flake it while an exponential regression still trips
# it).

using Test
using EarthSciAST

include("testutils.jl")  # _n/_v/_op builder quartet + _D

const ESM = EarthSciAST

# The doubling observed chain: o1 = x + x; o_k = o_{k-1} + o_{k-1}.
function _doubling_chain(depth::Int)
    obs = Dict{String, ESM.ASTExpr}("o1" => _op("+", _v("x"), _v("x")))
    for k in 2:depth
        obs["o$k"] = _op("+", _v("o$(k - 1)"), _v("o$(k - 1)"))
    end
    return obs
end

# An IN-MEMORY doubling DAG over `leaf`: depth levels of `n = n + n` where BOTH
# args are the SAME object — O(depth) distinct nodes, 2^depth root-to-leaf
# paths. This is the compact-sharing shape `_sub_preserving` / template
# lowering produce; any per-path walk detonates on it.
function _doubling_dag(leaf::ESM.ASTExpr, depth::Int)
    e = leaf
    for _ in 1:depth
        e = _op("+", e, e)
    end
    return e
end

# The elementwise ARRAY-observed trigger: a spatial state psi[c] with
# an elementwise array observed a = psi + psi and a second array observed b
# whose RAW body is a depth-`depth` doubling DAG over `a`. Both fold via
# `_fold_elementwise_array_observeds`, so D(psi) = b drives the fold's
# `free_variables` dependency scan and its `substitute` — and every downstream
# build stage after the fold — over a DAG with 2^depth paths.
# b = 2^depth · a = 2^(depth+1) · psi, so the RHS value is exactly checkable.
function _elemwise_array_chain_model(depth::Int)
    vars = Dict{String, ModelVariable}(
        "psi" => ModelVariable(UnknownVariable; shape = ["c"]),
        "a" => ModelVariable(UnknownVariable; shape = ["c"]),
        "b" => ModelVariable(UnknownVariable; shape = ["c"]),
    )
    eqs = ESM.Equation[
        ESM.Equation(_v("a"), _op("+", _v("psi"), _v("psi"))),
        ESM.Equation(_v("b"), _doubling_dag(_v("a"), depth)),
        ESM.Equation(_D("psi"), _v("b")),
    ]
    return ESM.Model(vars, eqs)
end

const _CHAIN_INDEX_SETS = Dict("c" => ESM.IndexSet("interval"; size = 3))
const _CHAIN_ICS = Dict("M.psi[1]" => 1.0, "M.psi[2]" => 2.0, "M.psi[3]" => 3.0)

@testset "DAG-memoized subexpression walk" begin

    @testset "foreach_subexpr_once semantics on a shared DAG" begin
        # One shared OpExpr referenced twice; `z` is reachable ONLY through it.
        shared = _op("*", _v("y"), _v("z"))
        expr = _op("+", shared, shared, _v("x"))

        # The un-memoized walk visits `shared` once per PATH (2×); the
        # memoized walk enters it exactly once. Leaves under a shared node
        # are reached through it, so they dedupe with it.
        ops_plain = 0
        ESM.foreach_subexpr(e -> (e isa ESM.OpExpr && (ops_plain += 1); nothing), expr)
        @test ops_plain == 3   # `+` node, `shared` twice

        ops_once = 0
        leaves_once = 0
        ESM.foreach_subexpr_once(expr) do e
            e isa ESM.OpExpr ? (ops_once += 1) : (leaves_once += 1)
            nothing
        end
        @test ops_once == 2    # `+` node, `shared` once
        @test leaves_once == 3 # y, z (via the single `shared` entry), x

        # Memoization must not change RESULTS: the collected name set is
        # exactly right, including a name reachable only through the shared
        # subtree (`z`).
        @test ESM._referenced_var_names(expr) == Set(["x", "y", "z"])

        # `wrt` is still collected (parity with `free_variables`).
        @test ESM._referenced_var_names(_D("u")) == Set(["u", "t"])
    end

    @testset "depth-32 doubling chain through _resolve_observed" begin
        obs = _doubling_chain(32)
        resolved = Dict{String, ESM.ASTExpr}()
        t = @elapsed (resolved = ESM._resolve_observed(obs))
        @test t < 30   # a per-path walk is ~2^31 visits
        # Fully collapsed: every observed body bottoms out on the state alone.
        @test ESM._referenced_var_names(resolved["o32"]) == Set(["x"])
        @test ESM._referenced_var_names(resolved["o1"]) == Set(["x"])
    end

    @testset "shared dependencies resolve to the same AST across readers" begin
        obs = Dict{String, ESM.ASTExpr}(
            "a0" => _op("+", _v("x"), _n(2.0)),
            "b0" => _op("-", _v("x"), _n(1.0))
        )
        depth = 24
        for k in 1:depth
            obs["a$k"] = _op("+", _v("a$(k - 1)"), _v("b$(k - 1)"))
            obs["b$k"] = _op("-", _v("a$(k - 1)"), _v("b$(k - 1)"))
        end

        resolved = ESM._resolve_observed(obs)
        # Each of the two readers reuses the two final producers directly.
        # Substituting partial chains created separate copies of those producers.
        @test all(
            resolved["$name$k"].args[1] === resolved["a$(k - 1)"] &&
                resolved["$name$k"].args[2] === resolved["b$(k - 1)"]
                for k in 1:depth for name in ('a', 'b')
        )
        @test ESM._referenced_var_names(resolved["a$depth"]) == Set(["x"])
    end

    @testset "observed dependencies respect faq scope" begin
        producer = _op("*", _v("x"), _n(2.0))
        loop = _op(
            "faq";
            output_idx = Any["i"], ranges = Dict{String, Any}("i" => [1, 2]),
            expr_body = _op("+", _v("upstream"), _v("i"))
        )
        # The same name is an observed elsewhere, but the faq's read is local.
        # Treating it as an observed read would invent a cycle.
        obs = Dict{String, ESM.ASTExpr}("a" => loop, "i" => _v("a"), "upstream" => producer)
        resolved = ESM._resolve_observed(obs)
        @test resolved["i"] === resolved["a"]
        @test resolved["a"].expr_body.args[1] === producer
        @test resolved["a"].expr_body.args[2] === loop.expr_body.args[2]
    end

    @testset "a shared node is free if any path leaves its name unbound" begin
        shared = _op("+", _v("i"), _v("j"))
        fold(index) = _op(
            "faq"; output_idx = Any[], ranges = Dict{String, Any}(index => [1, 2]),
            expr_body = shared
        )
        folded_i = fold("i")
        folded_j = fold("j")
        obs = Dict{String, ESM.ASTExpr}("i" => _n(2.0), "j" => _n(3.0))
        @test ESM._observed_dependencies(_op("+", folded_i, fold("i")), obs) == ["j"]
        @test Set(ESM._observed_dependencies(_op("+", folded_i, folded_j), obs)) == Set(["i", "j"])
    end

    @testset "dotted reference scan reuses the scope of a repeated axis binder" begin
        integral(expr) = _op("integral", expr; int_var = "mesh.x", lower = _n(0), upper = _n(1))
        expr = _op("+", _v("mesh.x"), _v("source.k"))
        for _ in 1:16
            expr = _op("+", expr, integral(expr))
        end
        @test ESM._dotted_free_reads(expr) == Set(["mesh.x", "source.k"])
        bound = integral(expr)
        @test ESM._dotted_free_reads(bound) == Set(["source.k"])
        @test (@allocated ESM._dotted_free_reads(bound)) < 2^20

        # With the axis free at the root, each level enters the same bound scope.
        alloc(e) = @allocated ESM._dotted_free_reads(e)
        small = expr
        for _ in 1:48
            expr = _op("+", expr, integral(expr))
        end
        alloc(small)
        @test alloc(expr) < 8 * alloc(small)
    end

    @testset "dotted reference scan shares storage across distinct axis binders" begin
        function nested_integrals(depth)
            expr = _op("+", _v("mesh.x1"), _v("source.k"))
            for i in depth:-1:1
                expr = _op("integral", expr; int_var = "mesh.x$i", lower = _n(0), upper = _n(1))
            end
            return expr
        end
        alloc(e) = @allocated ESM._dotted_free_reads(e)
        small, large = nested_integrals(256), nested_integrals(1024)
        @test ESM._dotted_free_reads(small) == ESM._dotted_free_reads(large) == Set(["source.k"])
        alloc(small)
        @test alloc(large) < 8 * alloc(small)
    end

    @testset "sibling scope transitions do not compare enclosing binders" begin
        integral(expr, name) = _op("integral", expr; int_var = name, lower = _n(0), upper = _n(1))
        depth = 64
        expr = _op("+", (integral(_op("+", _v("mesh.inner"), _v("source.k$i")), "mesh.inner") for i in 1:depth)...)
        for i in depth:-1:1
            expr = integral(expr, "mesh.x$i")
        end
        comparisons = Ref(0)
        function count_match(scope, active)
            comparisons[] += 1
            return ESM._dotted_scope_matches(scope, active)
        end
        @test ESM._dotted_free_reads(expr, count_match) == Set("source.k$i" for i in 1:depth)
        @test comparisons[] == 0
    end

    @testset "wide expressions do not retain subtree name sets" begin
        body = _op("+", (_v("x$i") for i in 1:4096)...)
        for _ in 1:40
            body = _op("*", body, _n(2.0))
        end
        obs = Dict{String, ESM.ASTExpr}("wide" => body)
        @test ESM._resolve_observed(obs)["wide"] === body
        @test (@allocated ESM._resolve_observed(obs)) < 2^21
    end

    @testset "reverse-ordered alias chain is traversed once" begin
        names = ["a" * lpad(string(i), 4, '0') for i in 1:2048]
        deps = Dict(names[i] => [names[i + 1]] for i in 1:(length(names) - 1))
        deps[last(names)] = String[]
        visits = Ref(0)
        counted_names = ((visits[] += 1; name) for name in names)
        @test ESM._dependency_order(counted_names, deps; on_cycle = _ -> error("unexpected cycle")) == reverse(names)
        @test visits[] == length(names)

        terminal = _v("state")
        obs = Dict{String, ESM.ASTExpr}(name => _v(only(deps[name])) for name in names[1:(end - 1)])
        obs[last(names)] = terminal
        @test all(e -> e === terminal, values(ESM._resolve_observed(obs)))
    end

    @testset "depth-32 doubling chain through the build" begin
        # Same trigger driven through the full build path, including
        # `_split_observed_and_derivatives`. o32 = 2^32 · x,
        # so the RHS value is exactly checkable.
        depth = 32
        vars = Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 1.0)
        )
        eqs = ESM.Equation[ESM.Equation(_v("o1"), _op("+", _v("x"), _v("x")))]
        for k in 2:depth
            push!(
                eqs, ESM.Equation(
                    _v("o$k"),
                    _op("+", _v("o$(k - 1)"), _v("o$(k - 1)"))
                )
            )
        end
        for k in 1:depth
            vars["o$k"] = ModelVariable(UnknownVariable)
        end
        push!(eqs, ESM.Equation(_D("x"), _v("o$depth")))

        du_val = NaN
        t = @elapsed begin
            f!, u0, p, _tspan, var_map = EarthSciAST.Internal.build(ESM.Model(vars, eqs))
            du = similar(u0)
            f!(du, u0, p, 0.0)
            du_val = du[var_map["M.x"]]
        end
        @test t < 120  # generous: mostly first-call JIT
        @test du_val === 2.0^depth
    end

    # ================================================================
    # The other walks a shared DAG reaches.
    # ================================================================

    @testset "small-depth probe: the array trigger reaches the elementwise lift" begin
        # The regression below is only meaningful if the model actually routes
        # through `_fold_elementwise_array_observeds`, which stores both
        # definitions as the producers they denote.
        model = _elemwise_array_chain_model(3)
        eqs2, folded = ESM._fold_elementwise_array_observeds(model.equations, model)
        @test isempty(folded)
        lifted = [eq.lhs.name for eq in eqs2 if eq.lhs isa VarExpr && eq.rhs isa OpExpr && eq.rhs.op == "faq"]
        @test issetequal(lifted, ["a", "b"])
        f!, u0, p, _t, vmap = EarthSciAST.Internal.build(
            model;
            index_sets = _CHAIN_INDEX_SETS, initial_conditions = _CHAIN_ICS
        )
        # Folded observeds carry no ODE slots; values are exact powers of two.
        @test !any(k -> occursin(r"^M\.[ab]\[", k), keys(vmap))
        du = similar(u0)
        f!(du, u0, p, 0.0)
        for (i, ic) in zip(1:3, (1.0, 2.0, 3.0))
            @test du[vmap["M.psi[$i]"]] === 2.0^4 * ic
        end
    end

    @testset "_lower_broadcast is DAG-safe (the build-entry rewrite)" begin
        # `_lower_broadcast` runs over EVERY equation at the entry to
        # the build. `map_children` declines to REBUILD an
        # unchanged node — which keeps a shared DAG shared on the way OUT — but
        # a per-PATH walk would still re-enter a node reachable by 2^d paths
        # 2^d times even when nothing changes.
        #
        # An unconditional identity memo is not the answer either: it is slower
        # on trees with no sharing, which is what an ordinary model's equations are. The
        # walk runs un-memoized under a visit BUDGET and only re-runs memoized if
        # the budget is exhausted, so the two paths below are both live and must
        # agree.
        deep = _doubling_dag(_op("*", _v("x"), _v("y")), 34)
        t = @elapsed r = ESM._lower_broadcast(deep)
        @test t < 10                    # a per-path walk is 2^34 visits
        # No broadcast node anywhere ⇒ the rewrite is the identity, and
        # identity-preservation holds on BOTH paths (this one trips the budget).
        @test r === deep

        # A real lowering: correct on the fast path, which is what a small tree
        # takes. `broadcast(fn=F, args) ≡ F(args)`.
        bc = _op("broadcast", _v("a"), _v("b"); fn = "+")
        shared = _op("sin", bc)
        e = _op("-", shared, shared)
        low = ESM._lower_broadcast(e)
        @test low isa ESM.OpExpr
        inner = ((low::ESM.OpExpr).args[1]::ESM.OpExpr).args[1]
        @test (inner::ESM.OpExpr).op == "+"
        @test ESM._referenced_var_names(low) == Set(["a", "b"])

        # The two paths agree up to SHARING — the property that lets the build
        # take either one. `canonical_json` compares them as values.
        memoed = ESM._lower_broadcast_memoized(e, IdDict{ESM.OpExpr, ESM.ASTExpr}())
        @test ESM.canonical_json(memoed) == ESM.canonical_json(low)
        # ...and only the memoized path DEDUPES: one output node per input node,
        # which is what stops a shared DAG re-inflating into a 2^d-node tree.
        @test (memoed::ESM.OpExpr).args[1] === (memoed::ESM.OpExpr).args[2]

        # No memo leak across unrelated nodes: two structurally EQUAL but
        # distinct broadcast nodes must both lower (identity keys, not value
        # keys).
        b1 = _op("broadcast", _v("p"); fn = "sin")
        b2 = _op("broadcast", _v("p"); fn = "sin")
        for got in (
                ESM._lower_broadcast(_op("+", b1, b2)),
                ESM._lower_broadcast_memoized(
                    _op("+", b1, b2),
                    IdDict{ESM.OpExpr, ESM.ASTExpr}()
                ),
            )
            @test all(a -> (a::ESM.OpExpr).op == "sin", (got::ESM.OpExpr).args)
        end

        # A bogus `fn` is a BUILD error on both paths, not a silent pass.
        bad = _op("+", _op("broadcast", _v("z"); fn = "no_such_op"), _n(1.0))
        @test_throws ESM.TreeWalkError ESM._lower_broadcast(bad)
        @test_throws ESM.TreeWalkError ESM._lower_broadcast_memoized(
            bad, IdDict{ESM.OpExpr, ESM.ASTExpr}()
        )
    end

    @testset "_hoist_operand_walk is DAG-safe (the filtered-operand lift)" begin
        # The build lifts a filtered array aggregate reached through elementwise
        # arithmetic to its own observed, walking EVERY plain equation's body.
        # Per-path, that walk alone would take the depth-32 array chain above
        # past its bound. The leaf here is such an operand, so the lift fires and
        # the rewrite must keep the DAG shared on the way out.
        scan = ESM.OpExpr(
            "faq", ESM.ASTExpr[]; output_idx = Any["k"],
            ranges = Dict{String, Any}(
                "k" => ESM.IndexSetRef("lev"),
                "j" => ESM.IndexSetRef("lev")
            ),
            expr_body = _op("index", _v("u"), _v("j")), reduce = "+",
            filter = _op("<", _v("j"), _v("k"))
        )
        vars = Dict{String, ModelVariable}(
            "u" => ModelVariable(UnknownVariable; shape = ["lev"]),
            "F" => ModelVariable(UnknownVariable; shape = ["lev"])
        )
        model = ESM.Model(
            vars, ESM.Equation[
                ESM.Equation(_v("F"), _doubling_dag(_op("*", _n(0.5), scan), 34)),
            ]
        )
        isets = Dict("lev" => ESM.IndexSet("interval"; size = 3))
        t = @elapsed m, _isets, owner = ESM._hoist_nested_reductions(model, isets)
        @test t < 10                    # a per-path walk is 2^34 visits
        @test length(m.equations) == 2  # one lift, shared by every path
        @test collect(values(owner)) == ["F"]
        rhs = m.equations[1].rhs::ESM.OpExpr
        @test rhs.args[1] === rhs.args[2]
        @test m.equations[2].rhs === scan

        @testset "indexed reads preserve sharing and reuse the whole-array lift" begin
            vars["G"] = ModelVariable(UnknownVariable; shape = ["lev"])
            indexed = ESM.OpExpr(
                "faq", ESM.ASTExpr[]; output_idx = Any["i"],
                ranges = Dict{String, Any}("i" => ESM.IndexSetRef("lev")),
                expr_body = _doubling_dag(_op("index", scan, _v("i")), 8)
            )
            mixed = ESM.Model(vars, [model.equations[1], ESM.Equation(_v("G"), indexed)])
            lowered, _, _ = ESM._hoist_nested_reductions(mixed, isets)
            @test length(lowered.equations) == 3
            node = lowered.equations[2].rhs.expr_body
            for _ in 1:8
                @test node.args[1] === node.args[2]
                node = node.args[1]
            end
            @test node.op == "index"
            @test node.args[1] === lowered.equations[3].lhs
        end
    end

    @testset "_count_obs_refs! path-multiplicity DP on a shared DAG" begin
        names = Set(["g"])
        # A depth-20 doubling DAG: totals must equal the PER-PATH enumeration
        # (2^20 occurrences of `g`), not the distinct-node count — the demotion
        # rule's semantics — while completing in O(depth).
        deep = _doubling_dag(_v("g"), 20)
        tot = Dict{String, Int}(); unc = Dict{String, Int}()
        t = @elapsed ESM._count_obs_refs!(deep, names, tot, unc)
        @test t < 10
        @test tot["g"] == 2^20
        @test unc["g"] == 2^20
        # A guard above the shared DAG forwards NO unconditional multiplicity.
        guarded = _op("ifelse", _v("c"), deep, _n(0.0))
        tot2 = Dict{String, Int}(); unc2 = Dict{String, Int}()
        ESM._count_obs_refs!(guarded, names, tot2, unc2)
        @test tot2["g"] == 2^20
        @test get(unc2, "g", 0) == 0
        # Small-tree reference values (identical to the old per-path recursion):
        # g*g contributes (2 tot, 2 unc); ifelse(q, g, g) contributes (2 tot,
        # 0 unc — both branches are lazy).
        small = _op(
            "+", _op("*", _v("g"), _v("g")),
            _op("ifelse", _v("q"), _v("g"), _v("g"))
        )
        tot3 = Dict{String, Int}(); unc3 = Dict{String, Int}()
        ESM._count_obs_refs!(small, names, tot3, unc3)
        @test tot3["g"] == 4
        @test unc3["g"] == 2
        # Barrier ops (index/aggregate/makearray) tally DISTINCT names once per
        # PATH to the barrier: a shared gather reached twice contributes 2.
        gat = _op("index", _v("arr"), _op("+", _v("g"), _v("g")))
        both = _op("+", gat, gat)
        tot4 = Dict{String, Int}(); unc4 = Dict{String, Int}()
        ESM._count_obs_refs!(both, names, tot4, unc4)
        @test tot4["g"] == 2
        @test get(unc4, "g", 0) == 0
    end

    @testset "observed-slot demotion decisions unchanged on a shared-subtree fixture" begin
        # `g`'s only references sit under a lazy guard, reached through ONE
        # shared subtree object — guard-only ⇒ demoted (inlined), exactly as
        # the per-path counter decided (tree_walk_observed_slots_test is the
        # broader pin; this one drives the SHARED shape specifically).
        S = _op("+", _v("g"), _v("g"))     # one object, shared below
        vars = Dict{String, ModelVariable}(
            "x" => ModelVariable(UnknownVariable; default = 0.5),
            "k" => ModelVariable(ParameterVariable; default = 2.0),
            "g" => ModelVariable(UnknownVariable),
        )
        eqs = ESM.Equation[
            ESM.Equation(_v("g"), _op("*", _v("x"), _v("k"))),
            ESM.Equation(
                _D("x"),
                _op("ifelse", _op(">", _v("x"), _n(0.0)), S, _n(0.0))
            ),
        ]
        f!, u0, p, _ts, vm, rep = ESM.Internal.build(ESM.Model(vars, eqs))
        @test rep.stats.n_obs_slots == 0     # guard-only → demoted
        @test rep.stats.n_obs_inlined == 1
        du = similar(u0)
        f!(du, u0, p, 0.0)
        @test du[vm["M.x"]] === 2 * (0.5 * 2.0)

        # One additional UNCONDITIONAL reader through the SAME shared subtree
        # flips it to a slot (unconditional multiplicity ≥ 1).
        vars2 = copy(vars)
        vars2["y"] = ModelVariable(UnknownVariable; default = 1.0)
        eqs2 = ESM.Equation[
            ESM.Equation(_v("g"), _op("*", _v("x"), _v("k"))),
            ESM.Equation(
                _D("x"),
                _op("ifelse", _op(">", _v("x"), _n(0.0)), S, _n(0.0))
            ),
            ESM.Equation(_D("y"), S),
        ]
        f2!, u02, p2, _ts2, vm2, rep2 = ESM.Internal.build(ESM.Model(vars2, eqs2))
        @test rep2.stats.n_obs_slots == 1
        @test rep2.stats.n_obs_inlined == 0
        du2 = similar(u02)
        f2!(du2, u02, p2, 0.0)
        @test du2[vm2["M.x"]] === 2 * (0.5 * 2.0)
        @test du2[vm2["M.y"]] === 2 * (0.5 * 2.0)
    end

    @testset "_obs_structural_refs! (node, mode) memo keeps structural hits" begin
        names = Set(["o"])
        # `shared` is reached FIRST in an EXPRESSION position (spine mode — its
        # `o` is not a structural hit) and THEN as a gather SUBSCRIPT
        # (mark-all mode — every reference below is a hit). A node-identity-only
        # memo would skip the second visit and drop the hit; the (node, mode)
        # bits must re-enter it.
        shared = _op("+", _v("o"), _n(1.0))
        e = _op("*", _op("sin", shared), _op("index", _v("arr"), shared))
        hits = Set{String}()
        ESM._obs_structural_refs!(e, names, hits)
        @test hits == Set(["o"])
        # No false positives: a purely-expression-position reference stays clean.
        hits0 = Set{String}()
        ESM._obs_structural_refs!(_op("sin", shared), names, hits0)
        @test isempty(hits0)
        # And the walk is DAG-safe: a doubling spine over a structural hit.
        deep = _doubling_dag(_op("index", _v("arr"), _v("o")), 30)
        hits2 = Set{String}()
        t = @elapsed ESM._obs_structural_refs!(deep, names, hits2)
        @test t < 10
        @test hits2 == Set(["o"])
    end

    @testset "predicate walks are DAG-safe (miss case is the trigger)" begin
        # `_refs_idxset`: the NO-HIT scan must visit each node once.
        deep = _doubling_dag(_v("i"), 30)
        t = @elapsed r = ESM._refs_idxset(deep, Set{String}(["nope"]), IdDict{ESM.OpExpr, Bool}())
        @test t < 10
        @test !r
        @test ESM._refs_idxset(deep, Set{String}(["i"]), IdDict{ESM.OpExpr, Bool}())
        # `_has_param_indexed_gather`: same, over a shared gather chain.
        gath = _doubling_dag(_op("index", _v("F"), _op("+", _v("p0"), _i(1))), 30)
        t2 = @elapsed g = ESM._has_param_indexed_gather(gath, Set{String}(["q"]))
        @test t2 < 10
        @test !g
        @test ESM._has_param_indexed_gather(gath, Set{String}(["p0"]))
    end

    @testset "free_variables is DAG-safe and binder-correct" begin
        deep = _doubling_dag(_op("-", _v("x"), _v("y")), 30)
        t = @elapsed fv = ESM.free_variables(deep)
        @test t < 10
        @test fv == Set(["x", "y"])
        # Binder subtraction happens at the binder node: a loop index is bound
        # away, an outer name stays free.
        agg = _op(
            "faq"; output_idx = Any["i"],
            expr_body = _op("+", _v("i"), _v("z")),
            ranges = Dict("i" => [1, 3])
        )
        @test ESM.free_variables(agg) == Set(["z"])
    end

    @testset "_substitute_shared ≡ substitute up to sharing" begin
        shared = _op("+", _v("o"), _n(1.0))
        e = _op("*", shared, shared)
        b = Dict{String, ESM.ASTExpr}("o" => _op("neg", _v("x")))
        r1 = ESM.substitute(e, b)
        r2 = ESM._substitute_shared(e, b)
        @test ESM.canonical_json(r1) == ESM.canonical_json(r2)
        @test r2 isa ESM.OpExpr
        @test r2.args[1] === r2.args[2]   # sharing preserved, not re-inflated
        # No-hit substitution is fully identity-preserving.
        @test ESM._substitute_shared(e, Dict{String, ESM.ASTExpr}("zz" => _n(1.0))) === e
    end
end

# `_to_ordered` (json_walk.jl) memoizes a JSON3 view by its own `inds`
# container, not by the view: the view's identity hash reads the whole parsed
# text, so a caller normalizing a document one child at a time (template
# declarations, `_collect_own_templates`) paid the whole document per child.
@testset "_to_ordered: a JSON3 child costs its own size, not the document's" begin
    child = """{"params": ["a", "b"], "body": {"op": "+", "args": ["a", "b"]}}"""
    small = ESM.JSON3.read("""{"t": $child}""")
    big = ESM.JSON3.read("""{"pad": "$(repeat("x", 8_000_000))", "t": $child}""")
    conv(doc) = ESM._to_ordered(doc["t"])
    @test conv(big) == conv(small)
    t_small = minimum(@elapsed(conv(small)) for _ in 1:20)
    t_big = minimum(@elapsed(conv(big)) for _ in 1:20)
    # Hashing the 8 MB text costs milliseconds; the child costs microseconds.
    @test t_big < 100 * t_small + 1.0e-4
    # A native node holding one view twice still normalizes it once.
    v = big["t"]
    out = ESM._to_ordered(Dict{String, Any}("a" => v, "b" => v))
    @test out["a"] === out["b"]
    # Two views of the same text are two instances, and stay two copies.
    out2 = ESM._to_ordered(Any[big["t"], big["t"]])
    @test out2[1] == out2[2] && out2[1] !== out2[2]
end

# `_NodeIdMap` (node.jl) files a `_Node` under its `children` vector and
# chains the nodes that share one, telling them apart by `===`. Builders give
# every node its own vector, so a chain is normally one long; these build the
# shared case by hand.
@testset "_NodeIdMap: nodes sharing one children vector stay distinct keys" begin
    kid = ESM._mknode(kind = ESM._NK_LITERAL, literal = 1.0)
    shared = ESM._Node[kid]
    a = ESM._Node(ESM._NK_OP, :+, 0.0, 0, Symbol(""), nothing, shared)
    b = ESM._Node(ESM._NK_OP, :+, 0.0, 0, Symbol(""), :other, shared)
    c = ESM._Node(ESM._NK_OP, :*, 0.0, 0, Symbol(""), nothing, shared)
    @test ESM._node_bucket(a) == ESM._node_bucket(b) == ESM._node_bucket(c)
    m = ESM._NodeIdMap{Int}()
    m[a] = 1
    m[b] = 2
    @test length(m) == 2
    @test m[a] == 1 && m[b] == 2
    @test !haskey(m, c) && get(m, c, -1) == -1
    @test_throws KeyError m[c]
    m[c] = 3
    m[a] = 10                           # overwrite in the middle of the chain
    @test length(m) == 3
    @test (m[a], m[b], m[c]) == (10, 2, 3)
    # A `===` copy (same fields, same vector) is the same key.
    a2 = ESM._Node(ESM._NK_OP, :+, 0.0, 0, Symbol(""), nothing, shared)
    @test m[a2] == 10
    # Leaves sharing one empty vector still spread by their own fields, and
    # `===` leaves still meet.
    nokids = ESM._Node[]
    l1 = ESM._Node(ESM._NK_STATE, Symbol(""), 0.0, 1, Symbol(""), nothing, nokids)
    l2 = ESM._Node(ESM._NK_STATE, Symbol(""), 0.0, 2, Symbol(""), nothing, nokids)
    l3 = ESM._Node(ESM._NK_LITERAL, Symbol(""), 2.0, 0, Symbol(""), nothing, nokids)
    @test ESM._node_bucket(l1) != ESM._node_bucket(l2)
    @test ESM._node_bucket(l1) != ESM._node_bucket(l3)
    l1b = ESM._Node(ESM._NK_STATE, Symbol(""), 0.0, 1, Symbol(""), nothing, nokids)
    @test ESM._node_bucket(l1) == ESM._node_bucket(l1b)
    leaves = ESM._NodeIdMap{Nothing}()
    leaves[l1] = nothing; leaves[l2] = nothing; leaves[l3] = nothing
    @test length(leaves) == 3 && haskey(leaves, l1b)
end

# `_SeenSet` (stencil.jl): a restart forgets every node without emptying the
# table, and a nested set is one per depth, restarted on each hand-out.
@testset "_SeenSet: restart and nested sets" begin
    x = _op("+", _v("i"), _v("j"))
    y = _op("*", _v("i"), _v("i"))
    s = ESM._SeenSet()
    @test !ESM._seen_visit!(s, x)
    @test ESM._seen_visit!(s, x)
    @test !ESM._seen_visit!(s, y)
    ESM._seen_restart!(s)
    @test !ESM._seen_visit!(s, x)      # visited before the restart only
    @test ESM._seen_visit!(s, x)
    @test length(s.d) == 2              # the table kept its entries
    n1 = ESM._seen_nested!(s)
    @test n1 !== s
    @test !ESM._seen_visit!(n1, x)      # a nested walk sees nothing of the outer
    @test ESM._seen_visit!(s, x)        # nor the outer of the nested
    n2 = ESM._seen_nested!(s)
    @test n2 === n1                     # one set per depth, reused
    @test !ESM._seen_visit!(n2, x)      # and restarted on each hand-out
    @test ESM._seen_nested!(n2) !== n2  # the next depth down is its own
end
