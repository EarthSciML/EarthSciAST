# Tests for esm-spec §9.7 — template-library files, expression_template_imports,
# and load-time metaparameters (docs/content/rfcs/template-library-imports.md;
# esm-libraries-spec §2.1c). Drives the shared conformance fixtures under
# tests/conformance/expression_templates/ and the resolver-level invalid
# fixtures under tests/invalid/template_imports/.

using Test
using JSON3
using EarthSciAST
using EarthSciAST: lower_expression_templates, resolve_template_machinery,
    reject_template_imports_pre_v08, ExpressionTemplateError,
    MAX_TEMPLATE_EXPANSION_DEPTH, serialize_esm_file, IntExpr, OpExpr,
    _url_join, _url_normalize, _url_dirname, _remove_dot_segments,
    require_meta_expr, eval_meta_expr

include("testutils.jl")  # TESTUTILS_REPO_ROOT + _normj

@testset "template-library imports + metaparameters (esm-spec §9.7)" begin
    repo_root = TESTUTILS_REPO_ROOT
    conf(parts...) = joinpath(
        repo_root, "tests", "conformance",
        "expression_templates", parts...
    )
    invalid_dir = joinpath(repo_root, "tests", "invalid", "template_imports")

    # Raw §9.7 pipeline (resolve → lower → Expand). esm-spec §9.6.4 Option B:
    # `lower_expression_templates` now PRESERVES surviving references; the
    # Option-A expanded image (the `expanded*.esm` oracle, §9.6.4 rule 2 / §9.6.7
    # bridge gate) is `Expand ∘ lower`.
    function _expand_raw(path)
        raw = JSON3.read(read(path, String))
        resolved = resolve_template_machinery(raw, dirname(path))
        out = lower_expression_templates(resolved === nothing ? raw : resolved)
        return _normj(EarthSciAST.Expand(out))
    end
    # The reference-PRESERVING loaded form (no Expand) — for asserting Option-B
    # surviving-reference / registry behavior directly.
    function _load_raw(path)
        raw = JSON3.read(read(path, String))
        resolved = resolve_template_machinery(raw, dirname(path))
        out = lower_expression_templates(resolved === nothing ? raw : resolved)
        return _normj(out)
    end
    _golden(path) = _normj(JSON3.read(read(path, String)))

    # esm 1.0.0: an observed unknown's defining right-hand side is an ordinary
    # bare-variable-LHS EQUATION, not a field on the declaration (esm-spec
    # §6.3.1). These are RAW (unparsed) documents, so the lookup is by hand.
    function _defrhs(doc, model::AbstractString, name::AbstractString)
        eqs = doc["models"][model]["equations"]
        for eq in eqs
            get(eq, "lhs", nothing) == name && return eq["rhs"]
        end
        error("no defining equation for '$name' in model '$model'")
    end

    _err_code(f) = try
        f()
        nothing
    catch e
        e isa ExpressionTemplateError ? e.code : rethrow(e)
    end

    @testset "import_smoke: the §9.7.8 four-file layering" begin
        # Raw pipeline matches the golden byte-for-byte structurally.
        @test _expand_raw(conf("import_smoke", "fixture.esm")) ==
            _golden(conf("import_smoke", "expanded.esm"))

        # Typed happy path: index sets merged and folded at the edge bindings.
        f = EarthSciAST.load_path(conf("import_smoke", "fixture.esm"))
        @test f isa EarthSciAST.EsmFile
        EarthSciAST._expand_refs!(f)   # rule firings write references (esm-spec §9.6.3 constraint 7); check what they denote
        @test f.index_sets["lon"].size == 288
        @test f.index_sets["lat"].size == 181
        # D(c, wrt: lon) lowered to the makearray rule body; D(c, wrt: t) not.
        eq = f.models["Advection"].equations[1]
        @test eq.lhs.op == "D"
        @test eq.rhs.args[2].op == "makearray"
    end

    @testset "faq_int_ratio_golden: §5.5.3.1 rule 1 on the AST-golden path" begin
        # Guards the AST-GOLDEN pathway (resolve_template_machinery →
        # lower_expression_templates → canonical write), which never calls
        # `expression_from_json`. A `coord` template body cos(pi·aggregate((i−1/2)·(1/8)))
        # is expanded so an integer ratio {op:/,args:[1,8]} lands inside a nested,
        # float-heavy aggregate `expr`. JSON3's structural number inference widens
        # those bare integer tokens to Float64; `lower_expression_templates` now
        # narrows integral Int64-representable Float64 in `args` positions back to
        # integers (CONFORMANCE_SPEC §5.5.3.1 rule 1), so the emitted golden is
        # `[1,8]` — byte-identical with Python/Rust/TS/Go.
        fixture = conf("faq_int_ratio_golden", "fixture.esm")

        # (a) The fixture actually exercises the bug: the raw JSON3 reader widens
        # the in-aggregate ratio to `1.0/8.0` while the standalone dx=1/8 stays
        # integer (the inside-vs-outside smoking gun).
        raw_bytes = JSON3.write(JSON3.read(read(fixture, String)))
        @test occursin("[1.0,8.0]", raw_bytes)   # JSON3 widened inside the aggregate
        @test occursin("[1,8]", raw_bytes)        # standalone dx=1/8 stayed integer

        # (b) The expanded tree matches the committed golden structurally.
        tree = _expand_raw(fixture)
        @test tree == _golden(conf("faq_int_ratio_golden", "expanded.esm"))

        # (c) Byte-level: no float promotion survives into the emitted
        # expression subtree (scoped to the expression — NOT the whole document,
        # whose metadata prose legitimately spells the literal `[1.0,8.0]`), and
        # the in-aggregate ratio operands are narrowed to Int64 (like the
        # standalone dx), so inside and outside now agree.
        c0 = _defrhs(tree, "M", "c0")
        @test !occursin("1.0", JSON3.write(c0))   # no widened float in the subtree
        agg_ratio = c0["args"][1]["args"][2]["expr"]["args"][2]  # {op:/,args:[1,8]}
        @test agg_ratio["op"] == "/"
        @test agg_ratio["args"][1] isa Int64 && agg_ratio["args"][2] isa Int64
        @test agg_ratio["args"][1] == 1 && agg_ratio["args"][2] == 8
        dx = _defrhs(tree, "M", "dx")
        @test dx["args"][1] isa Int64 && dx["args"][2] isa Int64

        # (d) Value preservation: 1/8 is true float division = 0.125.
        f = EarthSciAST.load_path(fixture)
        dxv = observed_definition(f.models["M"], "dx")
        @test EarthSciAST.evaluate_expr(dxv, Dict{String, Float64}()) == 0.125
    end

    @testset "import_diamond: deep-equal dedup at first occurrence" begin
        @test _expand_raw(conf("import_diamond", "fixture.esm")) ==
            _golden(conf("import_diamond", "expanded.esm"))
        f = EarthSciAST.load_path(conf("import_diamond", "fixture.esm"))
        @test f.index_sets["cells"].size == 10   # NC default, deduped once
    end

    @testset "effective order: import order pins the tie-break, priority flips it" begin
        @test _expand_raw(conf("import_order_determinism", "fixture_import_order.esm")) ==
            _golden(conf("import_order_determinism", "expanded_import_order.esm"))
        @test _expand_raw(conf("import_order_determinism", "fixture_priority_override.esm")) ==
            _golden(conf("import_order_determinism", "expanded_priority_override.esm"))
        # Winner sanity, independent of the goldens: earlier import wins the
        # equal-priority tie (2*x); explicit priority 10 out-ranks it (5*x).
        d1 = _expand_raw(conf("import_order_determinism", "fixture_import_order.esm"))
        @test _defrhs(d1, "M", "y")["args"][1] == 2
        d2 = _expand_raw(conf("import_order_determinism", "fixture_priority_override.esm"))
        @test _defrhs(d2, "M", "y")["args"][1] == 5
    end

    @testset "valid suite: library file + minimal consumer" begin
        # A model-less template-library document loads (esm-spec §9.7.1);
        # round-trip strips every §9.7 construct, leaving the folded registry.
        lib = EarthSciAST.load_path(
            joinpath(
                repo_root, "tests", "valid",
                "template_import_lib.esm"
            )
        )
        @test lib.models === nothing
        @test lib.index_sets["cells"].size == 8   # size "N" folded by default
        # Loader-API binding overrides the default on the library itself.
        lib12 = EarthSciAST.load_path(
            joinpath(repo_root, "tests", "valid", "template_import_lib.esm");
            metaparameters = Dict("N" => 12)
        )
        @test lib12.index_sets["cells"].size == 12

        # esm-spec §9.6.4 Option B: references survive by default; pin the
        # Option-A expanded image with `expanded_file`.
        m = EarthSciAST.expanded_file(
            EarthSciAST.load_path(
                joinpath(
                    repo_root, "tests", "valid",
                    "template_import_minimal.esm"
                )
            )
        )
        @test m.index_sets["cells"].size == 8     # §9.7.5 merge into consumer
        y = observed_definition(m.models["M"], "y")
        @test y isa OpExpr && y.op == "*"
        @test y.args[2] isa IntExpr && y.args[2].value == 8
    end

    @testset "metaparameter_resolutions: subsystem-ref bindings (§9.7.6 site 3)" begin
        for (wrapper, golden, n) in [
                ("wrapper_n4.esm", "expanded_n4.esm", 4),
                ("wrapper_n8.esm", "expanded_n8.esm", 8),
            ]
            f = EarthSciAST.load_path(conf("metaparameter_resolutions", wrapper))
            sub = f.models["Sweep"].subsystems["Problem"]
            # Expression position: bare "N" substituted as an integer literal.
            @test observed_definition(sub, "npts") isa IntExpr
            @test observed_definition(sub, "npts").value == n
            # Expression-position division stays an AST division (no folding).
            half = observed_definition(sub, "half")
            @test half isa OpExpr && half.op == "/"
            @test half.args[1].value == n
            # Structural site: the aggregate dense range folded exactly.
            ramp = observed_definition(sub, "ramp")
            @test ramp.op == "faq"
            @test ramp.ranges["i"] == [1, div(n, 2)]
            # Typed round-trip matches the golden.
            @test _normj(serialize_esm_file(f)) ==
                _golden(conf("metaparameter_resolutions", golden))
        end
    end

    @testset "import_rename_two_instances: one library, two prefixed instances (§9.7.7)" begin
        @test _expand_raw(conf("import_rename_two_instances", "fixture.esm")) ==
            _golden(conf("import_rename_two_instances", "expanded.esm"))
        f = EarthSciAST.load_path(conf("import_rename_two_instances", "fixture.esm"))
        EarthSciAST._expand_refs!(f)   # rule firings write references (esm-spec §9.6.3 constraint 7); check what they denote
        # Transitive rename: the index set arrives per instance and the sizes
        # come from each edge's own bindings.
        @test f.index_sets["fine.x"].size == 16
        @test f.index_sets["coarse.x"].size == 8
        # Each renamed rule instance fired only on its own axis (`wrt` in the
        # match pattern followed the index-set rename).
        eqf = f.models["TwoGrids"].equations[1]
        @test eqf.rhs.op == "makearray"
        @test eqf.rhs.values[1].ranges["i"] == [2, 15]      # N=16 instance
        eqc = f.models["TwoGrids"].equations[2]
        @test eqc.rhs.op == "makearray"
        @test eqc.rhs.values[1].ranges["i"] == [2, 7]       # N=8 instance
    end

    @testset "import_where_rename_two_instances: §9.7.7 rename carries where.shape" begin
        @test _expand_raw(conf("import_where_rename_two_instances", "fixture.esm")) ==
            _golden(conf("import_where_rename_two_instances", "expanded.esm"))
        f = EarthSciAST.load_path(conf("import_where_rename_two_instances", "fixture.esm"))
        EarthSciAST._expand_refs!(f)   # rule firings write references (esm-spec §9.6.3 constraint 7); check what they denote
        # The where-constrained div rule registered under each prefix (its
        # `where.F.shape` rewritten x -> meshA.x / meshB.x in lockstep with the
        # index set) and fired ONLY on its own instance's field.
        @test f.index_sets["meshA.x"].size == 16
        @test f.index_sets["meshB.x"].size == 8
        va = observed_definition(f.models["TwoGrids"], "div_A")
        vb = observed_definition(f.models["TwoGrids"], "div_B")
        @test va.op == "*" && vb.op == "*"     # both div nodes lowered
        @test va.args[1].op == "/" && va.args[1].args[2].value == 16   # (1/16)*F_A
        @test vb.args[1].op == "/" && vb.args[1].args[2].value == 8    # (1/8)*F_B
        @test va.args[2].name == "F_A" && vb.args[2].name == "F_B"
    end

    @testset "import_rename_integral_axis: §9.7.7 rename carries an integral's var/bounds" begin
        # The §9.7.7 occurrence list for an `integral` rewrite rule: the rename
        # must rewrite the AXIS-NAMING scalar fields of the `match` — the
        # integration variable `var` AND a bare-axis-name `lower`/`upper` bound
        # — alongside `wrt`/`dim`. Otherwise the renamed instance keeps matching
        # the library's own axis (`var: x`), never fires on the consumer's
        # renamed one, and the integral survives lowering (unlowered_operator).
        d = _expand_raw(conf("import_rename_integral_axis", "fixture.esm"))
        @test d == _golden(conf("import_rename_integral_axis", "expanded.esm"))
        f = EarthSciAST.load_path(conf("import_rename_integral_axis", "fixture.esm"))
        @test f.index_sets["lev"].size == 4
        @test f.index_sets["lat"].size == 3
        # Each renamed rule instance fired on its OWN axis, lowering the
        # consumer's integral to the §4.3.1 prefix reduction at that instance's
        # cell measure (1/4 on lev, 1/3 on lat). Asserted on the RAW expanded
        # document, as the other four bindings do: operand POSITION inside the
        # lowered node is a property of that document (the one the golden above
        # pins), not of the typed view built over it.
        for (name, axis, n) in (("Q", "lev", 4), ("P", "lat", 3))
            agg = _defrhs(d, "Column", name)
            @test agg["op"] == "faq"
            @test agg["ranges"]["i"]["from"] == axis
            @test agg["ranges"]["j"]["from"] == axis
            measure = agg["expr"]["args"][2]
            @test measure["op"] == "/"
            @test measure["args"][1] == 1 && measure["args"][2] == n
        end
    end

    @testset "import_where_rename_unknown_index_set: bad where set after rename" begin
        # A `where` shape naming a set the library never declares stays as
        # spelled through the rename (the unmapped-name rule) and is rejected at
        # rule registration — the fix does not paper over genuine typos.
        code = _err_code(
            () ->
            EarthSciAST.load_path(conf("import_where_rename_unknown_index_set", "fixture.esm"))
        )
        @test code == "operator_constraint_unknown_index_set"
    end

    @testset "import_library_enum: a library's enum ops resolve in the library's block (§9.3)" begin
        @test _expand_raw(conf("import_library_enum", "fixture.esm")) ==
            _golden(conf("import_library_enum", "expanded.esm"))
        # Rule 3 lowers an `enum` op spelled by a parameter per template
        # instance, at load (esm-spec §9.6.4 rule 3); the golden carries it lowered.
        @test _expand_raw(conf("import_library_enum", "fixture_importer_redeclares.esm")) ==
            _golden(conf("import_library_enum", "expanded_importer_redeclares.esm"))
        # The importer's same-name enum (g_per_hp_hr = 7) does not reach the
        # library body, which keeps the library's 1; the importer's own enum ops,
        # including one bound into the template's parameter, resolve against 7.
        # Once lowered, the library body carries no load-eliminated op, so its
        # reference is not target-bearing and survives load (esm-spec §9.6.4
        # rule 1); the values are checked on its expansion (rule 2).
        f = EarthSciAST.load_path(
            conf("import_library_enum", "fixture_importer_redeclares.esm")
        )
        EarthSciAST._expand_refs!(f)
        doc = _normj(serialize_esm_file(f))
        library_body = _defrhs(doc, "Consumer", "isPerHorsepowerHour")
        @test library_body["op"] == "=="
        @test library_body["args"][2]["op"] == "const"
        @test library_body["args"][2]["value"] == 1
        @test _defrhs(doc, "Consumer", "importerCode")["value"] == 7
        caller_bound = _defrhs(doc, "Consumer", "callerBoundCode")
        @test caller_bound["args"][1]["value"] == 7
        @test caller_bound["args"][2]["value"] == 1
        # The library's own call binds `g_per_gallon`, so it keeps the library's
        # 2; a symbol the importer binds, directly or through a forwarded
        # parameter, takes the importer's 9.
        @test _defrhs(doc, "Consumer", "gallonCode")["value"] == 2
        @test _defrhs(doc, "Consumer", "importerBoundCode")["value"] == 9
        @test _defrhs(doc, "Consumer", "forwardedCode")["value"] == 9
        # An importer declaring no enums still loads the library's own call.
        f = EarthSciAST.load_path(conf("import_library_enum", "fixture.esm"))
        EarthSciAST._expand_refs!(f)
        doc = _normj(serialize_esm_file(f))
        @test _defrhs(doc, "Consumer", "gallonCode")["value"] == 2
    end

    @testset "import_library_enum_undeclared: unknown_enum reported against the library (§9.3)" begin
        for fixture in ("fixture.esm", "fixture_importer_declares.esm")
            err = try
                EarthSciAST.load_path(conf("import_library_enum_undeclared", fixture))
                nothing
            catch e
                e
            end
            @test err isa ExpressionTemplateError
            err isa ExpressionTemplateError || continue
            @test err.code == "unknown_enum"
            @test occursin("lib.esm", err.message)
            @test occursin("plus_horsepower_code", err.message)
        end
    end

    @testset "import_rebind_keyed_factors: MPAS-style free-name rebinding (§9.7.7)" begin
        @test _expand_raw(conf("import_rebind_keyed_factors", "fixture.esm")) ==
            _golden(conf("import_rebind_keyed_factors", "expanded.esm"))
        f = EarthSciAST.load_path(conf("import_rebind_keyed_factors", "fixture.esm"))
        EarthSciAST._expand_refs!(f)   # rule firings write references (esm-spec §9.6.3 constraint 7); check what they denote
        # The ragged set's keyed factors were rebound in the merged registry...
        @test f.index_sets["nz_of_row"].offsets == "meshA_count"
        @test f.index_sets["nz_of_row"].values == "meshA_cols"
        # ...and in the rule body (args and index gathers alike).
        total = observed_definition(f.models["Sparse"], "total")
        @test total.op == "faq"
        argnames = String[a.name for a in total.args]   # typed VarExpr leaves
        @test "meshA_cols" in argnames && "meshA_w" in argnames
        @test !("row_cols" in argnames)
        # Rebinding un-reserves the factor names: the consumer's own unrelated
        # `row_count` parameter coexists.
        @test f.models["Sparse"].variables["row_count"].default == 7.5
    end

    @testset "import_rename_diamond: distinct instances vs dedupe (§9.7.4 + §9.7.7)" begin
        @test _expand_raw(conf("import_rename_diamond", "fixture.esm")) ==
            _golden(conf("import_rename_diamond", "expanded.esm"))
        # Effective order = DFS post-order over the edges; the identical
        # (prefix a, NC 6) edges deduped at first occurrence, the (prefix b,
        # NC 9) edge registered as a DISTINCT instance.
        raw = JSON3.read(read(conf("import_rename_diamond", "fixture.esm"), String))
        res = resolve_template_machinery(raw, conf("import_rename_diamond"))
        @test collect(keys(res["models"]["Diamond"]["operators"])) ==
            ["a.n_cells", "a.scale_by_cells", "b.n_cells", "b.scale_by_cells"]
        # Both renamed rule instances match the axis-less scale_by_cells node;
        # the §9.6.3 equal-priority tie breaks by that order, so instance a
        # (NC = 6) wins: y = 6 * x, not 9 * x.
        d = _expand_raw(conf("import_rename_diamond", "fixture.esm"))
        @test _defrhs(d, "Diamond", "y")["args"][1] == 6
        f = EarthSciAST.load_path(conf("import_rename_diamond", "fixture.esm"))
        @test f.index_sets["a.cells"].size == 6
        @test f.index_sets["b.cells"].size == 9
    end

    @testset "metaparam_axis_name_collision: substitution is per-FIELD (§9.7.6)" begin
        # §9.7.6 substitutes a bound metaparameter name only where it occurs as a
        # bare string in an EXPRESSION position. The fixture names four
        # metaparameters after the structural string field standing beside them —
        # `lev` (the `dim`/`wrt`/`var` axis names), `max` (an operator name),
        # `flux` (a node `id`) and `continuous` (an `expect_cadence` enum value) —
        # and writes each one in an expression position too, so the golden pins
        # both halves of the split at once.
        @test _expand_raw(conf("metaparam_axis_name_collision", "fixture.esm")) ==
            _golden(conf("metaparam_axis_name_collision", "expanded.esm"))

        d = _expand_raw(conf("metaparam_axis_name_collision", "fixture.esm"))
        eqs = d["models"]["M"]["equations"]

        # NODE-HEADER fields: an operator name is not an expression position, so
        # `{"op": "max", …}` must NOT become `{"op": 3, …}` (which then dies in a
        # typed load with a raw "cannot unmarshal number into op").
        rhs0 = eqs[1]["rhs"]
        @test rhs0["op"] == "max"
        @test rhs0["id"] == "flux"
        @test rhs0["expect_cadence"] == "continuous"
        # …while the genuine expression position in the SAME node closes: the
        # skip is per-KEY, not per-NODE.
        @test rhs0["args"] == Any["c", 3]

        # AXIS fields: `dim` / `wrt` / `var` name a spatial coordinate (§4.9.1,
        # §4.2), never an expression position.
        gargs = _defrhs(d, "M", "g")["args"]
        @test gargs[1]["dim"] == "lev"
        @test gargs[2]["wrt"] == "lev"
        @test gargs[3]["var"] == "lev"
        @test gargs[4] == 4          # …the expression position beside them closes

        # And the two remaining collisions close in ordinary argument positions.
        @test _defrhs(d, "M", "s")["args"] == Any[5, 7]

        # OP-REGISTRY fields: a closed-registry id or literal enum
        # parameterizing the node's op is a name, not a value, so it is not an
        # expression position either. Each node carries a genuine expression
        # position alongside it.
        rargs = _defrhs(d, "M", "r")["args"]
        @test rargs[1]["reduce"] == "max"
        @test rargs[1]["expr"]["args"] == Any["i", 3]
        @test rargs[2]["semiring"] == "min_sum"
        @test rargs[2]["expr"]["args"] == Any["i", 6]
        @test rargs[3]["fn"] == "max"
        @test rargs[3]["args"] == Any["c", 3]
        # An open rewrite-target op's `attrs` mirror the fixed dim/side/wrt/var
        # slots, not `args` — scalar attribute NAMES, never expressions.
        @test rargs[4]["attrs"]["limiter"] == "max"
        @test rargs[4]["args"] == Any["c", 3]
    end

    @testset "metaparam_structural_field_collision: loop symbols, references, enums, units, text, map keys (§9.7.6)" begin
        # Four metaparameters are spelled like structural values: `row_id` (a
        # join key column, free text), `m` (a unit symbol), `edge` (a placement
        # tag, a comment, citation text), `ode` (an enum). Each also sits in an
        # expression position, where it closes; so does `a`, a dense range bound
        # beside the loop symbol `p` (a metaparameter spelled like a loop symbol
        # is `metaparameter_name_conflict`).
        @test _expand_raw(conf("metaparam_structural_field_collision", "fixture.esm")) ==
            _golden(conf("metaparam_structural_field_collision", "expanded.esm"))

        d = _expand_raw(conf("metaparam_structural_field_collision", "fixture.esm"))
        m = d["models"]["M"]
        @test m["system_kind"] == "ode"
        @test m["reference"] == Dict(
            "citation" => "edge", "doi" => "edge",
            "url" => "edge", "notes" => "row_id"
        )
        @test m["variables"]["u"]["default_units"] == "m"
        @test m["variables"]["u"]["location"] == "edge"
        deq = only(filter(eq -> !(eq["lhs"] isa AbstractString), m["equations"]))
        @test deq["_comment"] == "edge"
        @test deq["rhs"]["args"] == Any["c", 3]

        # A join clause's key columns and the loop symbols they are read at are
        # names; substituting them makes the document schema-invalid.
        r = _defrhs(d, "M", "r")
        @test r["output_idx"] == Any["p"]
        @test r["join"][1]["on"] == Any[Any["row_id", "row_id"]]
        @test r["join"][1]["syms"] == Any["p", "b"]
        @test r["expr"]["args"] == Any[22, 5]
        k = _defrhs(d, "M", "k")
        @test k["ranges"]["p"] == Any[1, 11]
        @test k["expr"]["args"] == Any["c", 7]

        # A map key is a declared name, not a field: variables named `source` and
        # `type` still have their guesses substituted.
        @test m["guesses"]["source"]["args"] == Any[5, 2]
        @test m["guesses"]["type"]["args"] == Any[5, 3]
        @test _defrhs(d, "M", "source")["args"] == Any["c", 22]
        @test _defrhs(d, "M", "type")["args"] == Any["c", 7]
    end

    @testset "import_rename_name_keyed_map_entries: rename never dispatches on a map entry name (§9.7.7)" begin
        # A `ranges` entry spelled `dim` still has its `from` follow the prefix,
        # and apply-node `bindings` entries spelled `units` / `dim` are
        # variable-reference positions, so their free names are rebindable
        # (esm-spec §9.7.6 map-key rule).
        d = _expand_raw(conf("import_rename_name_keyed_map_entries", "fixture.esm"))
        @test d == _golden(conf("import_rename_name_keyed_map_entries", "expanded.esm"))
        total = _defrhs(d, "M", "total")
        @test total["ranges"] == Dict("dim" => Dict("from" => "L.cells"))
        @test total["expr"]["args"][2] == Dict("op" => "*", "args" => Any["kk", "kk2"])
    end

    @testset "metaparameter substitution tables match the shared classification (§9.7.6)" begin
        # The key sets are derived from a classification of every string-capable
        # schema property (scripts/check-metaparameter-substitution-fields.py);
        # all five bindings compare against the same file.
        cls = JSON3.read(
            read(
                joinpath(
                    repo_root, "tests", "metaparameter_substitution",
                    "field_classification.json"
                ), String
            )
        )
        @test EarthSciAST._META_SUBST_SKIP_KEYS == Set{String}(String.(cls["skip_keys"]))
        @test EarthSciAST._NAME_KEYED_MAP_KEYS ==
            Set{String}(String.(cls["name_keyed_map_keys"]))
    end

    @testset "loader-API bindings (§9.7.6 site 4) and defaults (site 5)" begin
        problem = conf("metaparameter_resolutions", "problem.esm")
        fdef = EarthSciAST.load_path(problem)
        @test observed_definition(fdef.models["Problem"], "npts").value == 2  # default
        fapi = EarthSciAST.load_path(problem; metaparameters = Dict("N" => 6))
        @test observed_definition(fapi.models["Problem"], "npts").value == 6  # API > default
        @test observed_definition(fapi.models["Problem"], "ramp").ranges["i"] == [1, 3]
        # Binding a name the document does not declare is an error.
        @test _err_code(
            () -> EarthSciAST.load_path(
                problem;
                metaparameters = Dict("Q" => 1)
            )
        ) == "operator_import_unknown_name"
    end

    @testset "round-trip expands CALL SITES, keeps DECLARATIONS (§9.6.4 rule 5)" begin
        # Option A expands CALL SITES; it does not delete DECLARATIONS. This
        # fixture declares neither block at the top level (its templates come in
        # over an import edge), so it cannot show that declarations survive.
        # Applied to a file that DOES declare them — a template library — a rule
        # that stripped every §9.7 construct would emit `{esm, metadata,
        # index_sets}`: not one of the five payload keys the top-level `anyOf`
        # requires. See the next testset.
        f = EarthSciAST.load_path(conf("import_smoke", "fixture.esm"))
        tmp = tempname() * ".esm"
        try
            EarthSciAST.write_path(f, tmp)
            text = read(tmp, String)
            # esm-spec §9.6.4 Option B rule 5: the import EDGE is consumed, but the
            # CALL SITES survive verbatim and the referenced (match-less) templates
            # are MATERIALIZED into the component's `expression_templates` registry.
            @test !occursin("operator_imports", text)
            @test occursin("apply_operator", text)     # call sites survive
            @test occursin("central_D_lon_interior", text)         # stencil materialized
            reloaded = EarthSciAST.load_path(tmp)
            EarthSciAST._expand_refs!(reloaded)
            @test reloaded.index_sets["lon"].size == 288
            @test reloaded.models["Advection"].equations[1].rhs.args[2].op == "makearray"
        finally
            isfile(tmp) && rm(tmp, force = true)
        end
    end

    @testset "a template LIBRARY round-trips to itself (§9.6.4 rule 5)" begin
        # A pure library's only payload IS its `expression_templates` registry.
        # Deleting it on load left a document with no payload key at all, which
        # the top-level `anyOf` correctly rejects — so a conforming library file
        # was legal on disk and illegal the instant it was loaded and re-emitted.
        for name in ("template_import_lib.esm", "template_import_rename_lib.esm")
            src = joinpath(repo_root, "tests", "valid", name)
            @test isfile(src)
            f = EarthSciAST.load_path(src)

            # The declarations SURVIVE the load...
            @test f.expression_templates !== nothing
            @test !isempty(f.expression_templates)

            # ...verbatim: the AUTHORED registry, not the folded one. (Folding
            # rewrites template bodies in place and drops `params`, so a snapshot
            # taken after lowering would emit a mangled registry that fails the
            # schema's `required: [params, body]`.)
            authored = JSON3.read(read(src, String))
            for (tname, tdef) in pairs(authored.expression_templates)
                @test haskey(f.expression_templates, String(tname))
                emitted = f.expression_templates[String(tname)]
                @test haskey(emitted, "body")
                @test haskey(emitted, "params") == haskey(tdef, :params)
            end

            # ...and the re-emitted document is itself valid: payload key present,
            # schema-clean, structurally clean.
            result = EarthSciAST.validate(f)
            @test result.is_valid
            @test isempty(result.schema_errors)

            tmp = tempname() * ".esm"
            try
                EarthSciAST.write_path(f, tmp)
                reloaded = EarthSciAST.load_path(tmp)
                @test reloaded.expression_templates !== nothing
                @test EarthSciAST.validate(reloaded).is_valid
            finally
                isfile(tmp) && rm(tmp, force = true)
            end
        end
    end

    @testset "the RESOLVED document keeps its declarations too (§9.6.4 rule 5)" begin
        # The testset above pins the `EsmFile` path, which `_lower_and_coerce`
        # rescues with its own verbatim snapshot off the RAW document. That
        # papered over the real defect: `resolve_template_machinery` DELETED both
        # declarations from the resolved tree, so `emit_document` — the
        # cross-binding byte-identity surface — and every other raw-tree consumer
        # still lost them, emitting `{esm, metadata, index_sets}`: none of the
        # five top-level payload keys the schema's top-level `anyOf` requires.
        #
        # VERBATIM is asserted, not merely "present": the close/fold/compose
        # phases rewrite the registry in place (`size: "N"` -> `size: 8`, bodies
        # composed, `params` dropped), so restoring the WORKING copy would emit
        # the folded form and a library would still not round-trip to ITSELF.
        # Mirrors the Rust `template_library_round_trips_to_itself` and the
        # TypeScript `§9.6.4 rule 5: a template library round-trips to itself`.
        for name in ("template_import_lib.esm", "template_import_rename_lib.esm")
            src = joinpath(repo_root, "tests", "valid", name)
            @test isfile(src)
            authored = JSON3.read(read(src, String))
            resolved = resolve_template_machinery(authored, dirname(src))
            @test resolved !== nothing

            # The DECLARATIONS survive the resolver, verbatim.
            # (read through the esm 2.4.0 wire spellings, esm-spec §9.6.12)
            wired = EarthSciAST._wire_old_spellings(authored)
            @test _normj(resolved["operators"]) == _normj(wired["operators"])
            @test _normj(resolved["metaparameters"]) == _normj(authored.metaparameters)
            # The import EDGE, by contrast, is consumed.
            @test !haskey(resolved, "operator_imports")

            # ...and so does the emitted document, which must itself be a legal,
            # loadable file — the property that was actually broken.
            doc = EarthSciAST.emit_document(JSON3.read(read(src, String)), dirname(src))
            @test _normj(doc["operators"]) == _normj(wired["operators"])
            @test _normj(doc["metaparameters"]) == _normj(authored.metaparameters)
            @test any(
                k -> haskey(doc, k),
                (
                    "models", "reaction_systems", "data_sources", "operators",
                    "operators",
                )
            )
            tmp = tempname() * ".esm"
            try
                write(tmp, EarthSciAST.emit_esm_string(doc))
                @test EarthSciAST.load_path(tmp) isa EarthSciAST.EsmFile
            finally
                isfile(tmp) && rm(tmp, force = true)
            end
        end
    end

    @testset "an EDGE-CONSUMED metaparameter still folds away (§9.7.6 site 1)" begin
        # The negative half of the testset above: restoring the authored SNAPSHOT
        # must not become "re-export everything the resolver saw". The imported
        # grid declares NLON / NLAT and the edge binds them, so neither the name
        # nor a `metaparameters` block may leak into the importing document.
        src = conf("import_smoke", "fixture.esm")
        resolved = resolve_template_machinery(JSON3.read(read(src, String)), dirname(src))
        @test resolved !== nothing
        @test !haskey(resolved, "metaparameters")
        @test resolved["index_sets"]["lon"]["size"] == 288
        @test resolved["index_sets"]["lat"]["size"] == 181

        text = EarthSciAST.emit_esm_string(
            EarthSciAST.emit_document(JSON3.read(read(src, String)), dirname(src))
        )
        @test !occursin("metaparameters", text)
        @test !occursin("NLON", text)
        @test !occursin("NLAT", text)
    end

    @testset "invalid fixtures: every §9.7 diagnostic code, machine-checked" begin
        expected = JSON3.read(
            read(
                joinpath(
                    repo_root, "tests", "invalid",
                    "expected_errors.json"
                ), String
            )
        )
        fixtures = sort(filter(f -> endswith(f, ".esm"), readdir(invalid_dir)))
        @test !isempty(fixtures)
        seen_codes = Set{String}()
        for fname in fixtures
            entry = get(expected, Symbol(fname), nothing)
            @test entry !== nothing  # every fixture has an expected_errors entry
            entry === nothing && continue
            @test entry.resolver_only === true
            want = string(entry.resolver_error_code)
            got = _err_code(() -> EarthSciAST.load_path(joinpath(invalid_dir, fname)))
            @test got == want
            got == want && push!(seen_codes, want)
        end
        # The fixture set exercises the §9.6.6 / §9.7 code table. Two codes are
        # not representable as a fixture here and are covered separately:
        # `template_import_unresolved` (a missing FILE) below, and
        # `template_import_version_too_old`, whose fixture was retired with esm
        # 1.0.0 — no document in the corpus declares a pre-0.8.0 version and is
        # still schema-valid. The rule itself
        # is still pinned, directly on `reject_template_imports_pre_v08`, by the
        # "version gate helper" testset below.
        for code in [
                "operator_import_not_library", "operator_library_illegal_payload",
                "subsystem_ref_is_operator_library", "operator_import_cycle",
                "operator_import_name_conflict", "operator_import_unknown_name",
                "operator_import_index_set_conflict",
                "operator_recursive_body",
                "operator_body_expansion_too_deep", "metaparameter_unbound",
                "metaparameter_type_error", "metaparameter_name_conflict",
                "operator_import_rename_unknown_name",
                "operator_import_rebind_unknown_name",
                "operator_import_rename_collision",
                "operator_import_rename_invalid",
                "makearray_region_inverted", "makearray_region_out_of_range",
                "subsystem_index_set_conflict",
            ]
            @test code in seen_codes
        end
    end

    @testset "subsystem-mounted index_sets merge into the importer (§4.7)" begin
        # tests/valid/subsystem_index_set_merge.esm mounts subsystem_mesh_lib.esm:
        # the mesh file's top-level index_sets join the importing document's
        # registry (deep-equal `cells` idempotent; `vertices` added).
        f = EarthSciAST.load_path(
            joinpath(
                repo_root, "tests", "valid",
                "subsystem_index_set_merge.esm"
            )
        )
        @test f.index_sets["cells"].size == 5        # deep-equal redeclaration
        @test f.index_sets["vertices"].size == 4     # merged in from the mesh file
        sub = f.models["Host"].subsystems["M"]
        @test sub isa EarthSciAST.Model
        @test haskey(sub.variables, "q")
        # The mounted mesh file loads standalone too (it is an ordinary
        # single-model document owning its axes).
        mesh = EarthSciAST.load_path(
            joinpath(
                repo_root, "tests", "valid",
                "subsystem_mesh_lib.esm"
            )
        )
        @test mesh.index_sets["cells"].size == 5
    end

    @testset "top-level ref mounts merge index_sets identically (§4.7)" begin
        # esm-spec §4.7 "Two mount forms, one mechanism": the SAME leaf
        # (subsystem_mesh_lib.esm) mounted through a TOP-LEVEL `models.M {ref}`
        # instead of a `subsystems` entry must merge its axes the same way — the
        # differential half of the testset above. Before this, the top-level
        # inliner merged only data_sources/enums and silently
        # dropped the leaf's axes, so an assembly had to redeclare them.
        valid_dir = joinpath(repo_root, "tests", "valid")
        f = EarthSciAST.load_path(joinpath(valid_dir, "toplevel_ref_index_set_merge.esm"))
        @test f.index_sets["cells"].size == 5        # deep-equal redeclaration
        @test f.index_sets["vertices"].size == 4     # merged in from the mesh file
        # The mount is a real splice, not a surviving `{ref}` stub.
        @test f.models["M"] isa EarthSciAST.Model
        @test haskey(f.models["M"].variables, "q")
        # A non-deep-equal collision is `subsystem_index_set_conflict` — the SAME
        # diagnostic the subsystems-edge form raises, not last-writer-wins.
        err = try
            EarthSciAST.load_path(joinpath(invalid_dir, "toplevel_ref_index_set_conflict.esm"))
            nothing
        catch e
            e
        end
        @test err isa ExpressionTemplateError
        @test err.code == "subsystem_index_set_conflict"

        # §4.7 merges a mounted file's axes "after the referenced document's
        # metaparameters are closed and folded", and the top-level mount edge now
        # runs that close (§9.7.6 site 3) exactly as the `subsystems.<k>` edge
        # does. The leaf's only axis is sized by the leaf's OWN metaparameter
        # `NLEV` (default 4), so it folds AT THE EDGE, in the leaf's scope, and
        # reaches the registry as 4 — the importer redeclares nothing. This used
        # to be held back by a fold guard and the axis stayed undeclared.
        m = EarthSciAST.load_path(joinpath(valid_dir, "toplevel_ref_metaparameter_axis.esm"))
        @test m.index_sets["lev"].size == 4
    end

    @testset "makearray empty vs inverted region bounds (esm-spec §4.3.2)" begin
        # tests/valid/makearray_empty_region_min_extent.esm: a §9.6.8-style
        # discretized derivative whose interior region [2, N-1] folds to the
        # canonical EMPTY bound [2, 1] at the default N = 2 — a legal,
        # load-clean spelling that contributes no elements.
        fixture = joinpath(
            repo_root, "tests", "valid",
            "makearray_empty_region_min_extent.esm"
        )
        f = EarthSciAST.load_path(fixture)
        @test f.index_sets["lon"].size == 2
        ma = f.models["Advection"].equations[1].rhs
        @test ma isa OpExpr && ma.op == "makearray"
        @test ma.regions[1] == [[2, 1], [1, 3]]     # empty interior, folded
        @test ma.regions[2] == [[1, 1], [1, 3]]     # west face
        @test ma.regions[3] == [[2, 2], [1, 3]]     # east face
        # The empty region is inert: the evaluator builds, and the two faces
        # tile the axis — d(c)/dt is the one-sided difference everywhere. With
        # a uniform state the differences vanish, so du == 0 exactly.
        f!, u0, p, tspan, vmap = EarthSciAST.Internal.build(f)
        du = similar(u0); fill!(du, NaN)
        f!(du, u0, p, 0.0)
        @test all(du .== 0.0)

        # The SAME file re-bound below the scheme's minimum extent at the
        # loader API (§9.7.6 site 4) folds the interior region to [2, 0] —
        # INVERTED (stop < start - 1) — and MUST fail loudly at load.
        @test _err_code(
            () -> EarthSciAST.load_path(
                fixture;
                metaparameters = Dict("N" => 1)
            )
        ) == "makearray_region_inverted"
        # N = 3 has a genuine 1-cell interior [2, 2]: still legal.
        f3 = EarthSciAST.load_path(fixture; metaparameters = Dict("N" => 3))
        @test f3.models["Advection"].equations[1].rhs.regions[1] == [[2, 2], [1, 3]]
    end

    @testset "makearray region starting below 1 (esm-spec §4.3.2)" begin
        # A NON-EMPTY region whose start is below 1 names positions the 1-based
        # assembled array does not have: refused at load, where and when the
        # inverted check runs. An EMPTY region with such a start is inert.
        _doc(regions; metaparameters = "") = """
        {
          "esm": "1.1.0",
          "metadata": {"name": "t"},$metaparameters
          "index_sets": {"lon": {"kind": "interval", "size": 2}},
          "models": {"M": {
            "variables": {"c": {"type": "unknown", "units": "1", "shape": ["lon"], "default": 0.5}},
            "equations": [{"lhs": {"op": "D", "args": ["c"], "wrt": "t"},
              "rhs": {"op": "makearray", "args": [], "regions": $regions, "values": [0, 1]}}]
          }}
        }
        """
        mp = """
        "metaparameters": {"N": {"type": "integer", "default": 1}},"""
        nm1 = """{"op": "-", "args": ["N", 1]}"""
        nm2 = """{"op": "-", "args": ["N", 2]}"""
        cases = [
            # literal bounds
            ("[[[1, 2]], [[0, 2]]]", "", "makearray_region_out_of_range"),
            ("[[[1, 2]], [[0, -1]]]", "", nothing),
            ("[[[1, 2]], [[0, -2]]]", "", "makearray_region_inverted"),
            # metaparameter-folded bounds (N = 1)
            ("[[[1, 2]], [[$nm1, $nm1]]]", mp, "makearray_region_out_of_range"),
            ("[[[1, 2]], [[$nm1, $nm2]]]", mp, nothing),
        ]
        for (regions, meta, want) in cases
            text = _doc(regions; metaparameters = meta)
            got = _err_code(() -> EarthSciAST.load_string(text))
            @test got == want
        end
        # Rank 2: the start below 1 on the second axis is still refused; an
        # empty pair on the other axis makes the whole region empty.
        @test EarthSciAST._makearray_region_defect([[1, 2], [0, 2]]) == (:out_of_range, 2)
        @test EarthSciAST._makearray_region_defect([[1, 0], [0, 2]]) === nothing
        @test EarthSciAST._makearray_region_defect([[0, 2], [3, 1]]) == (:inverted, 2)
        # An unfolded bound waits for its fold.
        @test EarthSciAST._makearray_region_defect([[0, "N"]]) === nothing
        # The fixture's own N = 1 face, and the same file at N = 2.
        fixture = joinpath(invalid_dir, "makearray_region_out_of_range.esm")
        @test _err_code(() -> EarthSciAST.load_path(fixture)) == "makearray_region_out_of_range"
        @test EarthSciAST.load_path(fixture; metaparameters = Dict("N" => 2)) isa EarthSciAST.EsmFile
    end

    # ------------------------------------------------------------------
    # Unit-level behavior over generated files
    # ------------------------------------------------------------------

    _model_json(extra_model_fields, top_fields = "") = """
    {
      "esm": "2.0.0",
      "metadata": {"name": "t"},$top_fields
      "models": {
        "M": {$extra_model_fields
          "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5}},
          "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                         "rhs": {"op": "-", "args": ["x"]}}]
        }
      }
    }
    """

    @testset "template_import_unresolved: missing / unparsable ref" begin
        mktempdir() do dir
            p = joinpath(dir, "m.esm")
            write(
                p, _model_json(
                    """
                    "operator_imports": [{"ref": "./nope.esm"}],"""
                )
            )
            @test _err_code(() -> EarthSciAST.load_path(p)) == "operator_import_unresolved"
            write(joinpath(dir, "junk.esm"), "{not json")
            write(
                p, _model_json(
                    """
                    "operator_imports": [{"ref": "./junk.esm"}],"""
                )
            )
            @test _err_code(() -> EarthSciAST.load_path(p)) == "operator_import_unresolved"
        end
    end

    @testset "`only` filters visibility, not the target's internal wiring" begin
        mktempdir() do dir
            write(
                joinpath(dir, "lib.esm"), """
                {
                  "esm": "2.0.0",
                  "metadata": {"name": "lib"},
                  "operators": {
                    "t_inner": {"params": [], "body": 7},
                    "t_keep": {"params": [], "body": {"op": "*", "args": [2,
                      {"op": "apply_operator", "args": [], "name": "t_inner", "bindings": {}}]}},
                    "t_drop": {"params": [], "body": 9}
                  }
                }
                """
            )
            # esm-spec §9.6.4 Option B: t_keep's body reference to t_inner
            # resolved in the LIBRARY's own scope. Bodies are not inlined
            # (§9.7.3), so importing `only: [t_keep]` carries the internal-wiring
            # reference-closure (t_inner) along and the reference SURVIVES;
            # `Expand` yields 2 * 7 (the Option-A image, §9.6.4 rule 2).
            p = joinpath(dir, "m.esm")
            write(
                p, _model_json(
                    """
                    "operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],"""
                )
            )
            raw = JSON3.read(read(p, String))
            resolved = resolve_template_machinery(raw, dir)
            tpl = resolved["models"]["M"]["operators"]
            # t_keep kept explicitly; t_inner carried by the reference closure;
            # t_drop (unreferenced, filtered) is gone.
            @test Set(keys(tpl)) == Set(["t_keep", "t_inner"])
            @test _normj(tpl["t_keep"]["body"]) == Dict{String, Any}(
                "op" => "*", "args" => Any[
                    2, Dict{String, Any}(
                        "op" => "apply_operator", "args" => Any[],
                        "name" => "t_inner", "bindings" => Dict{String, Any}()
                    ),
                ]
            )
            @test _normj(tpl["t_inner"]["body"]) == 7
            # The surviving reference expands to the inlined value.
            loaded = lower_expression_templates(resolved)
            @test _normj(EarthSciAST.Expand(loaded)["models"]["M"]) !== nothing
            # Referencing a filtered-out name from an expression position fails.
            p2 = joinpath(dir, "m2.esm")
            write(
                p2, _model_json(
                    """
                    "operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],
                    "operators": {"local_uses_drop": {"params": [],
                      "body": {"op": "apply_operator", "args": [], "name": "t_drop", "bindings": {}}}},"""
                )
            )
            @test _err_code(() -> EarthSciAST.load_path(p2)) ==
                "operator_unknown_definition"
        end
    end

    @testset "diamond with conflicting edge bindings is rejected (§9.7.6)" begin
        mktempdir() do dir
            write(
                joinpath(dir, "grid.esm"), """
                {"esm": "2.0.0", "metadata": {"name": "grid"},
                 "metaparameters": {"NC": {"type": "integer"}},
                 "index_sets": {"cells": {"kind": "interval", "size": "NC"}},
                 "operators": {"nc": {"params": [], "body": "NC"}}}
                """
            )
            p = joinpath(dir, "m.esm")
            write(
                p, _model_json(
                    """
                    "operator_imports": [
                      {"ref": "./grid.esm", "bindings": {"NC": 4}},
                      {"ref": "./grid.esm", "bindings": {"NC": 8}}],"""
                )
            )
            @test _err_code(() -> EarthSciAST.load_path(p)) in
                ("operator_import_name_conflict", "operator_import_index_set_conflict")
            # Equal instantiation on both edges dedups cleanly.
            write(
                p, _model_json(
                    """
                    "operator_imports": [
                      {"ref": "./grid.esm", "bindings": {"NC": 4}},
                      {"ref": "./grid.esm", "bindings": {"NC": 4}}],"""
                )
            )
            f = EarthSciAST.load_path(p)
            @test f.index_sets["cells"].size == 4
        end
    end

    @testset "edge bindings: unknown names and non-integer values" begin
        mktempdir() do dir
            write(
                joinpath(dir, "lib.esm"), """
                {"esm": "2.0.0", "metadata": {"name": "lib"},
                 "metaparameters": {"N": {"type": "integer", "default": 8}},
                 "operators": {"n": {"params": [], "body": "N"}}}
                """
            )
            p = joinpath(dir, "m.esm")
            write(
                p, _model_json(
                    """
                    "operator_imports": [{"ref": "./lib.esm", "bindings": {"Q": 1}}],"""
                )
            )
            @test _err_code(() -> EarthSciAST.load_path(p)) == "operator_import_unknown_name"
            # A non-integer binding is schema-invalid (TemplateImport.bindings
            # is integer-typed), so `load` rejects at schema validation; the
            # resolver-level backstop still reports metaparameter_type_error.
            write(
                p, _model_json(
                    """
                    "operator_imports": [{"ref": "./lib.esm", "bindings": {"N": 2.5}}],"""
                )
            )
            @test_throws EarthSciAST.SchemaValidationError EarthSciAST.load_path(p)
            raw = JSON3.read(read(p, String))
            @test _err_code(() -> resolve_template_machinery(raw, dir)) ==
                "metaparameter_type_error"
        end
    end

    @testset "renaming/rebinding unit behavior (§9.7.7)" begin
        _grid_lib = """
        {"esm": "2.0.0", "metadata": {"name": "grid"},
         "metaparameters": {"N": {"type": "integer"}},
         "index_sets": {"x": {"kind": "interval", "size": "N"}},
         "operators": {"dx": {"params": [], "body": {"op": "/", "args": [1, "N"]}}}}
        """

        @testset "re-export renaming composes through chains; dotted binding keys" begin
            mktempdir() do dir
                write(joinpath(dir, "grid.esm"), _grid_lib)
                # Mid-layer library mounts the grid under prefix g, leaves g.N
                # open (re-exported), and composes g.dx into its own template.
                write(
                    joinpath(dir, "layer.esm"), """
                    {"esm": "2.0.0", "metadata": {"name": "layer"},
                     "operator_imports": [{"ref": "./grid.esm", "prefix": "g"}],
                     "operators": {"two_dx": {"params": [], "body": {"op": "*", "args": [2,
                        {"op": "apply_operator", "args": [], "name": "g.dx", "bindings": {}}]}}}}
                    """
                )
                p = joinpath(dir, "m.esm")
                write(
                    p, _model_json(
                        """
                        "operator_imports": [{"ref": "./layer.esm", "prefix": "l", "bindings": {"g.N": 5}}],"""
                    )
                )
                # The consumer edge binds the RE-EXPORTED (already-renamed)
                # name g.N, then mounts everything under l.*: prefixes nest.
                f = EarthSciAST.load_path(p)
                @test f.index_sets["l.g.x"].size == 5
                raw = JSON3.read(read(p, String))
                res = resolve_template_machinery(raw, dir)
                @test collect(keys(res["models"]["M"]["operators"])) ==
                    ["l.g.dx", "l.two_dx"]
                # Loader-API binding site also speaks the renamed name: leave
                # g.N open through both edges and close it at the root.
                write(
                    p, _model_json(
                        """
                        "operator_imports": [{"ref": "./layer.esm", "prefix": "l"}],"""
                    )
                )
                f7 = EarthSciAST.load_path(p; metaparameters = Dict("l.g.N" => 7))
                @test f7.index_sets["l.g.x"].size == 7
            end
        end

        @testset "identity rename is a no-op; renaming a bound metaparameter is unknown" begin
            mktempdir() do dir
                write(joinpath(dir, "grid.esm"), _grid_lib)
                p = joinpath(dir, "m.esm")
                write(
                    p, _model_json(
                        """
                        "operator_imports": [{"ref": "./grid.esm",
                           "bindings": {"N": 4}, "rename": {"dx": "dx"}}],"""
                    )
                )
                f = EarthSciAST.load_path(p)
                @test f.index_sets["x"].size == 4
                # A metaparameter closed by this edge's `bindings` is not
                # exported, so renaming it is a loud unknown-name error.
                write(
                    p, _model_json(
                        """
                        "operator_imports": [{"ref": "./grid.esm",
                           "bindings": {"N": 4}, "rename": {"N": "M"}}],"""
                    )
                )
                @test _err_code(() -> EarthSciAST.load_path(p)) ==
                    "operator_import_rename_unknown_name"
                # `rename` keys live in the post-`only` surviving export set.
                write(
                    joinpath(dir, "two.esm"), """
                    {"esm": "2.0.0", "metadata": {"name": "two"},
                     "operators": {"keep": {"params": [], "body": 1},
                                              "drop": {"params": [], "body": 2}}}
                    """
                )
                write(
                    p, _model_json(
                        """
                        "operator_imports": [{"ref": "./two.esm",
                           "only": ["keep"], "rename": {"drop": "d2"}}],"""
                    )
                )
                @test _err_code(() -> EarthSciAST.load_path(p)) ==
                    "operator_import_rename_unknown_name"
            end
        end

        @testset "rebind guards: declared names, bound indices, target capture" begin
            mktempdir() do dir
                write(
                    joinpath(dir, "ragged.esm"), """
                    {"esm": "2.0.0", "metadata": {"name": "ragged"},
                     "metaparameters": {"NR": {"type": "integer", "default": 2}},
                     "index_sets": {"rows": {"kind": "interval", "size": "NR"},
                                    "nz": {"kind": "ragged", "of": ["rows"],
                                           "offsets": "cnt", "values": "cols"}},
                     "operators": {"rsum": {"params": ["F"],
                       "match": {"op": "rsum", "args": ["F"]},
                       "body": {"op": "faq", "args": ["F", "cols", "wgt"],
                         "output_idx": ["i"], "semiring": "sum_product",
                         "ranges": {"i": {"from": "rows"}, "k": {"from": "nz", "of": ["i"]}},
                         "expr": {"op": "*", "args": [
                           {"op": "index", "args": ["wgt", "i", "k"]},
                           {"op": "index", "args": ["F", {"op": "index", "args": ["cols", "i", "k"]}]}]}}}}}
                    """
                )
                p = joinpath(dir, "m.esm")
                imp(extra) = _model_json(
                    """
                    "operator_imports": [{"ref": "./ragged.esm", $extra}],"""
                )
                # Rebinding a DECLARED name (metaparameter) is not a rebind.
                write(p, imp("\"rebind\": {\"NR\": \"n\"}"))
                @test _err_code(() -> EarthSciAST.load_path(p)) ==
                    "operator_import_rebind_unknown_name"
                # Rebinding a bound index symbol is invalid outright.
                write(p, imp("\"rebind\": {\"k\": \"kk\"}"))
                @test _err_code(() -> EarthSciAST.load_path(p)) ==
                    "operator_import_rename_invalid"
                # A rebind target must be fresh: colliding with a remaining
                # free name would silently merge two factors.
                write(p, imp("\"rebind\": {\"cnt\": \"wgt\"}"))
                @test _err_code(() -> EarthSciAST.load_path(p)) ==
                    "operator_import_rename_collision"
                # ...as must two rebind entries mapping onto one target.
                write(p, imp("\"rebind\": {\"cnt\": \"z\", \"wgt\": \"z\"}"))
                @test _err_code(() -> EarthSciAST.load_path(p)) ==
                    "operator_import_rename_collision"
                # Dot-scoped rebind targets (the MPAS mounted-subsystem shape)
                # are legal identifiers and land in registry + body alike.
                write(p, imp("\"rebind\": {\"cnt\": \"meshA.cnt\", \"cols\": \"meshA.cols\", \"wgt\": \"meshA.wgt\"}"))
                raw = JSON3.read(read(p, String))
                res = resolve_template_machinery(raw, dir)
                @test _normj(res["index_sets"]["nz"])["offsets"] == "meshA.cnt"
                body = _normj(res["models"]["M"]["operators"]["rsum"]["body"])
                @test body["args"] == Any["F", "meshA.cols", "meshA.wgt"]
            end
        end

        @testset "prefix grammar and rename-map shape" begin
            mktempdir() do dir
                write(joinpath(dir, "grid.esm"), _grid_lib)
                p = joinpath(dir, "m.esm")
                for bad in [
                        "\"prefix\": \"a..b\"", "\"prefix\": \".a\"",
                        "\"rename\": {\"dx\": \"has space\"}",
                        "\"rebind\": {\"q\": \"9bad\"}",
                    ]
                    write(
                        p, _model_json(
                            """
                            "operator_imports": [{"ref": "./grid.esm", $bad}],"""
                        )
                    )
                    @test _err_code(() -> EarthSciAST.load_path(p)) ==
                        "operator_import_rename_invalid"
                end
            end
        end
    end

    @testset "metaparameter fold: ranges / regions / size, exact arithmetic" begin
        mktempdir() do dir
            p = joinpath(dir, "m.esm")
            write(
                p, """
                {
                  "esm": "2.0.0",
                  "metadata": {"name": "fold"},
                  "metaparameters": {"N": {"type": "integer", "default": 6}},
                  "index_sets": {"cells": {"kind": "interval", "size": {"op": "*", "args": ["N", 2]}}},
                  "models": {
                    "M": {
                      "variables": {
                        "x": {"type": "unknown", "units": "1", "default": 0.5},
                        "agg": {"type": "unknown", "units": "1"},
                        "ma": {"type": "unknown", "units": "1"}
                      },
                      "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                     "rhs": {"op": "-", "args": ["x"]}},
                                    {"lhs": "agg",
                                     "rhs": {"op": "faq", "output_idx": ["i"], "args": ["x"],
                                       "ranges": {"i": [1, {"op": "-", "args": ["N", 1]}]},
                                       "expr": {"op": "*", "args": ["x", "i"]}}},
                                    {"lhs": "ma",
                                     "rhs": {"op": "makearray", "args": [],
                                       "regions": [[[{"op": "/", "args": ["N", 2]}, "N"]]],
                                       "values": [1.5]}}]
                    }
                  }
                }
                """
            )
            f = EarthSciAST.load_path(p)
            @test f.index_sets["cells"].size == 12
            m = f.models["M"]
            @test observed_definition(m, "agg").ranges["i"] == [1, 5]
            ma = observed_definition(m, "ma")
            @test ma.regions == [[[3, 6]]]
        end
    end

    @testset "expression-position substitution never folds" begin
        mktempdir() do dir
            p = joinpath(dir, "m.esm")
            write(
                p, """
                {
                  "esm": "2.0.0",
                  "metadata": {"name": "subst"},
                  "metaparameters": {"N": {"type": "integer", "default": 144}},
                  "models": {
                    "M": {
                      "variables": {
                        "x": {"type": "unknown", "units": "1", "default": 0.5},
                        "dlon": {"type": "unknown", "units": "1"}
                      },
                      "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                     "rhs": {"op": "-", "args": ["x"]}},
                                    {"lhs": "dlon",
                                     "rhs": {"op": "/", "args": [360, "N"]}}]
                    }
                  }
                }
                """
            )
            f = EarthSciAST.load_path(p)
            dlon = observed_definition(f.models["M"], "dlon")
            @test dlon isa OpExpr && dlon.op == "/"
            @test dlon.args[1].value == 360
            @test dlon.args[2] isa IntExpr && dlon.args[2].value == 144
        end
    end

    @testset "body composition: acyclic DAG inlines; depth bound is exact" begin
        # esm-spec §9.6.4 Option B: a 3-deep local chain is CHECKED (acyclic,
        # depth-bounded) but NOT inlined; the references survive and `Expand`
        # denotes the fully-inlined value (§9.6.4 rule 2).
        doc = JSON3.read(
            """
            {
              "esm": "2.0.0",
              "metadata": {"name": "chain3"},
              "models": {
                "M": {
                  "operators": {
                    "c1": {"params": [], "body": {"op": "+", "args": [1,
                      {"op": "apply_operator", "args": [], "name": "c2", "bindings": {}}]}},
                    "c2": {"params": [], "body": {"op": "+", "args": [2,
                      {"op": "apply_operator", "args": [], "name": "c3", "bindings": {}}]}},
                    "c3": {"params": [], "body": 3}
                  },
                  "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5},
                                "y": {"type": "unknown", "units": "1"}},
                  "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                 "rhs": {"op": "-", "args": ["x"]}},
                                {"lhs": "y",
                                 "rhs": {"op": "apply_operator",
                                         "args": [], "name": "c1", "bindings": {}}}]
                }
              }
            }
            """
        )
        out = EarthSciAST.Expand(lower_expression_templates(doc))
        y = _normj(_defrhs(out, "M", "y"))
        @test y == Dict{String, Any}(
            "op" => "+", "args" => Any[
                1,
                Dict{String, Any}("op" => "+", "args" => Any[2, 3]),
            ]
        )

        # Exactly MAX_TEMPLATE_EXPANSION_DEPTH templates chain: accepted;
        # one more: template_body_expansion_too_deep (the shared generated
        # fixture pins the reject side; this pins the boundary).
        function chain_doc(n)
            tpl = Dict{String, Any}()
            for i in 1:n
                name = "c_" * lpad(i, 2, '0')
                tpl[name] = i == n ? Dict("params" => [], "body" => 1) :
                    Dict(
                        "params" => [],
                        "body" => Dict(
                            "op" => "apply_operator",
                            "args" => [], "name" => "c_" * lpad(i + 1, 2, '0'),
                            "bindings" => Dict()
                        )
                    )
            end
            Dict(
                "esm" => "2.0.0", "metadata" => Dict("name" => "chain"),
                "models" => Dict(
                    "M" => Dict(
                        "operators" => tpl,
                        "variables" => Dict("x" => Dict("type" => "unknown", "default" => 0.5)),
                        "equations" => [
                            Dict(
                                "lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"),
                                "rhs" => Dict("op" => "-", "args" => ["x"])
                            ),
                        ]
                    )
                )
            )
        end
        @test lower_expression_templates(chain_doc(MAX_TEMPLATE_EXPANSION_DEPTH)) isa AbstractDict
        @test _err_code(
            () ->
            lower_expression_templates(chain_doc(MAX_TEMPLATE_EXPANSION_DEPTH + 1))
        ) ==
            "operator_body_expansion_too_deep"

        # A body may not reference a `match` rule by name.
        matchref = JSON3.read(
            _model_json(
                """
                "operators": {
                  "rule": {"params": ["f"], "match": {"op": "lowerme", "args": ["f"]},
                           "body": {"op": "*", "args": [2, "f"]}},
                  "uses_rule": {"params": [], "body": {"op": "apply_operator",
                                "args": [], "name": "rule", "bindings": {"f": 1}}}
                },"""
            )
        )
        @test _err_code(() -> lower_expression_templates(matchref)) ==
            "operator_unknown_definition"
    end

    @testset "version gate helper flags every §9.7 construct" begin
        for snippet in [
                "\"metaparameters\": {\"N\": {\"type\": \"integer\"}},",
                "\"expression_templates\": {\"t\": {\"params\": [], \"body\": 1}},",
                "\"reaction_systems\": {\"R\": {\"subsystems\": {\"S\": {\"operator_imports\": []}}}},",
            ]
            doc = JSON3.read(
                """
                {"esm": "0.7.0", "metadata": {"name": "old"},$snippet
                 "models": {"M": {"variables": {"x": {"type": "unknown", "default": 0.5}},
                                  "equations": []}}}"""
            )
            @test _err_code(() -> reject_template_imports_pre_v08(doc)) ==
                "operator_import_version_too_old"
        end
        # 0.8.0 files pass the gate.
        ok = JSON3.read(
            """
            {"esm": "0.8.0", "metadata": {"name": "new"},
             "metaparameters": {"N": {"type": "integer", "default": 1}},
             "operators": {"t": {"params": [], "body": 1}}}"""
        )
        @test reject_template_imports_pre_v08(ok) === nothing
    end

    @testset "root document: top-level templates beside a component payload (§9.7.1)" begin
        # A top-level `expression_templates` block makes the document a
        # template-library file, which declares none of these keys. Rules are
        # component-local (§9.6.3 constraint 4), so beside a component the block
        # would be visible to nothing; loading refuses it instead.
        head = """{"esm": "2.0.0", "metadata": {"name": "impure"}, "operators": {"double": {"params": ["a"], "body": {"op": "*", "args": [2, "a"]}}}, """
        for (key, snippet) in [
                "models" => """"models": {"M": {"variables": {"x": {"type": "unknown", "default": 1.0}}, "equations": []}}""",
                "reaction_systems" => """"reaction_systems": {"R": {"species": {}, "reactions": []}}""",
                "data_sources" => """"data_sources": {}""",
                "coupling" => """"coupling": []""",
                "domain" => """"domain": {"temporal": {}}""",
            ]
            @test _err_code(() -> EarthSciAST.load_string(head * snippet * "}")) ==
                "operator_library_illegal_payload"
        end
    end

    @testset "URL-base joining for remote references (§4.7 / §9.7.2)" begin
        @testset "joining / canonicalization units" begin
            @test _url_join("https://h/a/b", "c.esm") == "https://h/a/b/c.esm"
            @test _url_join("https://h/a/b", "../c.esm") == "https://h/a/c.esm"
            @test _url_join("https://h/a/b", "./c/./d.esm") == "https://h/a/b/c/d.esm"
            # `..` never climbs above the authority root.
            @test _url_join("https://h/a", "../../c.esm") == "https://h/c.esm"
            @test _url_join("https://h", "x.esm") == "https://h/x.esm"
            # A `/`-rooted ref is authority-rooted (RFC 3986 §5.2).
            @test _url_join("https://h/a/b", "/rooted.esm") == "https://h/rooted.esm"
            # An absolute URL ref ignores the base entirely.
            @test _url_join("https://h/a", "https://other/x.esm") == "https://other/x.esm"

            @test _url_normalize("https://h/a/../b.esm") == "https://h/b.esm"
            @test _url_normalize("https://h/a/./b.esm?q=1") == "https://h/a/b.esm?q=1"
            @test _remove_dot_segments("/a/b/../c/./d.esm") == "/a/c/d.esm"
            @test _remove_dot_segments("/a/b/..") == "/a/"

            @test _url_dirname("https://h/lib/a.esm") == "https://h/lib"
            @test _url_dirname("https://h/a.esm") == "https://h"
            @test _url_dirname("https://h") == "https://h"

            # Cycle-detection keys: URL identity is canonical. A relative ref
            # inside a URL-loaded document joins against the URL base; two
            # spellings of the same target collapse to one key.
            key(ref, base) = EarthSciAST._resolve_ref(EarthSciAST._ref_base(base), ref).key
            @test key("../x.esm", "https://h/a/b") == "https://h/a/x.esm"
            @test key("https://h/a/../x.esm", "/tmp") == "https://h/x.esm"
            @test key("sub/model.esm", "/tmp/base") ==
                abspath(joinpath("/tmp/base", "sub/model.esm"))
        end

        # Offline integration: the load's reader gets an offline fetcher (no
        # live network) and the real resolvers run over a fake https host.
        _hosted = Dict{String, String}(
            # Template libraries: stencil.esm's OWN relative import must join
            # against ITS URL base -> https://esm.invalid/shared/grid.esm.
            "https://esm.invalid/shared/grid.esm" => """
                {"esm": "2.0.0", "metadata": {"name": "url_grid"},
                 "metaparameters": {"N": {"type": "integer", "default": 8}},
                 "index_sets": {"cells": {"kind": "interval", "size": "N"}},
                 "operators": {"n_cells": {"params": [], "body": "N"}}}""",
            "https://esm.invalid/lib/stencil.esm" => """
                {"esm": "2.0.0", "metadata": {"name": "url_stencil"},
                 "operator_imports": [{"ref": "../shared/grid.esm"}],
                 "operators": {
                   "scale_by_n": {"params": ["f"],
                     "match": {"op": "scale_by_n", "args": ["f"]},
                     "body": {"op": "*", "args": ["f",
                       {"op": "apply_operator", "args": [],
                        "name": "n_cells", "bindings": {}}]}}}}""",
            # Self-import through a dot-segment spelling: canonical URL
            # identity must detect the cycle.
            "https://esm.invalid/cyc/a.esm" => """
                {"esm": "2.0.0", "metadata": {"name": "url_cycle"},
                 "operator_imports": [{"ref": "b/../a.esm"}],
                 "operators": {"t": {"params": [], "body": 1}}}""",
            # Subsystem refs: outer.esm's template import AND nested subsystem
            # ref are both relative to ITS OWN URL directory.
            "https://esm.invalid/models/outer.esm" => """
                {"esm": "2.0.0", "metadata": {"name": "url_outer"},
                 "models": {"Outer": {
                   "operator_imports": [{"ref": "tpl/lib.esm"}],
                   "variables": {
                     "u": {"type": "unknown", "units": "1", "default": 1.5},
                     "w": {"type": "unknown", "units": "1"}},
                   "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                                  "rhs": {"op": "-", "args": ["u"]}},
                                 {"lhs": "w",
                                  "rhs": {"op": "scale_by_n", "args": ["u"]}}],
                   "subsystems": {"Inner": {"ref": "inner.esm"}}}}}""",
            "https://esm.invalid/models/tpl/lib.esm" => """
                {"esm": "2.0.0", "metadata": {"name": "url_outer_lib"},
                 "operators": {
                   "scale_by_n": {"params": ["f"],
                     "match": {"op": "scale_by_n", "args": ["f"]},
                     "body": {"op": "*", "args": ["f", 8]}}}}""",
            "https://esm.invalid/models/inner.esm" => """
                {"esm": "2.0.0", "metadata": {"name": "url_inner"},
                 "models": {"Inner": {
                   "variables": {"v": {"type": "unknown", "units": "1", "default": 0.5}},
                   "equations": []}}}""",
        )
        _fetched = String[]
        _fetch = url -> begin
            push!(_fetched, String(url))
            haskey(_hosted, url) || error("offline test host has no '$url'")
            _hosted[url]
        end
        _load_offline(path) = EarthSciAST._load_document(
            EarthSciAST._read_json_document(read(path, String)), dirname(abspath(path));
            source = EarthSciAST._DocumentSource(fetch = _fetch)
        )
        begin
            mktempdir() do dir
                # (1) Template-library import: relative refs INSIDE the
                # URL-loaded library resolve against the URL base.
                consumer = joinpath(dir, "consumer.esm")
                write(
                    consumer, """
                    {"esm": "2.0.0", "metadata": {"name": "url_consumer"},
                     "models": {"M": {
                       "operator_imports":
                         [{"ref": "https://esm.invalid/lib/stencil.esm"}],
                       "variables": {
                         "x": {"type": "unknown", "units": "1", "default": 1.5},
                         "y": {"type": "unknown", "units": "1"}},
                       "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                                      "rhs": {"op": "-", "args": ["x"]}},
                                     {"lhs": "y",
                                      "rhs": {"op": "scale_by_n", "args": ["x"]}}]}}}"""
                )
                f = _load_offline(consumer)
                EarthSciAST._expand_refs!(f)   # rule firings write references (esm-spec §9.6.3 constraint 7); check what they denote
                @test f.index_sets["cells"].size == 8
                y = observed_definition(f.models["M"], "y")
                @test y isa OpExpr && y.op == "*"
                @test "https://esm.invalid/shared/grid.esm" in _fetched

                # (2) Cycle detection over canonical URL identity: the
                # dot-segment self-import collapses to the same key.
                cyc = joinpath(dir, "cyc.esm")
                write(
                    cyc, """
                    {"esm": "2.0.0", "metadata": {"name": "url_cyc_consumer"},
                     "models": {"M": {
                       "operator_imports":
                         [{"ref": "https://esm.invalid/cyc/a.esm"}],
                       "variables": {"x": {"type": "unknown", "units": "1", "default": 1.5}},
                       "equations": []}}}"""
                )
                @test _err_code(() -> _load_offline(cyc)) ==
                    "operator_import_cycle"

                # (3) Subsystem ref to a URL: the remote document's own
                # template import and nested subsystem ref join its URL base.
                wrapper = joinpath(dir, "wrapper.esm")
                write(
                    wrapper, """
                    {"esm": "2.0.0", "metadata": {"name": "url_wrapper"},
                     "models": {"Top": {
                       "variables": {"z": {"type": "unknown", "units": "1", "default": 2.5}},
                       "equations": [],
                       "subsystems": {"S": {"ref": "https://esm.invalid/models/outer.esm"}}}}}"""
                )
                fw = _load_offline(wrapper)
                EarthSciAST._expand_refs!(fw)
                sub = fw.models["Top"].subsystems["S"]
                @test sub isa EarthSciAST.Model
                w = observed_definition(sub, "w")
                @test w isa OpExpr && w.op == "*"   # template lowered via URL base
                inner = sub.subsystems["Inner"]
                @test inner isa EarthSciAST.Model
                @test haskey(inner.variables, "v")
                @test "https://esm.invalid/models/tpl/lib.esm" in _fetched
                @test "https://esm.invalid/models/inner.esm" in _fetched
            end
        end
    end

    # ------------------------------------------------------------------
    # metaparameter-EXPRESSION binding VALUES at import / subsystem edges
    # (esm-spec §9.7.6). A binding value may be an integer, a metaparameter
    # name, or a `{op:+|-|*|/, args}` tree whose free names resolve in the
    # IMPORTING document's metaparameter scope — so a child metaparameter can
    # be DERIVED (e.g. `NTGT = NX*NY`), which import renaming cannot express.
    # Mirrors pkg/earthsci-ast-py/tests/test_metaparam_expr_bindings.py.
    # ------------------------------------------------------------------
    @testset "metaparameter-expression binding values (esm-spec §9.7.6)" begin
        # ---- 1. the folding / validation helpers ----
        @testset "eval_meta_expr / require_meta_expr helpers" begin
            @test eval_meta_expr(
                Dict("op" => "*", "args" => ["NX", "NY"]),
                Dict("NX" => 18, "NY" => 20), "t"
            ) == 360
            @test eval_meta_expr("NX", Dict("NX" => 7), "t") == 7
            @test eval_meta_expr(5, Dict{String, Int64}(), "t") == 5
            # (NX + 2) * NY  with NX=4, NY=3  ->  18
            nested = Dict(
                "op" => "*",
                "args" => Any[Dict("op" => "+", "args" => Any["NX", 2]), "NY"]
            )
            @test eval_meta_expr(nested, Dict("NX" => 4, "NY" => 3), "t") == 18
            # require_meta_expr returns the value UNFOLDED
            prod = Dict("op" => "*", "args" => Any["NX", "NY"])
            @test require_meta_expr(prod, "t") == prod

            # Structural bad-op / empty-args / float caught at the edge (even with
            # a symbolic arg); unknown free name + inexact division at fold time.
            _hc(expr, env) = _err_code(
                () ->
                (require_meta_expr(expr, "t"); eval_meta_expr(expr, env, "t"))
            )
            @test _hc(
                Dict("op" => "%", "args" => Any["NX", 2]),
                Dict{String, Int64}()
            ) == "metaparameter_type_error"
            @test _hc(
                Dict("op" => "*", "args" => Any[]),
                Dict{String, Int64}()
            ) == "metaparameter_type_error"
            @test _hc(1.5, Dict{String, Int64}()) == "metaparameter_type_error"
            @test _hc(
                Dict("op" => "*", "args" => Any["NZ", "NY"]),
                Dict("NX" => 18, "NY" => 20)
            ) == "operator_import_unknown_name"
            @test _hc(
                Dict("op" => "/", "args" => Any["NX", 7]),
                Dict("NX" => 18)
            ) == "metaparameter_type_error"

            # A mount contribution's size: an unbound name stays symbolic, a
            # bound one folds, and a bound one that does not fold is an error.
            decl = Dict{String, Any}(
                "kind" => "interval",
                "size" => Dict("op" => "/", "args" => Any["NX", 7])
            )
            @test EarthSciAST.fold_mount_contribution(decl, Dict("NY" => 3)) === decl
            @test EarthSciAST.fold_mount_contribution(decl, Dict("NX" => 14))["size"] == 2
            @test _err_code(
                () -> EarthSciAST.fold_mount_contribution(decl, Dict("NX" => 18))
            ) == "metaparameter_type_error"
        end

        # ---- 2. import edge: GX = NX*NY carried symbolically, folds at close ----
        _lib_grid = """
        {
          "esm": "2.0.0",
          "metadata": {"name": "lib_grid"},
          "metaparameters": {"GX": {"type": "integer", "default": 2}},
          "index_sets": {"cells": {"kind": "interval", "size": "GX"}},
          "operators": {
            "one": {"params": [], "body": {"op": "const", "value": 1, "args": []}}
          }
        }
        """
        _model_importing(binding) = """
        {
          "esm": "2.0.0",
          "metadata": {"name": "model_import"},
          "metaparameters": {
            "NX": {"type": "integer", "default": 3},
            "NY": {"type": "integer", "default": 4}
          },
          "models": {
            "M": {
              "operator_imports": [
                {"ref": "./lib_grid.esm", "bindings": {"GX": $binding}}
              ],
              "variables": {"a": {"type": "parameter", "shape": ["cells"], "default": 0.0}},
              "equations": []
            }
          }
        }
        """

        @testset "import edge: product binding folds at the doc close" begin
            mktempdir() do d
                write(joinpath(d, "lib_grid.esm"), _lib_grid)
                bind = """{"op": "*", "args": ["NX", "NY"]}"""
                # explicit loader-API bindings (3 * 4)
                out = resolve_template_machinery(
                    JSON3.read(_model_importing(bind)), d;
                    metaparameters = Dict("NX" => 3, "NY" => 4)
                )
                @test out["index_sets"]["cells"]["size"] == 12
                # via metaparameter defaults (3 * 4)
                out2 = resolve_template_machinery(JSON3.read(_model_importing(bind)), d)
                @test out2["index_sets"]["cells"]["size"] == 12
            end
        end

        # ---- 3. subsystem / model edge: NTGT = NX*NY folds at the mount ----
        _child_regrid = """
        {
          "esm": "2.0.0",
          "metadata": {"name": "child_regrid"},
          "metaparameters": {
            "NX": {"type": "integer", "default": 2},
            "NY": {"type": "integer", "default": 2},
            "NTGT": {"type": "integer", "default": 4}
          },
          "index_sets": {
            "tgt_cells": {"kind": "interval", "size": "NTGT"},
            "gx": {"kind": "interval", "size": "NX"},
            "gy": {"kind": "interval", "size": "NY"}
          },
          "models": {
            "Regrid": {
              "variables": {"u": {"type": "unknown", "units": "1", "default": 0.0}},
              "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                             "rhs": {"op": "*", "args": [-0.5, "u"]}}]
            }
          }
        }
        """
        _parent_mount(bindings) = """
        {
          "esm": "2.0.0",
          "metadata": {"name": "parent_mount"},
          "metaparameters": {
            "NX": {"type": "integer", "default": 18},
            "NY": {"type": "integer", "default": 20}
          },
          "models": {
            "Host": {
              "variables": {},
              "equations": [],
              "subsystems": {
                "Regrid": {"ref": "./child_regrid.esm", "bindings": $bindings}
              }
            }
          }
        }
        """
        _sizes(f) = Dict(n => s.size for (n, s) in f.index_sets)

        @testset "mount edge: product binding folds to concrete at the mount" begin
            mktempdir() do d
                write(joinpath(d, "child_regrid.esm"), _child_regrid)
                p = joinpath(d, "parent_mount.esm")
                write(
                    p, _parent_mount(
                        """{"NX": "NX", "NY": "NY", "NTGT": {"op": "*", "args": ["NX", "NY"]}}"""
                    )
                )
                f = EarthSciAST.load_path(p; metaparameters = Dict("NX" => 18, "NY" => 20))
                sz = _sizes(f)
                @test sz["tgt_cells"] == 360   # NX*NY, derived — not a hand-supplied literal
                @test sz["gx"] == 18
                @test sz["gy"] == 20
            end
        end

        @testset "mount edge: product binding folds against parent defaults" begin
            mktempdir() do d
                write(joinpath(d, "child_regrid.esm"), _child_regrid)
                p = joinpath(d, "parent_mount.esm")
                write(
                    p, _parent_mount(
                        """{"NX": "NX", "NY": "NY", "NTGT": {"op": "*", "args": ["NX", "NY"]}}"""
                    )
                )
                f = EarthSciAST.load_path(p)   # no API bindings -> parent defaults 18, 20
                @test _sizes(f)["tgt_cells"] == 360
            end
        end

        @testset "mount edge: plain-integer bindings regression" begin
            mktempdir() do d
                write(joinpath(d, "child_regrid.esm"), _child_regrid)
                p = joinpath(d, "parent_plain.esm")
                write(p, _parent_mount("""{"NX": 5, "NY": 6, "NTGT": 30}"""))
                sz = _sizes(EarthSciAST.load_path(p))
                @test sz["tgt_cells"] == 30 && sz["gx"] == 5 && sz["gy"] == 6
            end
        end

        @testset "mount edge: unknown parent name is loud" begin
            mktempdir() do d
                write(joinpath(d, "child_regrid.esm"), _child_regrid)
                p = joinpath(d, "parent_bad.esm")
                write(
                    p, _parent_mount(
                        """{"NX": "NX", "NY": "NX", "NTGT": {"op": "*", "args": ["NX", "NZZ"]}}"""
                    )
                )
                @test _err_code(
                    () -> EarthSciAST.load_path(
                        p;
                        metaparameters = Dict("NX" => 18)
                    )
                ) == "operator_import_unknown_name"
            end
        end
    end
end
