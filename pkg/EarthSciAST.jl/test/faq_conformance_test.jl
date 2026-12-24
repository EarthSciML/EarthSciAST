# Cross-binding conformance tests for the M1 semiring / index-set worked
# examples and the M2 value-equality join.on worked examples.
#
# Loads the shared fixtures under tests/valid/faq/ that carry inline
# `tests` blocks and evaluates each through the build. Julia, Rust, and
# Python all check the SAME inline expected values baked into these shared
# fixtures, so agreement here is the cross-binding semiring-equivalence proof.
# (The M2 many-to-many fixtures are Julia/Python only — the data-derived
# value-equality engine is M3 in the dense Rust evaluator, which sees only the
# degenerate positional join; see the per-testset comments below.)
#
# Each fixture is a constant-RHS contraction from zero initial conditions, so
# the derivative du = f!(u0) the evaluator returns IS the trajectory value at
# t=1 (y(1) = rate·1 = rate). We therefore assert on du directly — exact, and
# no ODE integrator dependency — and the asserted numbers mirror the fixtures'
# inline `tests[].assertions[].expected` (which Rust/Python check via simulate).
#
# RFC: docs/content/rfcs/semiring-faq-unified-ir.md §5.1 / §5.2 / §5.3 / §5.7 / §7.1 / §7.2.

using Test
using EarthSciAST
using JSON3

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const _AGG_REPO_ROOT = TESTUTILS_REPO_ROOT

# Evaluate a shared aggregate fixture and return (du, vmap), seeding every
# state element of component `model_name` to zero (the constant-RHS worked
# examples start from rest). `vmap` is that component's slice of the build's
# map, keyed by its local element names.
function _eval_aggregate_fixture(
        filename::AbstractString, model_name::AbstractString,
        elements::Vector{<:AbstractString}
    )
    path = joinpath(_AGG_REPO_ROOT, "tests", "valid", "faq", filename)
    @test isfile(path)
    ics = Dict("$model_name.$e" => 0.0 for e in elements)
    f!, u0, p, _, vmap = EarthSciAST.Internal.build(path; initial_conditions = ics)
    du = similar(u0)
    f!(du, u0, p, 0.0)
    prefix = model_name * "."
    local_vm = Dict(k[(length(prefix) + 1):end] => v for (k, v) in vmap if startswith(k, prefix))
    return du, local_vm
end

@testset "aggregate worked-example conformance" begin
    # 7.1 FVM diffusion as the default sum_product ring, plus the empty-range
    # 0̄ identity: degenerate[i] = Σ_{j∈∅} i·j = 0 (sum_product 0̄).
    @testset "fvm_diffusion_sum_product" begin
        du, vmap = _eval_aggregate_fixture(
            "fvm_diffusion_sum_product.esm", "FvmDiffusionSumProduct",
            ["flux[1]", "flux[2]", "degenerate[1]", "degenerate[2]"]
        )
        @test du[vmap["flux[1]"]] ≈ 6.0
        @test du[vmap["flux[2]"]] ≈ 12.0
        # Empty sum_product contraction returns the normative 0̄ identity (0).
        @test du[vmap["degenerate[1]"]] == 0.0
        @test du[vmap["degenerate[2]"]] == 0.0
    end

    # min_sum (tropical): ⊕ = min over the additive body i+j.
    @testset "min_sum_tropical" begin
        du, vmap = _eval_aggregate_fixture(
            "min_sum_tropical.esm", "MinSumTropical", ["dist[1]", "dist[2]"]
        )
        @test du[vmap["dist[1]"]] ≈ 2.0   # min(2,3,4)
        @test du[vmap["dist[2]"]] ≈ 3.0   # min(3,4,5)
    end

    # max_product: ⊕ = max over the product body i*j.
    @testset "max_product_saturation" begin
        du, vmap = _eval_aggregate_fixture(
            "max_product_saturation.esm", "MaxProductSaturation", ["best[1]", "best[2]"]
        )
        @test du[vmap["best[1]"]] ≈ 3.0   # max(1,2,3)
        @test du[vmap["best[2]"]] ≈ 6.0   # max(2,4,6)
    end

    # Categorical index set resolves to [1, |members|]; a 3-member set drives a
    # 3-wide contraction identical to an interval of size 3.
    @testset "categorical_index_set" begin
        du, vmap = _eval_aggregate_fixture(
            "categorical_index_set.esm", "CategoricalIndexSet",
            ["emissions[1]", "emissions[2]"]
        )
        @test du[vmap["emissions[1]"]] ≈ 6.0
        @test du[vmap["emissions[2]"]] ≈ 12.0
    end

    # §7.3 DOWNSTREAM geometric FAQ: the second half of the
    # value-invention end-to-end chain. The first half (mesh-edge enumeration via
    # bool_and_or + distinct over edge keys) MINTS the `edges` index set as a
    # CONST-fold whose byte-identical output is pinned by the determinism
    # `edge_enumeration` + cadence `pure_topology` goldens. Post-fold, `edges` is a
    # PRIMITIVE index set, consumed here by a plain sum_product contraction:
    # area_eff[i] = Σ_{e∈edges} i·e over the 5 materialized edges of the canonical
    # 2-triangle mesh. Same inline `expected` as Rust/Python — completing §7.3.
    @testset "area_eff_edge_faq (downstream geometric FAQ over the edge set)" begin
        du, vmap = _eval_aggregate_fixture(
            "area_eff_edge_faq.esm", "AreaEffEdgeFaq",
            ["area_eff[1]", "area_eff[2]"]
        )
        @test du[vmap["area_eff[1]"]] ≈ 15.0   # Σ_{e=1..5} 1·e = 15
        @test du[vmap["area_eff[2]"]] ≈ 30.0   # Σ_{e=1..5} 2·e = 30
    end
