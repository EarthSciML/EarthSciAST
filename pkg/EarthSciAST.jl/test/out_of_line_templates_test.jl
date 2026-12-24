# Conformance tests for the out-of-line-expression-templates RFC (Option B,
# reference-preserving expression templates): esm-spec §9.6.4 (rules 1-8),
# §9.6.7 (new fixtures), §9.6.9 (validation discharge), §10.7 (flatten registry
# merge). Drives tests/conformance/expression_templates/{emit_*, eager_*,
# opacity_*, per_instantiation_validation, flatten_registry_merge}.

using Test
using JSON3
using OrderedCollections
using EarthSciAST
using EarthSciAST: lower_expression_templates, resolve_template_machinery,
    Expand, expand_document, emit_document, emit_esm_string,
    flatten_template_registries, ExpressionTemplateError,
    serialize_esm_file

include("testutils.jl")

# esm 1.0.0 (esm-spec §6.3.1): an observed unknown's defining right-hand side is
# a bare-variable-LHS EQUATION, not a field on the declaration. These documents
# are RAW (unparsed), so the lookup is by hand.
function _ool_defrhs(model, name::AbstractString)
    for eq in model["equations"]
        get(eq, "lhs", nothing) == name && return eq["rhs"]
    end
    error("no defining equation for '$name'")
end