end

# Resolver-level invalid fixture (RFC §5.2): a `faq` `{from}` range naming an
# index set absent from the model `index_sets` registry is SCHEMA-VALID (so
# `load` succeeds) but refused before the build, as the structural finding
# `undefined_index_set` — no implicit interval is inferred for an undeclared
# name. Schema-only bindings (TypeScript/Go) accept it; see
# tests/invalid/expected_errors.json (resolver_only entry).
@testset "invalid: undeclared {from} index set rejected" begin
    path = joinpath(
        _AGG_REPO_ROOT, "tests", "invalid", "faq",
        "undeclared_from_name.esm"
    )
    @test isfile(path)
    file = EarthSciAST.load_path(path)   # schema-valid: load must succeed
    err = try
        EarthSciAST.Internal.build(file)
        nothing
    catch e
        e
    end
    # Refused as the document's reference-integrity finding before the build
    # runs (esm-libraries-spec §2.5.2), as `esm_problem` refuses it.
    @test err isa EarthSciAST.ParseError && err.code == "undefined_index_set"
    @test occursin("ghost_cells", sprint(showerror, err))
end

@testset "invalid: a template ranges over an undeclared index set (esm-spec §9.6.1)" begin
    path = joinpath(
        _AGG_REPO_ROOT, "tests", "invalid", "faq",
        "template_from_param_undeclared.esm"
    )
    file = EarthSciAST.load_path(path)   # schema-valid: load must succeed
    errs = EarthSciAST.validate(file).structural_errors
    @test any(e -> e.error_type == "undefined_index_set" && e.path == "/models/M/equations/0/rhs", errs)
    @test !any(e -> e.error_type == "undefined_variable", errs)
    err = try
        EarthSciAST.Internal.build(file)
        nothing
    catch e
        e
    end
    @test err !== nothing
    @test occursin("ghost_cells", sprint(showerror, err))
end

# The same undeclared name reached through a template that forwards it to
# another, an initialization equation, and a subsystem model: every expression
# field of the expanded model is checked, as Python checks every site.
@testset "invalid: a template-bound undeclared index set at every site (esm-spec §9.6.1)" begin
    path = joinpath(_AGG_REPO_ROOT, "tests", "invalid", "faq", "template_from_param_undeclared.esm")
    base = EarthSciAST._wire_old_spellings(JSON3.read(read(path, String), Dict{String, Any}))   # esm-2.4.0 spellings
    call(name, b) = Dict{String, Any}(
        "op" => "apply_operator", "args" => Any[], "name" => name, "bindings" => b
    )
    bad = base["models"]["M"]["equations"][1]["rhs"]
    good = call("total", Dict{String, Any}("v" => "a", "S" => "cells"))
    cases = Dict{String, Tuple{Dict{String, Any}, String}}()

    doc = deepcopy(base)
    m = doc["models"]["M"]
    m["operators"]["outer"] = Dict{String, Any}(
        "params" => ["w", "T"], "body" => call("total", Dict{String, Any}("v" => "w", "S" => "T"))
    )
    m["equations"][1]["rhs"] = call("outer", Dict{String, Any}("w" => "a", "T" => "ghost_cells"))
    cases["wrapper"] = (doc, "/models/M/equations/0/rhs")

    doc = deepcopy(base)
    m = doc["models"]["M"]
    m["equations"][1]["rhs"] = good
    m["initialization_equations"] = Any[Dict{String, Any}("lhs" => "y_cells", "rhs" => bad)]
    # The loader reads the deprecated block as an `ic` equation appended to
    # `equations` (esm-spec §11.4.4), where validation finds it.
    cases["initialization equation"] = (doc, "/models/M/equations/1/rhs")

    doc = deepcopy(base)
    m = doc["models"]["M"]
    inner = Dict{String, Any}(k => deepcopy(v) for (k, v) in m if k != "operators")
    m["equations"][1]["rhs"] = good
    m["subsystems"] = Dict{String, Any}("Sub" => inner)
    cases["subsystem"] = (doc, "/models/M/subsystems/Sub/equations/0/rhs")

    @testset "$name" for (name, (doc, pointer)) in cases
        errs = EarthSciAST.validate(EarthSciAST.load_string(JSON3.write(doc))).structural_errors
        @test any(e -> e.error_type == "undefined_index_set" && e.path == pointer, errs)
        @test !any(e -> e.error_type == "undefined_variable", errs)
    end
end

# esm-spec §9.7.10 / §6.6.6 (issue #185): a discretization-agnostic PDE leaf
# declares NO `index_sets` of its own — its registry arrives from the grid
# library a composing document, a subsystem-ref edge or an inline test injects
# into this component's scope, so the sets exist only in that per-run build. An
# `faq` range naming a set the document does not declare is therefore NOT
# decidable at standalone load and must NOT be reported as `undefined_index_set`,
# mirroring §9.6.1, where `template_constraint_unknown_index_set` does not run
# for a library file validated standalone. Before the fix `validate()` rejected
# every conforming leaf. The typo case stays covered by the negative fixture
# above (which DOES declare a registry) and by the build.
@testset "valid: agnostic leaf's injected {from} index set is not a load error (#185)" begin
    path = joinpath(
        _AGG_REPO_ROOT, "tests", "conformance", "expression_templates",
        "inject_agnostic_faq", "fixture.esm"
    )
    @test isfile(path)
    file = EarthSciAST.load_path(path)
    result = EarthSciAST.validate(file)
    @test isempty(result.structural_errors)
    @test result.is_valid
end

# M2 join.on conformance. Evaluates the shared join fixtures
# under tests/valid/faq/. Julia and Python check the SAME inline expected
# values; Rust additionally checks the degenerate fixture (the value-equality
# m·n engine is M3 in Rust, so the m2m fixtures are Julia/Python here). The
# RFC §5.3 / §5.7 / §7.2 semantics: inner-only; m·n defined; output in declared
# index order (permutation-invariant value); float/null keys rejected at build.
@testset "join.on worked-example conformance" begin
    # §7.2 MOVES running-exhaust contraction as the degenerate positional join:
    # the join key columns are the loop indices, so the gate admits every
    # (sourceType x fuelType) combination — byte-identical to the join-free
    # contraction. running_exhaust[p] = p · Σ_{src,fuel} src·fuel = 9p.
    @testset "join_moves_running_exhaust (degenerate positional)" begin
        du, vmap = _eval_aggregate_fixture(
            "join_moves_running_exhaust.esm", "MovesRunningExhaust",
            ["running_exhaust[1]", "running_exhaust[2]"]
        )
        @test du[vmap["running_exhaust[1]"]] ≈ 9.0
        @test du[vmap["running_exhaust[2]"]] ≈ 18.0
    end

    # True value-equality many-to-many join: the shared key "coal" (multiplicity
    # 2 left, 2 right) contributes 2·2 = 4 product terms; "oil"/"gas" unmatched.
    # The constant body 1 makes the reduction COUNT admitted combinations = 4
    # (vs the join-free full product 3·3 = 9), pinning the m·n cardinality.
    @testset "join_disaggregation_m2m (m·n cardinality)" begin
        du, vmap = _eval_aggregate_fixture(
            "join_disaggregation_m2m.esm", "Disaggregation", ["count"]
        )
        @test du[vmap["count"]] ≈ 4.0
    end

    # Determinism: the SAME join with both key sets' members reordered yields the
    # identical count (4) — value-equality matches by member value, not declared
    # position (§5.7 rule 5). Agreement with the canonical fixture above is the
    # permuted-input -> identical-result proof.
    @testset "join_disaggregation_m2m_permuted (determinism)" begin
        du, vmap = _eval_aggregate_fixture(
            "join_disaggregation_m2m_permuted.esm", "DisaggregationPermuted", ["count"]
        )
        @test du[vmap["count"]] ≈ 4.0
    end

    # DATA-COLUMN key columns (CONFORMANCE_SPEC §5.5.8 / BEHAV-10-B-001). The
    # `on` keys here are neither loop symbols nor index sets but genuine 1-D
    # variables over the two ranges — how a relational port (EPA MOVES/NONROAD)
    # spells every join. src_type = [7,9,7,4] against emf_type = [7,9,7]: key 7
    # matches 2x2, key 9 matches 1x1, key 4 is unmatched and contributes 0̄, so
    # `count(1)` reads the join's CARDINALITY, 5 — against the 12 a binding that
    # ignores or drops the clause computes for the full 4x3 product.
    @testset "join_on_data_columns (1-D variables as key columns)" begin
        du, vmap = _eval_aggregate_fixture(
            "join_on_data_columns.esm", "DataColumnJoin", ["count"]
        )
        @test du[vmap["count"]] == 5.0
    end

    # §5.5.8 "Two ranges over one index set" — a relation joined to ITSELF, the
    # shared fixture. ONE 5-row table contracted over BOTH of its own ranges on
    # a shifted key column, which resolved to no loop symbol at all before the
    # side assignment was fixed (the column's axis named two candidate symbols
    # and the pair could not say which). Two assertions, because a count alone
    # would not pin WHICH pairs were admitted.
    @testset "join_on_self_join (a relation joined to itself)" begin
        du, vmap = _eval_aggregate_fixture(
            "join_on_self_join.esm", "SelfJoin", ["priorSum", "pairCount"]
        )
        @test du[vmap["priorSum"]] == 1111.0   # NOT 11110 (transposed) or 55555 (ungated)
        @test du[vmap["pairCount"]] == 4.0     # NOT 25 (the full product)
    end

    # The EXPLICIT `syms` spelling of the same self-join, sides swapped: each row
    # reads its SUCCESSOR. The answer DIFFERS from the default spelling's, which
    # is what makes this a test of `syms` and not of the join — parse-and-ignore
    # computes 1111, dropping the clause computes 55555, correct is 11110.
    @testset "join_on_self_join_syms (explicit sides)" begin
        du, vmap = _eval_aggregate_fixture(
            "join_on_self_join_syms.esm", "SelfJoin", ["priorSum", "pairCount"]
        )
        @test du[vmap["priorSum"]] == 11110.0
        @test du[vmap["pairCount"]] == 4.0
    end

    # Build-time key-type rejection (RFC §5.3 / §5.7 rule 1). These shared
    # fixtures live in tests/invalid/faq/build_time/ — schema-valid, rejected
    # by every binding's `validate` and by the evaluating bindings at build. A float member or a
    # null member in a join key set must make the build raise, never
    # silently bucket on a non-portable key.
    @testset "build-time key-type rejection" begin
        function _build_error_msg(filename, model_name)
            path = joinpath(
                _AGG_REPO_ROOT, "tests", "invalid", "faq",
                "build_time", filename
            )
            @test isfile(path)
            file = EarthSciAST.load_path(path)
            try
                EarthSciAST.Internal.build(
                    file; initial_conditions = Dict("$model_name.count" => 0.0)
                )
                return nothing
            catch e
                return sprint(showerror, e)
            end
        end

        msg_float = _build_error_msg("float_join_key.esm", "FloatJoinKey")
        @test msg_float !== nothing            # rejected, not silently evaluated
        @test occursin("float", lowercase(msg_float))

        msg_null = _build_error_msg("null_in_key_column.esm", "NullInKeyColumn")
        @test msg_null !== nothing             # rejected, not silently evaluated
        @test occursin("null", lowercase(msg_null))
    end

    # The SIDE rejections of the same directory (CONFORMANCE_SPEC §5.5.8), which
    # are structural rather than evaluator-only: each is decidable from the ONE
    # document, so `validate` must reject it in every binding, and the expected
    # `(code, path)` is read from the SHARED pin rather than restated here. A
    # per-binding copy of the expected code is how five bindings drift apart one
    # fixture at a time.
    @testset "build-time join SIDE and KEY KIND rejection (shared pin)" begin
        pins = JSON3.read(
            read(
                joinpath(
                    _AGG_REPO_ROOT, "tests", "invalid",
                    "expected_errors.json"
                ), String
            )
        )
        for name in (
                "self_join_three_ranges_ambiguous.esm",
                "self_join_index_set_key_ambiguous.esm",
                "self_join_syms_unknown_symbol.esm",
                "join_key_kind_derived_index_set.esm",
                "join_key_kind_ragged_symbol.esm",
            )
            path = joinpath(
                _AGG_REPO_ROOT, "tests", "invalid", "faq",
                "build_time", name
            )
            @test isfile(path)
            pin = pins[Symbol(name)]
            @test pin["is_valid"] == false
            @test isempty(pin["schema_errors"])       # the schema cannot express it
            want = Set((String(e["code"]), String(e["path"])) for e in pin["structural_errors"])
            @test !isempty(want)

            r = EarthSciAST.validate_path(path)
            @test r.is_valid == false
            got = Set((e.error_type, e.path) for e in r.structural_errors)
            @test issubset(want, got)
        end
    end