@testset "out-of-line expression templates (Option B, esm-spec §9.6.4)" begin
    conf(parts...) = joinpath(
        TESTUTILS_REPO_ROOT, "tests", "conformance",
        "expression_templates", parts...
    )

    # Load a fixture under Option B (references preserved), returning the raw
    # loaded document view.
    function _load(dir, fixture = "fixture.esm")
        fp = conf(dir, fixture)
        raw = JSON3.read(read(fp, String))
        resolved = resolve_template_machinery(raw, dirname(fp))
        return lower_expression_templates(resolved === nothing ? raw : resolved)
    end
    _emit(dir, fixture = "fixture.esm") = begin
        fp = conf(dir, fixture)
        emit_esm_string(emit_document(JSON3.read(read(fp, String)), dirname(fp)))
    end
    _isapply(x) = x isa AbstractDict && get(x, "op", nothing) == "apply_operator"

    # -----------------------------------------------------------------------
    # BRIDGE GATE (esm-spec §9.6.7, RFC §12 gate 1): Expand(load_path(fixture)) is
    # structurally equal to the existing expanded*.esm oracle. The 21 goldens
    # are NOT regenerated — they are the Option-A image `Expand` must reproduce.
    # -----------------------------------------------------------------------
    @testset "bridge: Expand(load) == expanded oracle (21 goldens)" begin
        _core(d) = Dict(
            k => _normj(get(d, k, nothing))
                for k in ("models", "reaction_systems", "coupling", "index_sets")
                if haskey(d, k)
        )
        # (dir, fixture, golden) — the raw-pipeline goldens (the two scope-
        # injection + metaparameter goldens go through the typed load path and
        # are pinned by scope_injection_test.jl / template_imports_test.jl).
        cases = [
            ("faq_int_ratio_golden", "fixture.esm", "expanded.esm"),
            ("arrhenius_smoke", "fixture.esm", "expanded.esm"),
            ("constrained_match_scope", "fixture.esm", "expanded.esm"),
            ("coupling_transform_expression", "fixture.esm", "expanded.esm"),
            ("fixpoint_nested_deriv", "fixture.esm", "expanded.esm"),
            ("godunov_beats_inner_deriv", "fixture.esm", "expanded.esm"),
            ("import_diamond", "fixture.esm", "expanded.esm"),
            ("import_order_determinism", "fixture_import_order.esm", "expanded_import_order.esm"),
            ("import_order_determinism", "fixture_priority_override.esm", "expanded_priority_override.esm"),
            ("import_rebind_keyed_factors", "fixture.esm", "expanded.esm"),
            ("import_rename_diamond", "fixture.esm", "expanded.esm"),
            ("import_rename_integral_axis", "fixture.esm", "expanded.esm"),
            ("import_rename_two_instances", "fixture.esm", "expanded.esm"),
            ("import_smoke", "fixture.esm", "expanded.esm"),
            ("import_where_rename_two_instances", "fixture.esm", "expanded.esm"),
            ("metaparam_axis_name_collision", "fixture.esm", "expanded.esm"),
            ("per_variable_scheme_literal_args", "fixture.esm", "expanded.esm"),
            ("scalar_field_param", "fixture.esm", "expanded.esm"),
            ("ranges_param", "fixture.esm", "expanded.esm"),
            ("ranges_from_param", "fixture.esm", "expanded.esm"),
            ("shadowed_match_scope", "fixture.esm", "expanded.esm"),
            ("where_reads_variables", "fixture.esm", "expanded.esm"),
            ("two_div_two_meshes", "fixture.esm", "expanded.esm"),
        ]
        for (dir, fix, gold) in cases
            got = _core(Expand(_load(dir, fix)))
            want = _core(JSON3.read(read(conf(dir, gold), String)))
            @test got == want
        end
    end

    # -----------------------------------------------------------------------
    # Expand determinism (§9.6.4 rule 2): two expansions of the same
    # (template, bindings) produce structurally identical ASTs, bit-equal
    # constants; caching unobservable.
    # -----------------------------------------------------------------------
    @testset "Expand is deterministic (rule 2)" begin
        loaded = _load("import_smoke")
        @test _normj(Expand(loaded)) == _normj(Expand(loaded))
        # non-destructive: the loaded view still carries surviving references
        d = loaded
        mk = d["models"]["Advection"]["equations"][1]["rhs"]["args"][2]
        @test _isapply(_normj(mk))        # the rule's firing wrote a reference
    end

    # -----------------------------------------------------------------------
    # Rules write references (CONFORMANCE_SPEC §5.60; esm-spec §9.6.3
    # constraint 7, §9.6.4 rule 3): both goldens — the emitted form byte for
    # byte, and Expand(load) against the expanded oracle.
    # -----------------------------------------------------------------------
    @testset "rules write references: emitted and expanded goldens (§5.60)" begin
        _core(d) = Dict(
            k => _normj(get(d, k, nothing))
                for k in ("models", "reaction_systems", "coupling", "index_sets")
                if haskey(d, k)
        )
        for (dir, fix, emitted, expanded) in [
                ("rewrite_in_template_body", "fixture.esm", "emitted.esm", "expanded.esm"),
                ("rule_writes_reference", "fixture.esm", "emitted.esm", "expanded.esm"),
                ("template_instance_variants", "fixture.esm", "emitted.esm", "expanded.esm"),
                ("rewrite_shared_by_unreached_entry", "fixture.esm", "emitted.esm", "expanded.esm"),
                ("opacity_rule_replacement", "fixture.esm", "emitted.esm", "expanded.esm"),
                (
                    "rewrite_depth_through_bodies", "chain_depth_64.esm",
                    "emitted_chain_depth_64.esm", "expanded_chain_depth_64.esm",
                ),
            ]
            @test _emit(dir, fix) == read(conf(dir, emitted), String)
            # Emit then load is a fixed point: the emitted form reloads and
            # re-emits byte for byte. For the depth-64 chain this holds only
            # because the body-nesting bound equals MAX_REWRITE_PASSES (esm-spec
            # §9.7.3): its emitted form is a 64-template body-reference chain.
            @test _emit(dir, emitted) == read(conf(dir, emitted), String)
            @test _core(Expand(_load(dir, fix))) ==
                _core(JSON3.read(read(conf(dir, expanded), String)))
        end
        # Variants are numbered by canonical bytes and each call site re-pointed.
        m = _load("template_instance_variants")["models"]["m"]
        @test _ool_defrhs(m, "du")["name"] == "ddx.variant1"
        @test _ool_defrhs(m, "dv")["name"] == "ddx.variant2"
        @test _normj(m["operators"]["ddx.variant1"]["body"])["name"] == "central_1d"
        # A leaf-bodied rule writes its leaf.
        e = _normj(_ool_defrhs(_load("rule_writes_reference")["models"]["m"], "e"))
        @test e == Dict("op" => "*", "args" => Any[0.25, "b"])
        # Nontermination detected through bodies, and the depth bound.
        for (dir, fix, errf) in [
                ("rewrite_depth_through_bodies", "fixture.esm", "error.json"),
                ("rewrite_depth_through_bodies", "chain_depth_65.esm", "error_chain_depth_65.json"),
            ]
            want = JSON3.read(read(conf(dir, errf), String))["code"]
            got = try
                _load(dir, fix)
                nothing
            catch err
                err isa ExpressionTemplateError ? err.code : rethrow()
            end
            @test got == want
        end
        # A rewrite-target op left in a reachable body is refused at build.
        err = try
            EarthSciAST.Internal.build(
                EarthSciAST.flatten(
                    EarthSciAST.load_path(conf("unlowered_in_template_body", "fixture.esm"))
                )
            )
            nothing
        catch e
            e
        end
        @test err !== nothing && occursin("unlowered_operator", sprint(showerror, err))
    end

    # -----------------------------------------------------------------------
    # Coupling transforms keep their references (esm-spec §10.4): they resolve
    # against the RECEIVING component, whose emitted block materializes the
    # templates they name (§9.6.4 rule 5). Emitted golden byte for byte,
    # Expand(load) against the expanded oracle; load + flatten expand nothing,
    # the flattened observed carries the references (renamed with its owner on
    # a registry collision, §10.7) and evaluates as the expanded document does.
    # -----------------------------------------------------------------------
    @testset "coupling transforms keep references (§10.4)" begin
        _core(d) = Dict(
            k => _normj(get(d, k, nothing))
                for k in ("models", "reaction_systems", "coupling", "index_sets")
                if haskey(d, k)
        )
        for dir in ("coupling_transform_expression", "coupling_transform_rule_and_import")
            s = _emit(dir)
            @test s == read(conf(dir, "emitted.esm"), String)
            @test _core(Expand(_load(dir))) ==
                _core(JSON3.read(read(conf(dir, "expanded.esm"), String)))
            # emit ∘ load is a byte-wise fixed point.
            @test emit_esm_string(emit_document(JSON3.read(s), conf(dir))) == s
        end
        dir = "coupling_transform_rule_and_import"
        e0 = EarthSciAST.TEMPLATE_EXPANSIONS[]
        f = EarthSciAST.load_path(conf(dir, "fixture.esm"))
        tr = f.coupling[1].transform
        @test tr isa OpExpr && tr.op == "+"
        @test tr.args[1].op == "apply_operator" && tr.args[1].name == "scale_by"
        @test tr.args[2].op == "apply_operator" && tr.args[2].name == "half_rule"
        @test collect(keys(f.component_templates["models.Sink"])) == ["half_rule", "scale_by"]
        flat = EarthSciAST.flatten(f)
        @test EarthSciAST.TEMPLATE_EXPANSIONS[] == e0
        obs = only(filter(eq -> eq.lhs == VarExpr("Sink.F_in"), flat.equations))
        @test obs.rhs.args[1].name == "Sink.scale_by"         # follows its owner's rename
        @test obs.rhs.args[2].name == "half_rule"
        @test haskey(flat.template_registry, "Sink.scale_by")
        @test haskey(flat.template_registry, "Src.scale_by")
        # A mounted receiver resolves the transform as an inline one does, and the
        # mount keeps only the definitions a reference reaches.
        mounted = EarthSciAST.load_path(conf(dir, "mounted.esm"))
        @test EarthSciAST.serialize_expression(mounted.coupling[1].transform) ==
            EarthSciAST.serialize_expression(tr)
        @test keys(mounted.component_templates) == keys(f.component_templates)
        reached = EarthSciAST.load_path(conf("coupling_transform_mounted_receiver", "mounted.esm"))
        @test Set(keys(reached.component_templates["models.Sink"])) == Set(["half_rule", "twice"])
        # Native build: the observed evaluates as the expanded document's does.
        function _ctx_rhs(path)
            prob = EarthSciAST.esm_problem(path, (0.0, 1.0); compiler = :native)
            du = zeros(length(prob.u0))
            prob.f!(du, copy(prob.u0), prob.p, 0.0)
            return du
        end
        for d in ("coupling_transform_expression", "coupling_transform_rule_and_import")
            got = _ctx_rhs(conf(d, "fixture.esm"))
            @test got == _ctx_rhs(conf(d, "expanded.esm"))
            @test got == [d == "coupling_transform_expression" ? 9.5 : 12.75]
        end
        @test _ctx_rhs(conf(dir, "mounted.esm")) == [12.75]
        @test _ctx_rhs(conf("coupling_transform_mounted_receiver", "mounted.esm")) == [9.5]
    end

    # -----------------------------------------------------------------------
    # emit_materialized_registry (§9.6.4 rule 5, §9.6.7)
    # -----------------------------------------------------------------------
    @testset "emit_materialized_registry: imports gone, stencils materialized" begin
        s = _emit("emit_materialized_registry")
        @test s == read(conf("emit_materialized_registry", "emitted.esm"), String)
        doc = JSON3.read(s)
        adv = doc["models"]["Advection"]
        # Rule 8's stamp is a MINIMUM ("a consumer needs at least this"), so it
        # only ever raises: a source above the floor keeps its own version
        # rather than being downgraded to a schema that cannot describe it.
        # The literal, not SCHEMA_VERSION: this fixture declares 1.1.0 (its
        # imported rules lower to `faq`, which requires 1.1.0) and the floor
        # leaves it there. Comparing against the library's own version asserts
        # the opposite rule — that emit restamps — which the two lines below
        # pin against.
        # esm 2.4.0: an emitted document writes `operators` / `apply_operator`,
        # so the floor is 2.4.0 (esm-spec §9.6.5).
        @test doc["esm"] == "2.4.0"
        @test EarthSciAST._esm_stamp_floor("0.8.0") == "2.4.0"   # below the floor: raised
        @test EarthSciAST._esm_stamp_floor("2.5.0") == "2.5.0"   # at/above: untouched
        @test !haskey(adv, "operator_imports")     # imports consumed
        reg = adv["operators"]
        # The firing wrote a reference to its rule, which materializes
        # match-less (esm-spec §9.6.3 constraint 7, §9.6.4 rule 5).
        @test Set(string.(keys(reg))) ==
            Set(["central_D_lon_interior", "central_D_lon_zero_grad_bc", "dlon_deg"])
        @test !haskey(reg["central_D_lon_zero_grad_bc"], "match")
        site = adv["equations"][1]["rhs"]["args"][2]
        @test _isapply(site) && site["name"] == "central_D_lon_zero_grad_bc"
        interior = reg["central_D_lon_zero_grad_bc"]["body"]["values"][1]
        @test _isapply(interior) && interior["name"] == "central_D_lon_interior"
        # idempotency (§9.6.4 rule 5 / RFC gate 2)
        s2 = emit_esm_string(
            emit_document(
                JSON3.read(s),
                dirname(conf("emit_materialized_registry", "emitted.esm"))
            )
        )
        @test s2 == s
    end

    # -----------------------------------------------------------------------
    # emit_rename_dotted_keys (§9.6.4 rule 5, §7.5.6 dotted keys)
    # -----------------------------------------------------------------------
    @testset "emit_rename_dotted_keys: dotted registry keys on disk" begin
        s = _emit("emit_rename_dotted_keys")
        @test s == read(conf("emit_rename_dotted_keys", "emitted.esm"), String)
        doc = JSON3.read(s)
        reg = doc["models"]["TwoGrids"]["operators"]
        @test Set(string.(keys(reg))) ==
            Set(["fine.dx", "coarse.dx", "fine.central_D_x", "coarse.central_D_x"])   # dotted keys
        @test Set(string.(keys(doc["index_sets"]))) == Set(["fine.x", "coarse.x"])
    end

    # -----------------------------------------------------------------------
    # rewrite_in_template_body (§9.6.4 rule 3, §9.6.7; formerly
    # eager_target_bearing): both references survive; the `central` rule
    # rewrites `deriv_c`'s body in place to a reference to itself.
    # -----------------------------------------------------------------------
    @testset "rewrite_in_template_body: rules rewrite the body, both references survive" begin
        loaded = _load("rewrite_in_template_body")
        m = loaded["models"]["m"]
        deager = _normj(_ool_defrhs(m, "d_eager"))
        @test _isapply(deager["args"][1]) && deager["args"][1]["name"] == "deriv_c"
        body = _normj(m["operators"]["deriv_c"]["body"])
        @test _isapply(body) && body["name"] == "central" && body["bindings"] == Dict("f" => "f")
        @test !haskey(m["operators"]["central"], "match")
        dsurv = _normj(_ool_defrhs(m, "d_survive"))
        @test _isapply(dsurv["args"][1]) && dsurv["args"][1]["name"] == "scale_c"
        @test _emit("rewrite_in_template_body") ==
            read(conf("rewrite_in_template_body", "emitted.esm"), String)
    end

    # -----------------------------------------------------------------------
    # opacity_negative (§9.6.4 rule 4): the compound pattern MUST NOT fire
    # across a surviving-reference boundary.
    # -----------------------------------------------------------------------
    @testset "opacity_negative: compound rule does not see through a reference" begin
        loaded = _load("opacity_negative")
        d = loaded
        flux = _normj(_ool_defrhs(d["models"]["m"], "flux"))
        @test flux["op"] == "partial"                    # compound did NOT fire (no marker 999)
        @test _isapply(flux["args"][1])            # its arg is the surviving reference
        @test flux["args"][1]["name"] == "flux_prod"
        @test _emit("opacity_negative") ==
            read(conf("opacity_negative", "emitted.esm"), String)
    end

    # -----------------------------------------------------------------------
    # opacity_priority_shadowing (§9.6.4 rule 4): the silent divergence — the
    # high-priority compound rule does NOT fire; a lower-priority generic rule
    # DOES, binding the surviving reference whole.
    # -----------------------------------------------------------------------
    @testset "opacity_priority_shadowing: generic fires, compound silently does not" begin
        loaded = _load("opacity_priority_shadowing")
        d = loaded
        flux = _normj(_ool_defrhs(d["models"]["m"], "flux"))
        # The generic rule fired and wrote a reference to itself (esm-spec
        # §9.6.3 constraint 7), binding the surviving reference WHOLE.
        @test _isapply(flux) && flux["name"] == "generic"
        @test _isapply(flux["bindings"]["f"]) && flux["bindings"]["f"]["name"] == "flux_prod"
        @test _normj(d["models"]["m"]["operators"]["generic"]["body"])["args"][1] == 1  # NOT compound 999
        @test _emit("opacity_priority_shadowing") ==
            read(conf("opacity_priority_shadowing", "emitted.esm"), String)
    end

    # -----------------------------------------------------------------------
    # flatten_registry_merge (§9.6.4 rule 7, §10.7): dedup + owner-path rename.
    # -----------------------------------------------------------------------
    @testset "flatten_registry_merge: dedup + deterministic collision rename" begin
        loaded = _load("flatten_registry_merge")
        root, merged = flatten_template_registries(loaded)
        @test Set(keys(merged)) == Set(["sten", "A.s", "B.s"])     # dedup + rename
        @test _normj(merged["sten"]["body"]) == Dict("op" => "*", "args" => Any[2, "f"])
        # references rewritten in lockstep
        @test _ool_defrhs(root["models"]["A"], "za")["name"] == "A.s"
        @test _ool_defrhs(root["models"]["B"], "zb")["name"] == "B.s"
        @test _ool_defrhs(root["models"]["A"], "ya")["name"] == "sten"
        @test _ool_defrhs(root["models"]["B"], "yb")["name"] == "sten"
        # per-component blocks surrendered to the merged registry
        @test !haskey(root["models"]["A"], "operators")
        @test !haskey(root["models"]["B"], "operators")
        # The typed FlattenedSystem carries the same merged registry as a
        # first-class field (esm-libraries-spec §4.7.5 step 4).
        flat = EarthSciAST.flatten(EarthSciAST.load_path(conf("flatten_registry_merge", "fixture.esm")))
        @test Set(keys(flat.template_registry)) == Set(["sten", "A.s", "B.s"])
    end

    # -----------------------------------------------------------------------
    # flatten_registry_order (§9.6.4 rule 7, §10.7; esm-libraries-spec §4.7.5
    # step 4): the merged registry's ORDER, pinned byte for byte (the golden is
    # shared with the other bindings). Components are declared out of
    # alphabetical order (Zulu, Alpha, Mike), authored entries out of
    # alphabetical order, and Zulu materializes two imported entries, which
    # follow its authored ones sorted by UTF-8 bytes. The colliding `s` that
    # Zulu and Mike carry identically is ONE entry named after Zulu, the first
    # owner in document order.
    # -----------------------------------------------------------------------
    @testset "flatten_registry_order: document order, emit's block order" begin
        p = conf("flatten_registry_order", "fixture.esm")
        flat = EarthSciAST.flatten(EarthSciAST.load_path(p))
        emitted = emit_esm_string(
            OrderedDict{String, Any}(
                "operators" => OrderedDict{String, Any}(flat.template_registry)
            )
        )
        @test emitted == read(conf("flatten_registry_order", "flattened_registry.esm"), String)
        @test collect(keys(flat.template_registry)) == ["Zulu.s", "Alpha.s", "aa", "lib_a", "lib_z"]
    end

    # -----------------------------------------------------------------------
    # flatten_closes_join_names (§10.7; esm-libraries-spec §4.7.5 step 2): a
    # body's `join` clauses name component variables the body reads nowhere
    # else (an overlap gate's envelope factors, an `on` clause's key columns).
    # Closing makes them parameters, like the body's variable leaves, so each
    # component's reference binds its own (`Alpha.bW`, `Beta.bW`) and the two
    # components' identical blocks merge into one entry each. Expanding the
    # flattened system gives the expansion the component-scoped bodies gave
    # (the `flattened_expanded.esm` golden, written before bodies were closed).
    # -----------------------------------------------------------------------
    @testset "flatten_closes_join_names: join names are closed like leaves" begin
        d = "flatten_closes_join_names"
        flat = EarthSciAST.flatten(EarthSciAST.load_path(conf(d, "fixture.esm")))
        emitted = emit_esm_string(
            OrderedDict{String, Any}(
                "operators" => OrderedDict{String, Any}(flat.template_registry)
            )
        )
        @test emitted == read(conf(d, "flattened_registry.esm"), String)
        @test collect(flat.template_registry["matches"]["params"]) == ["tbl_year", "want"]
        x = EarthSciAST.expand_flattened_refs(flat)
        eqs = Any[
            OrderedDict{String, Any}(
                "lhs" => EarthSciAST.serialize_expression(eq.lhs),
                "rhs" => EarthSciAST.serialize_expression(eq.rhs)
            ) for eq in x.equations
        ]
        @test emit_esm_string(OrderedDict{String, Any}("equations" => eqs)) ==
            read(conf(d, "flattened_expanded.esm"), String)
    end

    # -----------------------------------------------------------------------
    # flatten_registry_merge_transitive (§9.6.4 rule 7, §10.7): TWO models in
    # ONE document import the same rule library. `interior_stencil` folds
    # differently per model (B rebinds its free `inv_dx`) and collides; the
    # byte-identical `outer_stencil` that REFERENCES it must collide too — a
    # single deduped `outer_stencil` would carry a reference to a name the
    # merged registry no longer holds, and expansion would fail with
    # `apply_expression_template_unknown_template` naming a transitively
    # imported stencil no model ever mentioned.
    # -----------------------------------------------------------------------
    @testset "flatten_registry_merge_transitive: collisions propagate along refs" begin
        dir = "flatten_registry_merge_transitive"
        _names(x) = EarthSciAST._collect_apply_names!(String[], x)
        loaded = _load(dir)
        root, merged = flatten_template_registries(loaded)
        @test Set(keys(merged)) == Set(
            [
                "A.interior_stencil", "A.outer_stencil", "A.d_x_rule",
                "B.interior_stencil", "B.outer_stencil", "B.d_x_rule",
            ]
        )
        # The rule's firing wrote a reference to the rule (esm-spec §9.6.3
        # constraint 7), whose body references the wrapper: it renames with it.
        @test _names(merged["A.d_x_rule"]["body"]) == ["A.outer_stencil"]
        @test _names(merged["B.d_x_rule"]["body"]) == ["B.outer_stencil"]
        # Each owner's wrapper reaches its OWN leaf, never the other model's.
        @test _names(merged["A.outer_stencil"]["body"]) == ["A.interior_stencil"]
        @test _names(merged["B.outer_stencil"]["body"]) == ["B.interior_stencil"]
        # Component reference sites follow in lockstep.
        @test _names(root["models"]["A"]["equations"]) == ["A.d_x_rule"]
        @test _names(root["models"]["B"]["equations"]) == ["B.d_x_rule"]

        # The executing path: the typed FlattenedSystem's registry agrees, and
        # every surviving reference resolves against it, so `expand_flattened_refs`
        # does not throw.
        flat = EarthSciAST.flatten(EarthSciAST.load_path(conf(dir, "fixture.esm")))
        @test Set(keys(flat.template_registry)) == Set(keys(merged))
        @test EarthSciAST.expand_flattened_refs(flat) isa EarthSciAST.FlattenedSystem
    end

    # -----------------------------------------------------------------------
    # The plain multi-model regression: N IDENTICAL models in one document.
    # Nothing collides in the authored registries, but `flatten` COMPONENT-SCOPES
    # each carried body's free variables (§10.7), so every body mentioning a
    # component variable becomes per-component distinct and renames. Before the
    # fix the reference sites did not follow and even the FIRST model's
    # references dangled — though that same model loaded and ran on its own.
    # Also asserts the two models stay independent: no equation of one reaches
    # into the other's namespace.
    # -----------------------------------------------------------------------
    @testset "multi-model: identical models each resolve their own registry" begin
        dir = "flatten_registry_merge_transitive"
        raw = JSON3.read(read(conf(dir, "fixture.esm"), String))
        mktempdir() do d
            for lib in ("stencil_lib.esm", "rule_lib.esm")
                cp(conf(dir, lib), joinpath(d, lib))
            end
            doc = Dict{String, Any}(String(k) => v for (k, v) in pairs(raw))
            # B becomes a byte-identical twin of A. Flatten closes every body
            # (esm-spec §10.7): its free names become parameters each reference
            # binds in its own scope, so the twins share one entry per template.
            doc["models"] = Dict{String, Any}(
                "A" => raw["models"]["A"],
                "B" => raw["models"]["A"]
            )
            path = joinpath(d, "twins.esm")
            open(io -> JSON3.write(io, doc), path, "w")
            flat = EarthSciAST.flatten(EarthSciAST.load_path(path))
            @test Set(keys(flat.template_registry)) ==
                Set(["interior_stencil", "outer_stencil", "d_x_rule"])
            expanded = EarthSciAST.expand_flattened_refs(flat)
            # Twin models ⇒ twin equation sets, modulo the namespace prefix.
            _ser(eq) = JSON3.write(EarthSciAST.serialize_expression(eq.lhs)) * "~" *
                JSON3.write(EarthSciAST.serialize_expression(eq.rhs))
            eqs = Set(_ser(eq) for eq in expanded.equations)
            a_eqs = [s for s in eqs if occursin("A.", s)]
            @test !isempty(a_eqs)
            @test all(replace(s, "A." => "B.") in eqs for s in a_eqs)
        end
    end

    # -----------------------------------------------------------------------
    # flatten_registry_merge_transitive/fixture_twins.esm (§9.6.4 rule 7,
    # §10.7): the CLOSING PRECONDITION, with BOTH halves pinned side by side.
    # Two byte-identical models import the same rule library;
    # `interior_stencil`'s body references the free name `inv_dx`, a model-local
    # parameter that denotes a DIFFERENT variable in each model.
    #
    #   - `flatten_template_registries` is the UNION half only, over the
    #     un-namespaced component view — the surface all five bindings share.
    #     Identical bodies dedupe under their bare names; the returned pair is
    #     self-consistent with the un-namespaced document, and the bodies keep
    #     their free `inv_dx`.
    #   - the executing `flatten` composes the §10.7 CLOSING with that merge:
    #     `inv_dx` becomes a parameter of `interior_stencil` (and, through the
    #     nested references, of `outer_stencil` and `d_x_rule`), which each
    #     model's references bind to its own `A.inv_dx` / `B.inv_dx`. The closed
    #     bodies are identical and are kept once, correct for both models.
    # -----------------------------------------------------------------------
    @testset "registry merge: union half vs. scoping∘merge" begin
        dir = "flatten_registry_merge_transitive"
        _names(x) = EarthSciAST._collect_apply_names!(String[], x)
        loaded = _load(dir, "fixture_twins.esm")
        root, merged = flatten_template_registries(loaded)
        # Union half: dedup under the bare names.
        @test Set(keys(merged)) == Set(["interior_stencil", "outer_stencil", "d_x_rule"])
        @test _names(merged["outer_stencil"]["body"]) == ["interior_stencil"]
        @test _names(root["models"]["A"]["equations"]) == ["d_x_rule"]
        @test _names(root["models"]["B"]["equations"]) == ["d_x_rule"]
        # …and the free variable is NOT component-scoped by that surface.
        body = JSON3.write(merged["interior_stencil"]["body"])
        @test occursin("\"inv_dx\"", body)
        @test !occursin("A.inv_dx", body) && !occursin("B.inv_dx", body)

        # closing ∘ merge: one closed entry per template, `inv_dx` a parameter
        # each model's references bind to its own variable.
        flat = EarthSciAST.flatten(EarthSciAST.load_path(conf(dir, "fixture_twins.esm")))
        @test Set(keys(flat.template_registry)) ==
            Set(["interior_stencil", "outer_stencil", "d_x_rule"])
        @test all(n -> "inv_dx" in flat.template_registry[n]["params"], keys(flat.template_registry))
        rhs = join((JSON3.write(EarthSciAST.serialize_expression(eq.rhs)) for eq in flat.equations), "\n")
        @test occursin("\"inv_dx\":\"A.inv_dx\"", rhs) && occursin("\"inv_dx\":\"B.inv_dx\"", rhs)
        @test EarthSciAST.expand_flattened_refs(flat) isa EarthSciAST.FlattenedSystem
    end

    # -----------------------------------------------------------------------
    # Idempotency property over every new emit fixture (RFC §12 gate 2).
    # -----------------------------------------------------------------------
    @testset "emit ∘ load byte-wise fixed point (all emit fixtures)" begin
        for dir in [
                "emit_materialized_registry", "emit_rename_dotted_keys",
                "rewrite_in_template_body", "opacity_negative",
                "opacity_priority_shadowing", "rule_writes_reference",
                "template_instance_variants", "opacity_rule_replacement",
                "unlowered_in_template_body",
            ]
            s1 = _emit(dir)
            s2 = emit_esm_string(emit_document(JSON3.read(s1), conf(dir)))
            @test s1 == s2
        end
    end

    # -----------------------------------------------------------------------
    # Typed save == raw emit_document, byte-identically (esm-spec §9.6.4 rule 5
    # / R1): `apply_expression_template` references survive into the typed IR and
    # the per-component registries ride on the EsmFile, so the canonical typed
    # serialization is byte-identical to the raw `emit_document` path AND to the
    # committed `emitted.esm` golden. Also asserts the typed EsmFile actually
    # carries the surviving references (not the Expand-stripped form).
    # -----------------------------------------------------------------------
    @testset "typed save is reference-preserving, byte-identical to emit_document" begin
        for dir in [
                "emit_materialized_registry", "emit_rename_dotted_keys",
                "rewrite_in_template_body", "opacity_negative",
                "opacity_priority_shadowing", "rule_writes_reference",
                "template_instance_variants", "opacity_rule_replacement",
                "unlowered_in_template_body",
            ]
            f = EarthSciAST.load_path(conf(dir, "fixture.esm"))
            @test f.component_templates !== nothing        # registries survive into typed IR
            typed_bytes = emit_esm_string(serialize_esm_file(f))
            raw_bytes = emit_esm_string(
                emit_document(
                    JSON3.read(read(conf(dir, "fixture.esm"), String)), conf(dir)
                )
            )
            golden = read(conf(dir, "emitted.esm"), String)
            @test typed_bytes == raw_bytes            # typed save == raw emit
            @test typed_bytes == golden               # == the committed golden
        end
        # A template-LIBRARY file round-trips to itself (authored declarations
        # survive verbatim, §9.6.4 rule 5): the top-level registry is preserved.
        lib = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", "template_import_lib.esm")
        if isfile(lib)
            lf = EarthSciAST.load_path(lib)
            @test lf.expression_templates !== nothing
            @test !isempty(lf.expression_templates)
        end
    end

    # -----------------------------------------------------------------------
    # Gate (d) — differential build (RFC §12 gate 3). The reference-aware
    # tree-walk build (references ALWAYS carried through flatten, expanded at
    # the build boundary against the merged `template_registry` — THE default
    # path) MUST be bit-identical to (a) the `expand_flattened_refs` boundary
    # utility's Expand image (RFC §7.7 "Expand at your boundary") and (b) the
    # `compiler=:interpreter` reference build. Compares the built
    # `f!(du,u,p,t)` on several random
    # states — a stronger check than comparing only the solved trajectory (it
    # pins the RHS everywhere). The 3-axis 7×7×7
    # `tests/bench/transport_3axis_7cubed.esm` reference-heavy fixture is the
    # committed measurement stack (§12).
    # -----------------------------------------------------------------------
    @testset "gate (d): reference-aware build ≡ Expand build (bit-identical f!)" begin
        F = joinpath(TESTUTILS_REPO_ROOT, "tests", "bench", "transport_3axis_7cubed.esm")
        if isfile(F)
            f = EarthSciAST.load_path(F)
            @test f.component_templates !== nothing               # references survive load
            flat_fast = EarthSciAST.flatten(f)                    # references reach the build
            @test !isempty(flat_fast.template_registry)           # merged registry carried
            f1!, u01, p1, _t1, vm1 = EarthSciAST.Internal.build(flat_fast)
            # The shared boundary utility: Expand the FlattenedSystem in place
            # of the build-entry expansion — the consumer-side fallback path.
            flat_exp = EarthSciAST.expand_flattened_refs(flat_fast)
            f2!, u02, p2, _t2, vm2 = EarthSciAST.Internal.build(flat_exp)
            @test vm1 == vm2
            n = length(u01)
            # Deterministic, varied probe vectors (no RNG dependency).
            _probe(s) = Float64[sin(0.6k + 1.7s) + 0.3cos(0.31k - s) for k in 1:n]
            for s in (1, 7, 42)
                u = _probe(s)
                du1 = zeros(n); du2 = zeros(n)
                f1!(du1, u, p1, 0.3)
                f2!(du2, u, p2, 0.3)
                @test du1 == du2                                  # bit-identical RHS
            end
            # And bit-identical to the per-cell reference evaluator.
            f3!, u03, p3, _t3, _vm3 = EarthSciAST.Internal.build(
                flat_fast; compiler = :interpreter
            )
            u = _probe(1)
            du1 = zeros(n); du3 = zeros(n)
            f1!(du1, u, p1, 0.3); f3!(du3, u, p3, 0.3)
            @test du1 == du3
        end
    end
    # -----------------------------------------------------------------------
    # `expand_flattened_refs` covers EVERY expression-bearing POSITION, not just
    # the equations. From esm 1.0.0 an observed unknown's body IS an equation, so
    # the position that remains on a variable is a parameter update's `when`
    # trigger and its `expression` value form (esm-spec §5.4) — and the flattener
    # namespaces those before partitioning the variable into a bucket, so a
    # consumer promised the Option-A image (RFC §7.7 "Expand at your boundary")
    # must not find an Option-B node in one. Also pins memo-on ≡ memo-off, the
    # sharing invariant item (2) rests on: the expansion is a pure function of
    # (template, bindings, registry), so reusing one site's result at another is
    # a DAG, never a different tree.
    # -----------------------------------------------------------------------
    @testset "expand_flattened_refs: equations and parameter updates, memo on ≡ off" begin
        OD = EarthSciAST.OrderedDict
        # A real FlattenedSystem to inherit the un-exercised fields from; its
        # own registry is empty, so everything under test is injected below.
        base = mktempdir() do d
            path = joinpath(d, "trivial.esm")
            open(
                io -> JSON3.write(
                    io, Dict{String, Any}(
                        "esm" => "2.0.0",
                        "metadata" => Dict{String, Any}("name" => "trivial"),
                        "models" => Dict{String, Any}(
                            "m" => Dict{String, Any}(
                                "variables" => Dict{String, Any}(
                                    "c" => Dict{String, Any}(
                                        "type" => "unknown", "units" => "1",
                                        "default" => 1.0
                                    )
                                ),
                                "equations" => Any[
                                    Dict{String, Any}(
                                        "lhs" => Dict{String, Any}(
                                            "op" => "D", "args" => Any["c"],
                                            "wrt" => "t"
                                        ),
                                        "rhs" => Dict{String, Any}("op" => "-", "args" => Any["c"])
                                    ),
                                ]
                            )
                        )
                    )
                ),
                path, "w"
            )
            EarthSciAST.flatten(EarthSciAST.load_path(path))
        end
        @test isempty(base.template_registry)

        reg = Dict{String, Any}(
            "scale" => Dict{String, Any}(
                "params" => Any["a"],
                "body" => Dict{String, Any}("op" => "*", "args" => Any["a", 2])
            )
        )
        _apply(v) = EarthSciAST.OpExpr(
            "apply_operator",
            EarthSciAST.ASTExpr[]; name = "scale",
            bindings = Dict{String, EarthSciAST.ASTExpr}("a" => EarthSciAST.VarExpr(v))
        )
        # A parameter whose update carries the reference in its VALUE form, and
        # one that carries it in the `when` TRIGGER: both are Expression
        # positions and both must be expanded.
        _pvar(u; kw...) = EarthSciAST.ModelVariable(
            EarthSciAST.ParameterVariable;
            update = u, kw...
        )
        upd_expr = EarthSciAST.ParameterUpdate(
            "condition";
            when = EarthSciAST.VarExpr("m.c"), expression = _apply("m.c")
        )
        upd_when = EarthSciAST.ParameterUpdate(
            "condition";
            when = _apply("m.c"), expression = EarthSciAST.VarExpr("m.c")
        )

        flat = EarthSciAST.FlattenedSystem(
            base;
            template_registry = reg,
            parameters = OD{String, EarthSciAST.ModelVariable}(
                "m.p" => _pvar(upd_expr),
                "m.d" => _pvar(upd_when; shape = Any["x"])
            ),
            equations = EarthSciAST.Equation[
                EarthSciAST.Equation(base.equations[1].lhs, _apply("m.c")),
            ],
            discrete_parameters = OD{String, EarthSciAST.ModelVariable}(
                "m.p" => _pvar(upd_expr)
            ),
            field_ics = Pair{String, EarthSciAST.ASTExpr}["m.c" => _apply("m.c")],
            continuous_events = EarthSciAST.ContinuousEvent[
                EarthSciAST.ContinuousEvent(
                    EarthSciAST.ASTExpr[_apply("m.c")],
                    EarthSciAST.AffectEquation[EarthSciAST.AffectEquation("m.c", _apply("m.c"))]
                ),
            ],
            discrete_events = EarthSciAST.DiscreteEvent[
                EarthSciAST.DiscreteEvent(
                    EarthSciAST.ConditionTrigger(_apply("m.c")),
                    EarthSciAST.AffectEquation[EarthSciAST.AffectEquation("m.c", _apply("m.c"))]
                ),
            ]
        )

        _hasapply(e) = e === nothing ? false : begin
                hit = false
                EarthSciAST.foreach_subexpr(
                    x -> (
                        hit |= x isa EarthSciAST.OpExpr &&
                        x.op == "apply_operator"
                    ), e
                )
                hit
            end
        _updapply(v) = v.update === nothing ? false :
            any(r -> _hasapply(r.when) || _hasapply(r.expression), v.update)

        # Precondition: the reference really is in both update positions and in
        # the equation before expansion.
        @test _updapply(flat.parameters["m.p"])
        @test _updapply(flat.parameters["m.d"])
        @test _hasapply(flat.equations[1].rhs)

        _buckets(f) = (f.state_variables, f.parameters, f.observed_variables)
        for memo in (nothing, Dict{Tuple{String, String}, EarthSciAST.OpExpr}())
            ex = EarthSciAST.expand_flattened_refs(flat; memo = memo)
            for b in _buckets(ex), (_, v) in b
                @test !_updapply(v)
            end
            @test !_hasapply(ex.equations[1].rhs)
            # …and each expansion is the template body with `a := m.c`.
            @test EarthSciAST.serialize_expression(ex.parameters["m.p"].update[1].expression) ==
                EarthSciAST.serialize_expression(ex.parameters["m.d"].update[1].when)
            # Non-expression fields survive the rebuild.
            @test ex.parameters["m.d"].type == EarthSciAST.ParameterVariable
            @test ex.parameters["m.d"].shape == Any["x"]
            @test ex.parameters["m.d"].update[1].kind == "condition"
            # A variable with nothing to expand is passed through BY IDENTITY.
            @test ex.state_variables["m.c"] === base.state_variables["m.c"]
            # Field initial conditions and events are expanded too, and the
            # subset map holds the same expanded variable as its parent.
            @test !_hasapply(only(ex.field_ics).second)
            cev = only(ex.continuous_events)
            @test !_hasapply(only(cev.conditions)) && !_hasapply(only(cev.affects).rhs)
            dev = only(ex.discrete_events)
            @test !_hasapply(dev.trigger.expression) && !_hasapply(only(dev.affects).rhs)
            @test ex.discrete_parameters["m.p"] === ex.parameters["m.p"]
        end
        _serupd(v) = Any[
            [
                EarthSciAST.serialize_expression(r.when),
                EarthSciAST.serialize_expression(r.expression),
            ]
                for r in (v.update === nothing ? [] : v.update)
        ]
        _ser(f) = JSON3.write(
            Any[Any[[k, _serupd(v)] for (k, v) in b] for b in _buckets(f)]
        ) * "~" * JSON3.write(
            Any[
                EarthSciAST.serialize_expression(eq.rhs)
                    for eq in f.equations
            ]
        )
        @test _ser(EarthSciAST.expand_flattened_refs(flat; memo = nothing)) ==
            _ser(EarthSciAST.expand_flattened_refs(flat))

        # The model walk reaches every expression site too: events, guesses
        # and expression bounds as well as equations and update rules.
        m = EarthSciAST.Model(
            Dict{String, EarthSciAST.ModelVariable}(
                "c" => EarthSciAST.ModelVariable(EarthSciAST.UnknownVariable; ub = _apply("c")),
            ),
            EarthSciAST.Equation[EarthSciAST.Equation(EarthSciAST.VarExpr("c"), _apply("c"))];
            continuous_events = EarthSciAST.ContinuousEvent[
                EarthSciAST.ContinuousEvent(
                    EarthSciAST.ASTExpr[_apply("c")],
                    EarthSciAST.AffectEquation[EarthSciAST.AffectEquation("c", _apply("c"))]
                ),
            ],
            guesses = Dict{String, Union{Float64, EarthSciAST.ASTExpr}}("c" => _apply("c"))
        )
        EarthSciAST._expand_model_refs!(m, reg)
        @test !_hasapply(only(m.equations).rhs)
        @test !_hasapply(m.variables["c"].ub)
        @test !_hasapply(m.guesses["c"])
        mev = only(m.continuous_events)
        @test !_hasapply(only(mev.conditions)) && !_hasapply(only(mev.affects).rhs)
        # One memo serves every site: the four identical applications share
        # one expanded root.
        @test only(m.equations).rhs === m.guesses["c"] === only(mev.conditions)
    end

    # -----------------------------------------------------------------------
    # Expanding an `_expansion_copy` (the copy the tree-walk build expands;
    # `validate`'s view augments one the same way, never expanding it) leaves the loaded model as it was, at
    # every site expansion rewrites in place: events, guesses and tests as well
    # as equations and variables.
    # -----------------------------------------------------------------------
    @testset "expanding an expansion copy leaves the caller's model unchanged" begin
        twice(f) = Dict(
            "op" => "apply_operator", "args" => Any[],
            "name" => "twice", "bindings" => Dict("f" => f),
        )
        doc = Dict(
            "esm" => "2.0.0",
            "metadata" => Dict("name" => "expansion_copy"),
            "models" => Dict(
                "M" => Dict(
                    "operators" => Dict(
                        "twice" => Dict(
                            "params" => ["f"],
                            "body" => Dict("op" => "*", "args" => Any[2, "f"]),
                        ),
                    ),
                    "variables" => Dict(
                        "x" => Dict("type" => "unknown", "units" => "1", "default" => 1.0),
                        "y" => Dict("type" => "unknown", "units" => "1"),
                    ),
                    "equations" => Any[
                        Dict(
                            "lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"),
                            "rhs" => Dict("op" => "-", "args" => Any["x"]),
                        ),
                        Dict("lhs" => "y", "rhs" => twice("x")),
                    ],
                    "continuous_events" => Any[
                        Dict(
                            "conditions" => Any[
                                Dict("op" => "-", "args" => Any[twice("x"), 1]),
                            ],
                            "affects" => Any[Dict("lhs" => "x", "rhs" => twice("x"))],
                        ),
                    ],
                    "guesses" => Dict("y" => twice("x")),
                ),
            ),
        )
        f = EarthSciAST.load_string(JSON3.write(doc))
        @test f.component_templates !== nothing
        snapshot() = JSON3.write(serialize_esm_file(f))
        before = snapshot()
        m = f.models["M"]
        @test _isapply(EarthSciAST.serialize_expression(only(m.continuous_events).affects[1].rhs))
        @test _isapply(EarthSciAST.serialize_expression(m.guesses["y"]))

        validate(f)
        @test snapshot() == before

        view = EarthSciAST._expansion_copy(m)
        EarthSciAST._expand_model_refs!(view, f.component_templates["models.M"])
        # The copy is expanded…
        @test !_isapply(EarthSciAST.serialize_expression(only(view.continuous_events).affects[1].rhs))
        @test !_isapply(EarthSciAST.serialize_expression(view.guesses["y"]))
        # …and the loaded model is not.
        @test snapshot() == before
        @test _isapply(EarthSciAST.serialize_expression(only(m.continuous_events).affects[1].rhs))
        @test _isapply(EarthSciAST.serialize_expression(m.guesses["y"]))
    end
end