end

# A key naming a derived range directly (its loop symbol or the index set) is
# refused at build with the code `validate` reports (CONFORMANCE_SPEC §5.5.8
# `join_key_kind`, ruling Q-116). The set's `member_factor` data column keyed
# over the same range compares its stored values, the members, as the explicit
# filter does.
@testset "join key at a derived range (join_key_kind)" begin
    path = joinpath(
        _AGG_REPO_ROOT, "tests", "conformance", "static_array_semantics",
        "fixtures", "member_factor_join_key.esm"
    )
    function derived_doc(key)
        doc = JSON3.read(read(path, String), Dict{String, Any})
        eqs = doc["models"]["Probe"]["equations"]
        eqs[end - 1]["rhs"]["join"] = Any[Dict("on" => Any[Any[key, "j"]])]
        return doc
    end
    for compiler in (:native, :interpreter)
        for key in ("emis_src_cells", "d")
            err = try
                EarthSciAST.esm_problem(derived_doc(key), (0.0, 1.0); compiler)
                nothing
            catch e
                e
            end
            @test err !== nothing
            @test occursin("join_key_kind", sprint(showerror, err))
        end
        # Members [1, 2, 4, 9]: the matched IDs sum to 16 (positions give 10).
        prob = EarthSciAST.esm_problem(derived_doc("src_cell_of_ppl"), (0.0, 1.0); compiler)
        @test EarthSciAST.observed_field(prob, "Probe.matched") == 16
        @test EarthSciAST.observed_field(prob, "Probe.filtered") == 16

        doc = derived_doc("separate_keys")
        delete!(doc["index_sets"]["emis_src_cells"], "member_factor")
        probe = doc["models"]["Probe"]
        delete!(probe["variables"], "src_cell_of_ppl")
        probe["variables"]["separate_keys"] = Dict(
            "type" => "unknown", "shape" => ["emis_src_cells"]
        )
        probe["equations"][end]["rhs"]["filter"]["args"][1]["args"][1] = "separate_keys"
        pushfirst!(
            probe["equations"],
            Dict("lhs" => "separate_keys", "rhs" => Dict("op" => "const", "args" => [], "value" => [1, 2, 4, 9]))
        )
        prob = EarthSciAST.esm_problem(doc, (0.0, 1.0); compiler)
        @test EarthSciAST.observed_field(prob, "Probe.matched") == 16
        @test EarthSciAST.observed_field(prob, "Probe.filtered") == 16
    end
end

@testset "ragged data-column join visits active slots" begin
    path = joinpath(_AGG_REPO_ROOT, "tests", "valid", "faq", "ragged_column_join_key.esm")
    for compiler in (:native, :interpreter)
        prob = EarthSciAST.esm_problem(path, (0.0, 1.0); compiler)
        @test EarthSciAST.observed_field(prob, "Probe.weighted") == [20, 12, 0]
        @test EarthSciAST.observed_field(prob, "Probe.filtered") == [20, 12, 0]
    end
end

# Issue #259 (esm-spec §4.3.1 "Ragged ranges"): a range over a `kind: "ragged"`
# index set binds the POSITION k in 1..offsets[parent], and the body gathers the
# member through `values`. The positive control evaluates that spelling; the
# invalid fixture omits the gather and is rejected at validate() with the code
# and pointer the SHARED pin names.
@testset "ragged ranges bind positions (issue #259)" begin
    @testset "ragged_member_gather (padded values, explicit gather)" begin
        du, vmap = _eval_aggregate_fixture(
            "ragged_member_gather.esm", "RaggedMemberGather",
            ["perParentTotal[1]", "perParentTotal[2]", "perParentTotal[3]"]
        )
        @test du[vmap["perParentTotal[1]"]] ≈ 10.0
        @test du[vmap["perParentTotal[2]"]] ≈ 50.0
        @test du[vmap["perParentTotal[3]"]] ≈ 150.0
        @test EarthSciAST.validate_path(
            joinpath(
                _AGG_REPO_ROOT, "tests", "valid", "faq",
                "ragged_member_gather.esm"
            )
        ).is_valid
    end

    @testset "faq_bare_array_operand (shared pin, issue #441)" begin
        name = "bare_array_operand_filter.esm"
        pins = JSON3.read(
            read(joinpath(_AGG_REPO_ROOT, "tests", "invalid", "expected_errors.json"), String)
        )
        pin = pins[Symbol(name)]
        want = Set((String(e["code"]), String(e["path"])) for e in pin["structural_errors"])
        @test want == Set([("faq_bare_array_operand", "/models/Probe/equations/2/rhs")])
        path = joinpath(_AGG_REPO_ROOT, "tests", "invalid", "faq", name)
        r = EarthSciAST.validate_path(path)
        @test r.is_valid == false
        got = Set((e.error_type, e.path) for e in r.structural_errors)
        @test issubset(want, got)
        # The build refuses it with the same code rather than evaluating it.
        err = try
            EarthSciAST.esm_problem(path, (0.0, 0.0))
            nothing
        catch e
            e
        end
        @test err !== nothing && occursin("faq_bare_array_operand", sprint(showerror, err))
        # The positive control: the filter read through `index` validates clean.
        @test EarthSciAST.validate_path(
            joinpath(
                _AGG_REPO_ROOT, "tests", "conformance", "faq_pointwise_filter",
                "fixtures", "indexed_filter_two_outputs.esm"
            )
        ).is_valid
    end

    @testset "FAQ references across derivatives, subsystems, and templates" begin
        pins = JSON3.read(
            read(joinpath(_AGG_REPO_ROOT, "tests", "invalid", "expected_errors.json"), String)
        )
        faqdir = joinpath(_AGG_REPO_ROOT, "tests", "invalid", "faq")
        bare(r) = [e for e in r.structural_errors if e.error_type == "faq_bare_array_operand"]
        # Exactly the pinned finding each: a derivative LHS exempts nothing, the
        # check reaches inline subsystems, and a template application is opaque
        # while a bare read beside it still counts. The ragged pins check the
        # subsystem walk and distinguish factors with the same scoped suffix.
        for name in (
                "bare_array_operand_derivative.esm", "bare_array_operand_subsystem.esm",
                "bare_array_operand_beside_template.esm",
                "ragged_values_not_gathered_subsystem.esm",
                "ragged_values_qualified_factor_collision.esm",
            )
            want = [
                (String(e["code"]), String(e["path"]))
                    for e in pins[Symbol(name)]["structural_errors"]
            ]
            r = EarthSciAST.validate_path(joinpath(faqdir, name))
            @test [(e.error_type, e.path) for e in r.structural_errors] == want
        end
        readdoc(name) = JSON3.read(read(joinpath(faqdir, name), String), Dict{String, Any})
        beside = readdoc("bare_array_operand_beside_template.esm")
        @test [e.details["variable"] for e in bare(EarthSciAST.validate_text(JSON3.write(beside)))] ==
            ["w"]

        # The array bound to the template argument alone: clean at validate.
        beside["models"]["Probe"]["equations"][1]["rhs"]["expr"]["args"][2] =
            Dict{String, Any}("op" => "index", "args" => Any["w", "i"])
        @test isempty(bare(EarthSciAST.validate_text(JSON3.write(beside))))

        # `D(y) ~ faq(… twice(y) …)`: the template hides the bare state from
        # validate; the build check does not exempt a derivative's own state.
        deriv = readdoc("bare_array_operand_derivative.esm")
        model = deriv["models"]["Probe"]
        resize!(model["equations"], 1)
        delete!(model["variables"], "z")
        model["operators"] = Dict{String, Any}(
            "twice" => Dict{String, Any}(
                "params" => Any["x"],
                "body" => Dict{String, Any}("op" => "*", "args" => Any[2.0, "x"])
            )
        )
        model["equations"][1]["rhs"]["expr"]["args"][2] = Dict{String, Any}(
            "op" => "apply_operator", "args" => Any[], "name" => "twice",
            "bindings" => Dict{String, Any}("x" => "y")
        )
        @test isempty(bare(EarthSciAST.validate_text(JSON3.write(deriv))))
        path = joinpath(mktempdir(), "derivative_via_template.esm")
        write(path, JSON3.write(deriv))
        err = try
            EarthSciAST.esm_problem(path, (0.0, 0.0))
            nothing
        catch e
            e
        end
        @test err !== nothing && occursin("faq_bare_array_operand", sprint(showerror, err))
    end

    @testset "faq_bare_array_operand: an equation's check costs its own size" begin
        # The build checks every equation against the shapes of the whole model,
        # so what one check allocates must not grow with the model's variables.
        E = EarthSciAST
        body = E.OpExpr("*", E.ASTExpr[E.VarExpr("w"), E.VarExpr("y")])
        rhs = E.OpExpr("faq", E.ASTExpr[]; output_idx = Any["i"], ranges = Dict{String, Any}("i" => E.IndexSetRef("cells")), expr_body = body)
        # The walk fills the final result vector directly, retaining the model's shape.
        model_shapes = Dict("w" => ["cells"])
        found = Tuple{String, String, Vector{String}}[]
        @test E._faq_bare_walk!(
            found, rhs, model_shapes, name -> haskey(model_shapes, name), Set{String}(),
            IdDict{Any, Vector{Set{String}}}(), _ -> false
        ) === found
        @test only(found) === ("expr", "w", model_shapes["w"])

        function allocated(n)
            shapes = Dict("a$k" => ["cells"] for k in 1:n)
            shapes["w"], shapes["y"], shapes["s"] = ["cells"], ["cells"], String[]
            check() = E.faq_bare_array_operands(rhs, shapes; exclude = Set(["y"]))
            @test check() == [("expr", "w", ["cells"])]
            return @allocated check()
        end
        allocated(1)
        @test allocated(20_000) <= allocated(10) + 1_000
    end

    @testset "faq_bare_array_operand: a shape inferred from the definition" begin
        # `a_val` declares no shape; a faq on its definition's value path, at
        # the top or nested under `k * …`, makes it an array over `a_rows`.
        # validate reads declarations only; the build reads the inferred
        # shape and refuses the bare read in `y`'s filter (esm-spec §4.3.1).
        idx(v, s) = Dict{String, Any}("op" => "index", "args" => Any[v, s])
        producer = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any["i"],
            "ranges" => Dict{String, Any}("i" => Dict{String, Any}("from" => "a_rows")),
            "expr" => idx("base", "i")
        )
        for rhs in (producer, Dict{String, Any}("op" => "*", "args" => Any["k", producer]))
            doc = Dict{String, Any}(
                "esm" => "2.3.0",
                "metadata" => Dict{String, Any}("name" => "inferred_bare"),
                "index_sets" => Dict{String, Any}(
                    "a_rows" => Dict{String, Any}("kind" => "interval", "size" => 2),
                    "c_rows" => Dict{String, Any}("kind" => "interval", "size" => 2)
                ),
                "models" => Dict{String, Any}(
                    "M" => Dict{String, Any}(
                        "variables" => Dict{String, Any}(
                            "a_val" => Dict{String, Any}("type" => "unknown", "units" => "1"),
                            "c_val" => Dict{String, Any}(
                                "type" => "unknown", "units" => "1", "shape" => Any["c_rows"]
                            ),
                            "y" => Dict{String, Any}(
                                "type" => "unknown", "units" => "1",
                                "shape" => Any["a_rows", "c_rows"]
                            ),
                            "base" => Dict{String, Any}(
                                "type" => "parameter", "units" => "1",
                                "shape" => Any["a_rows"], "default" => Any[1.0, 2.0]
                            ),
                            "k" => Dict{String, Any}(
                                "type" => "parameter", "units" => "1", "default" => 2.0
                            )
                        ),
                        "equations" => Any[
                            Dict{String, Any}("lhs" => "a_val", "rhs" => rhs),
                            Dict{String, Any}(
                                "lhs" => "c_val",
                                "rhs" => Dict{String, Any}(
                                    "op" => "const", "args" => Any[], "value" => Any[10.0, 20.0]
                                )
                            ),
                            Dict{String, Any}(
                                "lhs" => "y",
                                "rhs" => Dict{String, Any}(
                                    "op" => "faq", "args" => Any[], "output_idx" => Any["i", "g"],
                                    "ranges" => Dict{String, Any}(
                                        "i" => Dict{String, Any}("from" => "a_rows"),
                                        "g" => Dict{String, Any}("from" => "c_rows")
                                    ),
                                    "filter" => Dict{String, Any}(
                                        "op" => ">", "args" => Any["a_val", 1.5]
                                    ),
                                    "expr" => Dict{String, Any}(
                                        "op" => "*", "args" => Any[idx("a_val", "i"), idx("c_val", "g")]
                                    )
                                )
                            ),
                        ]
                    )
                )
            )
            text = JSON3.write(doc)
            @test !any(
                e -> e.error_type == "faq_bare_array_operand",
                EarthSciAST.validate_text(text).structural_errors
            )
            for compiler in (:interpreter, :native)
                err = try
                    EarthSciAST.esm_problem(EarthSciAST.load_string(text), (0.0, 0.0); compiler)
                    nothing
                catch e
                    e
                end
                @test err !== nothing && occursin("faq_bare_array_operand", sprint(showerror, err))
            end
        end
    end

    @testset "ragged value invention through nested operators" begin
        path = joinpath(
            _AGG_REPO_ROOT, "tests", "valid", "faq", "ragged_member_gather_template.esm"
        )
        doc = JSON3.read(read(path, String), Dict{String, Any})
        doc["models"]["M"]["operators"]["at"]["body"] = Dict(
            "op" => "distinct", "args" => ["position"]
        )
        result = EarthSciAST.validate(EarthSciAST.load_string(JSON3.write(doc)))
        @test !any(e -> e.error_type == "ragged_values_not_gathered", result.structural_errors)
    end

    @testset "ragged_values_not_gathered (shared pin)" begin
        name = "ragged_values_not_gathered.esm"
        pins = JSON3.read(
            read(
                joinpath(
                    _AGG_REPO_ROOT, "tests", "invalid",
                    "expected_errors.json"
                ), String
            )
        )
        pin = pins[Symbol(name)]
        want = Set((String(e["code"]), String(e["path"])) for e in pin["structural_errors"])
        @test !isempty(want)
        r = EarthSciAST.validate_path(joinpath(_AGG_REPO_ROOT, "tests", "invalid", "faq", name))
        @test r.is_valid == false
        got = Set((e.error_type, e.path) for e in r.structural_errors)
        @test issubset(want, got)
        msgs = [e.message for e in r.structural_errors if e.error_type == "ragged_values_not_gathered"]
        @test any(m -> occursin("index(parentMember, i, j)", m), msgs)
    end
end

# The faq and broadcast checks reach every expression site of the document
# (`foreach_expression`): events, initialization equations, guesses, update
# rules, bounds, inline tests, reaction systems and coupling entries, each
# reported at its own pointer.
@testset "faq and broadcast checks reach every expression site" begin
    E = EarthSciAST
    A(xs...) = E.ASTExpr[xs...]
    ghost() = OpExpr(
        "faq", A(); expr_body = VarExpr("x"), reduce = "+",
        ranges = Dict{String, Any}("i" => E.IndexSetRef("ghost"))
    )
    bare() = OpExpr(
        "faq", A(); expr_body = VarExpr("w"), reduce = "+",
        ranges = Dict{String, Any}("i" => E.IndexSetRef("cells"))
    )
    nofn() = OpExpr("broadcast", A(VarExpr("x"), VarExpr("x")))
    site(e) = OpExpr("+", A(VarExpr("x"), e))
    gt(e) = OpExpr(">", A(e, NumExpr(0.0)))
    function file_with(mk)
        model = Model(
            Dict(
                "x" => ModelVariable(E.UnknownVariable; default = 0.0, ub = site(mk())),
                "w" => ModelVariable(E.ParameterVariable; default = 1.0, shape = ["cells"]),
                "p" => ModelVariable(
                    E.ParameterVariable; default = 0.0,
                    update = ParameterUpdate("condition"; when = gt(site(mk())), expression = site(mk()))
                ),
            ),
            [Equation(OpExpr("D", A(VarExpr("x")); wrt = "t"), NumExpr(0.0))];
            continuous_events = [ContinuousEvent(A(site(mk())), [AffectEquation("x", site(mk()))])],
            discrete_events = [DiscreteEvent(ConditionTrigger(gt(site(mk()))), [AffectEquation("x", NumExpr(0.0))])],
            initialization_equations = [Equation(VarExpr("x"), site(mk()))],
            guesses = Dict{String, Union{Float64, E.ASTExpr}}("x" => site(mk())),
            tests = [
                E.InlineTest(
                    "t", E.TimeSpan(0.0, 1.0),
                    [E.Assertion("x", 1.0, 0.0; reduce = "L2_error", reference = site(mk()))]
                ),
            ]
        )
        rs = ReactionSystem(
            [Species("A")], [Reaction("r", [E.StoichiometryEntry("A", 1)], nothing, site(mk()))];
            parameters = [
                Parameter("k", 1.0; update = ParameterUpdate("condition"; when = gt(site(mk())), expression = NumExpr(1.0))),
            ]
        )
        return EsmFile(
            "2.0.0", Metadata("Sites"); models = Dict("M" => model),
            reaction_systems = Dict("R" => rs),
            coupling = E.CouplingEntry[E.CouplingVariableMap("M.x", "R.k", site(mk()))],
            index_sets = Dict("cells" => E.IndexSet("interval"; size = 3))
        )
    end
    pointers = [
        "/models/M/initialization_equations/0/rhs", "/models/M/guesses/x",
        "/models/M/variables/p/update/when", "/models/M/variables/p/update/expression",
        "/models/M/variables/x/ub", "/models/M/continuous_events/0/conditions/0",
        "/models/M/continuous_events/0/affects/0/rhs",
        "/models/M/discrete_events/0/trigger/expression",
        "/models/M/tests/0/assertions/0/reference", "/reaction_systems/R/reactions/0/rate",
        "/reaction_systems/R/parameters/k/update/when", "/coupling/0/transform",
    ]
    at(errs, code) = Set(e.path for e in errs if e.error_type == code)
    agg = E.validate_aggregate_semantics(file_with(ghost))
    @test at(agg, "undefined_index_set") == Set(pointers)
    agg = E.validate_aggregate_semantics(file_with(bare))
    # `w` is the model's array; a reaction system or coupling entry has no `w`.
    @test at(agg, "faq_bare_array_operand") == Set(p for p in pointers if startswith(p, "/models/"))
    bc = E.validate_broadcast_semantics(file_with(nofn))
    @test at(bc, "invalid_broadcast_fn") == Set(pointers)
end

@testset "referenced joins in reaction rates and coupling transforms" begin
    E = EarthSciAST
    fixture = joinpath(
        _AGG_REPO_ROOT, "tests", "invalid", "faq", "build_time", "template_join_syms_unknown_symbol.esm"
    )
    base = JSON3.read(read(fixture, String), Dict{String, Any})

    reaction_doc = deepcopy(base)
    model = pop!(reaction_doc, "models")["M"]
    reaction_doc["reaction_systems"] = Dict(
        "R" => Dict(
            "species" => Dict("A" => Dict("default" => 0.0)),
            "parameters" => Dict{String, Any}(),
            "reactions" => [
                Dict(
                    "id" => "birth", "substrates" => nothing,
                    "products" => [Dict("species" => "A", "stoichiometry" => 1)],
                    "rate" => model["equations"][1]["rhs"]
                ),
            ],
            "operators" => model["operators"]
        )
    )

    coupling_doc = deepcopy(base)
    receiver = coupling_doc["models"]["M"]
    call = receiver["equations"][1]["rhs"]
    receiver["variables"]["input"] = Dict("type" => "parameter", "default" => 0.0)
    receiver["equations"][1]["rhs"] = "input"
    coupling_doc["models"]["Src"] = Dict(
        "variables" => Dict("value" => Dict("type" => "unknown")),
        "equations" => [Dict("lhs" => "value", "rhs" => 1)]
    )
    coupling_doc["coupling"] = [
        Dict(
            "type" => "variable_map", "from" => "Src.value", "to" => "M.input",
            "transform" => Dict("op" => "+", "args" => Any["Src.value", call])
        ),
    ]

    for (doc, pointer) in (
            (reaction_doc, "/reaction_systems/R/reactions/0/rate"),
            (coupling_doc, "/coupling/0/transform"),
        )
        findings = E.validate_aggregate_semantics(E.load_string(JSON3.write(doc)))
        @test [(f.error_type, f.path) for f in findings] == [("join_syms_unknown_symbol", pointer)]
    end
end
