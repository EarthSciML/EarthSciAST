//! Conformance tests for esm-spec §9.7 — template-library files,
//! `expression_template_imports`, and load-time `metaparameters`
//! (docs/content/rfcs/template-library-imports.md; esm-libraries-spec §2.1c).
//!
//! Mirrors the Julia reference suite
//! (`EarthSciAST.jl/test/template_imports_test.jl`): drives the
//! shared conformance fixtures under
//! `tests/conformance/expression_templates/` against the Julia-generated
//! goldens, the resolver-level invalid fixtures under
//! `tests/invalid/template_imports/` via `expected_errors.json`, and the
//! unit-level pinned semantics (exact 64/65 depth boundary, fold exactness,
//! expression-position substitution staying an AST, `only` visibility,
//! diamond bindings, the 0.8.0 version gate).

use earthsci_ast::Expr;
use earthsci_ast::extension::lower_expression_templates::{
    MAX_TEMPLATE_EXPANSION_DEPTH, expand, lower_expression_templates,
};
use earthsci_ast::{
    LoadOptions, load_path, load_path_with_options, load_string, load_string_with_options,
};
use earthsci_ast::{reject_template_imports_pre_v08, resolve_template_machinery};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;

/// An observed unknown's defining expression: from esm 1.0.0 that is the RHS of
/// the equation whose LHS is the bare variable (esm-spec §6.3.1), not a field
/// on the variable.
fn obs_def<'a>(model: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    earthsci_ast::observed_definition_json(model, name)
        .unwrap_or_else(|| panic!("{name} has no defining equation"))
}

/// `file` saved and its operator references expanded by the explicit
/// expansion utility (esm-spec §9.6.4 rule 2): what a reference denotes. The
/// loaded document itself keeps them (rule 1).
fn saved_expanded(file: &earthsci_ast::EsmFile) -> serde_json::Value {
    let mut v: serde_json::Value =
        serde_json::from_str(&earthsci_ast::to_json(file).expect("save")).expect("json");
    expand(&mut v).expect("expand");
    v
}

fn conf(parts: &[&str]) -> PathBuf {
    let mut p = common::repo_root().join("tests/conformance/expression_templates");
    for part in parts {
        p = p.join(part);
    }
    p
}

/// Raw §9.7 pipeline (resolve → lower → Expand), mirroring the Julia bridge
/// oracle `Expand(load_string(fixture))`: Option-B load preserves references, then
/// `expand` reproduces the Option-A `expanded*.esm` golden the fixtures are
/// pinned against (RFC out-of-line-expression-templates §12 gate 1).
fn expand_raw(fixture_path: &Path) -> Value {
    let src = std::fs::read_to_string(fixture_path).expect("read fixture");
    let raw: Value = serde_json::from_str(&src).expect("parse fixture");
    let dir = fixture_path.parent().expect("fixture dir");
    let resolved = resolve_template_machinery(&raw, dir, &BTreeMap::new())
        .expect("resolve template machinery");
    let mut out = resolved.unwrap_or(raw);
    lower_expression_templates(&mut out).expect("lower to fixpoint");
    expand(&mut out).expect("expand surviving references");
    out
}

fn golden(path: &Path) -> Value {
    let src = std::fs::read_to_string(path).expect("read golden");
    serde_json::from_str(&src).expect("parse golden")
}

// ---------------------------------------------------------------------------
// Conformance fixture groups vs the Julia goldens
// ---------------------------------------------------------------------------

/// import_smoke: the normative §9.7.7 four-file layering (grid → interior
/// stencil → zero-gradient BC rule → consuming model binding
/// {NLON: 288, NLAT: 181} with `only`) expands to the committed golden.
#[test]
fn import_smoke_matches_golden() {
    assert_eq!(
        expand_raw(&conf(&["import_smoke", "fixture.esm"])),
        golden(&conf(&["import_smoke", "expanded.esm"]))
    );

    // Typed happy path: index sets merged and folded at the edge bindings.
    let f = load_path(conf(&["import_smoke", "fixture.esm"])).expect("typed load");
    let isets = f.index_sets.as_ref().expect("index_sets");
    assert_eq!(isets["lon"].size, Some(288));
    assert_eq!(isets["lat"].size, Some(181));
    // D(c, wrt: lon) rewritten to a reference to the makearray rule (which
    // denotes its body); D(c, wrt: t) not.
    let eq = &f.models.as_ref().expect("models")["Advection"].equations[0];
    let Expr::Operator(lhs) = &eq.lhs else {
        panic!("lhs must be an operator node");
    };
    assert_eq!(lhs.op, "D");
    let Expr::Operator(rhs) = &eq.rhs else {
        panic!("rhs must be an operator node");
    };
    let Expr::Operator(stencil) = &rhs.args[1] else {
        panic!("rhs.args[1] must be an operator node");
    };
    assert_eq!(stencil.op, "apply_operator");
    assert_eq!(
        saved_expanded(&f)["models"]["Advection"]["equations"][0]["rhs"]["args"][1]["op"],
        "makearray"
    );
}

/// faq_int_ratio_golden: CONFORMANCE_SPEC §5.5.3.1 rule 1 on the
/// AST-golden pathway. A `coord` template body cos(pi·aggregate((i−1/2)·(1/8)))
/// is expanded so an integer ratio {op:/,args:[1,8]} lands inside a nested,
/// float-heavy aggregate `expr`. Julia's JSON3 reader widened those integer
/// tokens to `1.0/8.0`; serde_json reads them as integers, so this binding must
/// reproduce the committed `[1,8]` golden byte-for-byte (serde_json `Value`
/// equality distinguishes an integer from a float).
#[test]
fn faq_int_ratio_golden_matches_golden() {
    assert_eq!(
        expand_raw(&conf(&["faq_int_ratio_golden", "fixture.esm"])),
        golden(&conf(&["faq_int_ratio_golden", "expanded.esm"]))
    );
    // The in-aggregate ratio and the standalone dx=1/8 both stay integers.
    let expanded = expand_raw(&conf(&["faq_int_ratio_golden", "fixture.esm"]));
    let dx = &earthsci_ast::observed_definition_json(&expanded["models"]["M"], "dx")
        .expect("dx defining equation")["args"];
    assert!(dx[0].is_i64() || dx[0].is_u64());
    assert!(dx[1].is_i64() || dx[1].is_u64());
}

/// import_diamond: grid_shared reaches the model twice (via lib_flux_a and
/// lib_flux_b, both unbound); the deep-equal duplicates dedup at first
/// occurrence (§9.7.4/§9.7.5) and NC closes by default (10) at the root.
#[test]
fn import_diamond_dedups_and_matches_golden() {
    assert_eq!(
        expand_raw(&conf(&["import_diamond", "fixture.esm"])),
        golden(&conf(&["import_diamond", "expanded.esm"]))
    );
    let f = load_path(conf(&["import_diamond", "fixture.esm"])).expect("typed load");
    assert_eq!(
        f.index_sets.as_ref().expect("index_sets")["cells"].size,
        Some(10)
    );
}

/// import_order_determinism: equal-priority rules on the same pattern — the
/// winner is pinned by the effective declaration order (§9.7.4, depth-first
/// post-order = import array order), then flipped by explicit `priority`
/// (§9.6.3).
#[test]
fn import_order_pins_tie_break_and_priority_flips_it() {
    let d1 = expand_raw(&conf(&[
        "import_order_determinism",
        "fixture_import_order.esm",
    ]));
    assert_eq!(
        d1,
        golden(&conf(&[
            "import_order_determinism",
            "expanded_import_order.esm"
        ]))
    );
    let d2 = expand_raw(&conf(&[
        "import_order_determinism",
        "fixture_priority_override.esm",
    ]));
    assert_eq!(
        d2,
        golden(&conf(&[
            "import_order_determinism",
            "expanded_priority_override.esm"
        ]))
    );
    // Winner sanity, independent of the goldens: earlier import wins the
    // equal-priority tie (2*x); explicit priority 10 out-ranks it (5*x).
    assert_eq!(
        earthsci_ast::observed_definition_json(&d1["models"]["M"], "y")
            .expect("y defining equation")["args"][0],
        json!(2)
    );
    assert_eq!(
        earthsci_ast::observed_definition_json(&d2["models"]["M"], "y")
            .expect("y defining equation")["args"][0],
        json!(5)
    );
}

// ---------------------------------------------------------------------------
// Import-edge renaming / namespacing + free-name rebinding (esm-spec §9.7.7)
// ---------------------------------------------------------------------------

/// import_rename_two_instances: the same grid library imported twice with
/// DIFFERENT `rename`/`prefix`, giving two distinct registrations that no longer
/// collide, expands to the committed golden.
#[test]
fn import_rename_two_instances_matches_golden() {
    assert_eq!(
        expand_raw(&conf(&["import_rename_two_instances", "fixture.esm"])),
        golden(&conf(&["import_rename_two_instances", "expanded.esm"]))
    );
}

/// import_where_rename_two_instances: a `where`-constrained div rule imported
/// twice under prefix has its `where.F.shape` rewritten x -> meshA.x / meshB.x
/// in lockstep with the index set, so each instance registers and fires only on
/// its own field. Without the rewrite this raised
/// operator_constraint_unknown_index_set (§9.7.7 regression guard).
#[test]
fn import_where_rename_two_instances_matches_golden() {
    let d = expand_raw(&conf(&["import_where_rename_two_instances", "fixture.esm"]));
    assert_eq!(
        d,
        golden(&conf(&[
            "import_where_rename_two_instances",
            "expanded.esm"
        ]))
    );
    let model = &d["models"]["TwoGrids"];
    let va = obs_def(model, "div_A");
    let vb = obs_def(model, "div_B");
    assert_eq!(va["op"], "*"); // both div nodes lowered
    assert_eq!(vb["op"], "*");
    assert_eq!(va["args"][0]["op"], "/");
    assert_eq!(va["args"][0]["args"][1], 16);
    assert_eq!(vb["args"][0]["args"][1], 8);
    assert_eq!(va["args"][1], "F_A");
    assert_eq!(vb["args"][1], "F_B");
}

/// import_rename_integral_axis: the §9.7.7 occurrence list for an `integral`
/// rewrite rule. The rename must rewrite the AXIS-NAMING scalar fields of the
/// `match` — the integration variable `var` AND a bare-axis-name `lower`/`upper`
/// bound — alongside `wrt`/`dim`. Otherwise the renamed instance keeps matching
/// the library's own axis, never fires on the consumer's renamed one, and the
/// integral survives lowering (`unlowered_operator`).
#[test]
fn import_rename_integral_axis_matches_golden() {
    let d = expand_raw(&conf(&["import_rename_integral_axis", "fixture.esm"]));
    assert_eq!(
        d,
        golden(&conf(&["import_rename_integral_axis", "expanded.esm"]))
    );
    let model = &d["models"]["Column"];
    // (the fixture's prose mentions the op by name, so match the op FIELD)
    assert!(
        !model.to_string().contains("\"op\":\"integral\""),
        "an `integral` survived lowering; the renamed rule did not fire"
    );
    // Each instance lowered on its OWN axis at its OWN cell measure: the rename
    // carried `var`/`upper` per edge, so col's rule fired on lev, row's on lat.
    for (name, axis, n) in [("Q", "lev", 4), ("P", "lat", 3)] {
        let agg = obs_def(model, name);
        assert_eq!(agg["op"], "faq");
        assert_eq!(agg["ranges"]["i"]["from"], axis);
        assert_eq!(agg["ranges"]["j"]["from"], axis);
        let measure = &agg["expr"]["args"][1];
        assert_eq!(measure["op"], "/");
        assert_eq!(measure["args"][1], n);
    }
}

/// metaparam_axis_name_collision: §9.7.6 substitution is per-FIELD, not
/// per-NODE. The fixture names four metaparameters after the structural string
/// field standing beside them — `lev` (the `dim`/`wrt`/`var` axis names), `max`
/// (an operator name), `flux` (a node `id`) and `continuous` (an
/// `expect_cadence` enum value) — and writes each one in an expression position
/// too, so both halves of the split are pinned at once.
///
/// Before the fix an operator name WAS an expression position here: with `max`
/// bound to 3, `{"op": "max", …}` became `{"op": 3, …}` and the document then
/// died in the typed load with a raw "cannot unmarshal number into `op`" rather
/// than a diagnostic.
#[test]
fn metaparam_axis_name_collision_matches_golden() {
    let d = expand_raw(&conf(&["metaparam_axis_name_collision", "fixture.esm"]));
    assert_eq!(
        d,
        golden(&conf(&["metaparam_axis_name_collision", "expanded.esm"]))
    );
    let model = &d["models"]["M"];

    // NODE-HEADER fields survive verbatim…
    let rhs0 = &model["equations"][0]["rhs"];
    assert_eq!(rhs0["op"], "max");
    assert_eq!(rhs0["id"], "flux");
    assert_eq!(rhs0["expect_cadence"], "continuous");
    // …while the genuine expression position in the SAME node closes: the skip
    // is per-KEY, not per-NODE.
    assert_eq!(rhs0["args"], json!(["c", 3]));

    // AXIS fields name a spatial coordinate (§4.9.1, §4.2), never a value.
    let g = obs_def(model, "g");
    assert_eq!(g["args"][0]["dim"], "lev");
    assert_eq!(g["args"][1]["wrt"], "lev");
    assert_eq!(g["args"][2]["var"], "lev");
    assert_eq!(g["args"][3], 4);

    // The two remaining collisions close in ordinary argument positions.
    assert_eq!(obs_def(model, "s")["args"], json!([5, 7]));

    // OP-REGISTRY fields: a closed-registry id or literal enum parameterizing
    // the node's op is a name, not a value, so it is not an expression position
    // either. Each node carries a genuine expression position alongside it.
    let r = obs_def(model, "r");
    assert_eq!(r["args"][0]["reduce"], "max");
    assert_eq!(r["args"][0]["expr"]["args"], json!(["i", 3]));
    assert_eq!(r["args"][1]["semiring"], "min_sum");
    assert_eq!(r["args"][1]["expr"]["args"], json!(["i", 6]));
    assert_eq!(r["args"][2]["fn"], "max");
    assert_eq!(r["args"][2]["args"], json!(["c", 3]));
    // An open rewrite-target op's `attrs` mirror the fixed dim/side/wrt/var
    // slots, not `args` — scalar attribute NAMES, never expressions.
    assert_eq!(r["args"][3]["attrs"], json!({"limiter": "max"}));
    assert_eq!(r["args"][3]["args"], json!(["c", 3]));
}

/// metaparam_structural_field_collision: loop symbols, references, enums, units
/// and free text are names, and a map key is a declared name rather than a
/// field (esm-spec §9.7.6). Four metaparameters are spelled like structural
/// values — `row_id` (a join key column, free text), `m` (a unit symbol), `edge`
/// (a placement tag, a comment, citation text), `ode` (an enum) — and each also
/// sits in an expression position, where it closes; so does `a`, a dense range
/// bound beside the loop symbol `p` (a metaparameter spelled like a loop symbol
/// is `metaparameter_name_conflict`).
#[test]
fn metaparam_structural_field_collision_matches_golden() {
    let d = expand_raw(&conf(&[
        "metaparam_structural_field_collision",
        "fixture.esm",
    ]));
    assert_eq!(
        d,
        golden(&conf(&[
            "metaparam_structural_field_collision",
            "expanded.esm"
        ]))
    );
    let model = &d["models"]["M"];
    assert_eq!(model["system_kind"], "ode");
    assert_eq!(
        model["reference"],
        json!({"citation": "edge", "doi": "edge", "url": "edge", "notes": "row_id"})
    );
    assert_eq!(model["variables"]["u"]["default_units"], "m");
    assert_eq!(model["variables"]["u"]["location"], "edge");
    let deqs: Vec<&Value> = model["equations"]
        .as_array()
        .expect("equations")
        .iter()
        .filter(|eq| !eq["lhs"].is_string())
        .collect();
    assert_eq!(deqs.len(), 1);
    assert_eq!(deqs[0]["_comment"], "edge");
    assert_eq!(deqs[0]["rhs"]["args"], json!(["c", 3]));

    // A join clause's key columns and the loop symbols they are read at are
    // names; substituting them makes the document schema-invalid.
    let r = obs_def(model, "r");
    assert_eq!(r["output_idx"], json!(["p"]));
    assert_eq!(
        r["join"],
        json!([{"on": [["row_id", "row_id"]], "syms": ["p", "b"]}])
    );
    assert_eq!(r["expr"]["args"], json!([22, 5]));
    let k = obs_def(model, "k");
    assert_eq!(k["reduce"], "max");
    assert_eq!(k["ranges"]["p"], json!([1, 11]));
    assert_eq!(k["expr"]["args"], json!(["c", 7]));

    // A map key is a declared name, not a field: variables named `source` and
    // `type` still have their guesses substituted.
    assert_eq!(
        model["guesses"],
        json!({"source": {"op": "*", "args": [5, 2]}, "type": {"op": "*", "args": [5, 3]}})
    );
    assert_eq!(obs_def(model, "source")["args"], json!(["c", 22]));
    assert_eq!(obs_def(model, "type")["args"], json!(["c", 7]));
}

/// import_rename_name_keyed_map_entries: the §9.7.7 rename walk never
/// dispatches on a map entry name (esm-spec §9.7.6 map-key rule). A `ranges`
/// entry spelled `dim` still has its `from` follow the prefix, and apply-node
/// `bindings` entries spelled `units` / `dim` are variable-reference positions,
/// so their free names are rebindable.
#[test]
fn import_rename_name_keyed_map_entries_matches_golden() {
    let d = expand_raw(&conf(&[
        "import_rename_name_keyed_map_entries",
        "fixture.esm",
    ]));
    assert_eq!(
        d,
        golden(&conf(&[
            "import_rename_name_keyed_map_entries",
            "expanded.esm"
        ]))
    );
    let total = obs_def(&d["models"]["M"], "total");
    assert_eq!(total["ranges"], json!({"dim": {"from": "L.cells"}}));
    assert_eq!(
        total["expr"]["args"][1],
        json!({"op": "*", "args": ["kk", "kk2"]})
    );
}

/// import_where_rename_unknown_index_set: a `where` shape naming a set the
/// library never declares survives the rename as spelled and is rejected at rule
/// registration — the fix does not paper over genuine typos.
#[test]
fn import_where_rename_unknown_index_set_rejected() {
    let e = load_path(conf(&[
        "import_where_rename_unknown_index_set",
        "fixture.esm",
    ]))
    .expect_err("bad where set must fail to load");
    let msg = e.to_string();
    assert!(
        msg.contains("[operator_constraint_unknown_index_set]"),
        "got: {msg}"
    );
}

/// import_library_enum: a template library's `enum` ops resolve against the
/// library's own `enums` block (esm-spec §9.3), so the importer needs no copy of
/// it, and an importer redeclaring the enum with a different value (7 where the
/// library says 1) does not change what the library's template computes.
#[test]
fn import_library_enum_resolves_in_the_library_scope() {
    assert_eq!(
        expand_raw(&conf(&["import_library_enum", "fixture.esm"])),
        golden(&conf(&["import_library_enum", "expanded.esm"]))
    );
    // Rule 3 lowers an `enum` op spelled by a parameter per template instance,
    // at load (esm-spec §9.6.4 rule 3); the golden carries it lowered.
    assert_eq!(
        expand_raw(&conf(&[
            "import_library_enum",
            "fixture_importer_redeclares.esm"
        ])),
        golden(&conf(&[
            "import_library_enum",
            "expanded_importer_redeclares.esm"
        ]))
    );
    let f = load_path(conf(&[
        "import_library_enum",
        "fixture_importer_redeclares.esm",
    ]))
    .expect("importer redeclaring the library's enum loads");
    let doc = saved_expanded(&f);
    let model = &doc["models"]["Consumer"];
    let library_body = obs_def(model, "isPerHorsepowerHour");
    assert_eq!(library_body["op"], json!("=="));
    assert_eq!(library_body["args"][1]["op"], json!("const"));
    assert_eq!(library_body["args"][1]["value"], json!(1));
    assert_eq!(obs_def(model, "importerCode")["value"], json!(7));
    let caller_bound = obs_def(model, "callerBoundCode");
    assert_eq!(caller_bound["args"][0]["value"], json!(7));
    assert_eq!(caller_bound["args"][1]["value"], json!(1));
    // The library's own call binds `g_per_gallon`, so it keeps the library's 2; a
    // symbol the importer binds, directly or through a forwarded parameter, takes 9.
    assert_eq!(obs_def(model, "gallonCode")["value"], json!(2));
    assert_eq!(obs_def(model, "importerBoundCode")["value"], json!(9));
    assert_eq!(obs_def(model, "forwardedCode")["value"], json!(9));
    // An importer declaring no enums still loads the library's own call.
    let f = load_path(conf(&["import_library_enum", "fixture.esm"]))
        .expect("importer with no enums loads the library's own call");
    let doc = saved_expanded(&f);
    assert_eq!(
        obs_def(&doc["models"]["Consumer"], "gallonCode")["value"],
        json!(2)
    );
}

/// import_library_enum_undeclared: a library body naming an enum the library
/// does not declare is `unknown_enum`, reported against the library and the
/// template — even when the importer declares that enum (esm-spec §9.3).
#[test]
fn import_library_enum_undeclared_is_reported_against_the_library() {
    for fixture in ["fixture.esm", "fixture_importer_declares.esm"] {
        let e = load_path(conf(&["import_library_enum_undeclared", fixture]))
            .expect_err("library enum the library does not declare must fail to load");
        let msg = e.to_string();
        assert!(msg.contains("[unknown_enum]"), "{fixture}: got: {msg}");
        assert!(msg.contains("lib.esm"), "{fixture}: got: {msg}");
        assert!(
            msg.contains("plus_horsepower_code"),
            "{fixture}: got: {msg}"
        );
    }
}

/// import_rebind_keyed_factors: `rebind` rewrites a free keyed-factor name in an
/// imported template body/registry, transitively through every occurrence.
#[test]
fn import_rebind_keyed_factors_matches_golden() {
    assert_eq!(
        expand_raw(&conf(&["import_rebind_keyed_factors", "fixture.esm"])),
        golden(&conf(&["import_rebind_keyed_factors", "expanded.esm"]))
    );
}

/// import_rename_diamond: a diamond import where each edge renames the shared
/// library differently, so the two arrive as distinct (non-deduped) names.
#[test]
fn import_rename_diamond_matches_golden() {
    assert_eq!(
        expand_raw(&conf(&["import_rename_diamond", "fixture.esm"])),
        golden(&conf(&["import_rename_diamond", "expanded.esm"]))
    );
}

// ---------------------------------------------------------------------------
// Spec pins: §4.7 subsystem index_sets merge, §4.3.2 makearray region bounds
// ---------------------------------------------------------------------------

/// §4.7 subsystem index-set merge: mounting `subsystem_mesh_lib.esm` merges its
/// top-level `index_sets` into the importing document's registry — the
/// deep-equal `cells` (size 5) is idempotent and the undeclared `vertices`
/// (size 4) is brought in.
#[test]
fn subsystem_index_sets_merge_into_document() {
    let valid = common::repo_root().join("tests/valid");
    let f = load_path(valid.join("subsystem_index_set_merge.esm")).expect("merge load");
    let isets = f.index_sets.as_ref().expect("index_sets");
    assert_eq!(isets["cells"].size, Some(5));
    assert_eq!(isets["vertices"].size, Some(4));

    // The mesh file also loads standalone as an ordinary single-model document.
    let mesh = load_path(valid.join("subsystem_mesh_lib.esm")).expect("mesh standalone load");
    let mesh_isets = mesh.index_sets.as_ref().expect("index_sets");
    assert_eq!(mesh_isets["cells"].size, Some(5));
    assert_eq!(mesh_isets["vertices"].size, Some(4));
}

/// §4.7 "Two mount forms, one mechanism": a TOP-LEVEL `models.<k>` `{ref}` mount
/// merges the leaf's `index_sets` exactly as the `subsystems.<k>` form above
/// does. The two fixtures mount the SAME leaf (`tests/valid/subsystem_mesh_lib.esm`)
/// through the other attachment point, so this is a differential test of the two
/// forms: `cells` is redeclared deep-equal (idempotent), and `vertices` — declared
/// only by the leaf, yet the axis the assembling document's own `Host.diag` is
/// shaped over — is brought in. Before the merge existed here the axis was
/// silently dropped and an assembly had to redeclare its leaves' axes.
#[test]
fn toplevel_ref_mount_merges_leaf_index_sets() {
    let valid = common::repo_root().join("tests/valid");
    let f =
        load_path(valid.join("toplevel_ref_index_set_merge.esm")).expect("top-level mount load");
    let isets = f.index_sets.as_ref().expect("index_sets");
    assert_eq!(isets["cells"].size, Some(5));
    assert_eq!(isets["vertices"].size, Some(4));

    // The mount is a real splice, not a surviving `{ref}` stub.
    let models = f.models.as_ref().expect("models");
    assert!(
        models["M"].variables.contains_key("area"),
        "leaf spliced in"
    );

    // A non-deep-equal collision is `subsystem_index_set_conflict` — the SAME
    // diagnostic the subsystems-edge form raises, not last-writer-wins.
    let e = load_path(
        common::repo_root()
            .join("tests/invalid/template_imports/toplevel_ref_index_set_conflict.esm"),
    )
    .expect_err("size disagreement must be rejected");
    assert!(
        e.to_string().contains("[subsystem_index_set_conflict]"),
        "got: {e}"
    );

    // §4.7 merges a mounted file's axes "after the referenced document's
    // metaparameters are closed and folded", and the top-level mount edge now
    // runs that close (§9.7.6 site 3) exactly as the `subsystems.<k>` edge
    // does. The leaf's only axis is sized by the leaf's OWN metaparameter
    // `NLEV` (default 4), so it folds AT THE EDGE, in the leaf's scope, and
    // reaches the registry as 4 — the importer redeclares nothing. This used to
    // be held back by a fold guard and the axis stayed undeclared.
    let f = load_path(valid.join("toplevel_ref_metaparameter_axis.esm"))
        .expect("a metaparameter-sized leaf axis must fold at the edge and merge");
    let isets = f.index_sets.as_ref().expect("index_sets");
    assert_eq!(
        isets["lev"].size,
        Some(4),
        "the axis must take the LEAF's own default, folded in the leaf's scope"
    );
}

/// §4.3.2 makearray region bounds: the empty bound `[start, start-1]` (here
/// `[2, N-1]` folding to `[2, 1]` at the default N = 2) loads clean; rebinding
/// N = 1 folds it to `[2, 0]`, INVERTED, rejected with `makearray_region_inverted`.
#[test]
fn makearray_empty_region_min_extent_and_inverted() {
    let path = common::repo_root().join("tests/valid/makearray_empty_region_min_extent.esm");
    // Default N = 2 → interior region [2, 1] (empty, legal): loads clean.
    load_path(&path).expect("empty min-extent region loads clean");

    // Loader-API N = 1 → interior region [2, 0] (inverted): rejected.
    let mut api = BTreeMap::new();
    api.insert("N".to_string(), 1i64);
    let e = load_path_with_options(&path, &api).expect_err("inverted region must be rejected");
    assert!(
        e.to_string().contains("[makearray_region_inverted]"),
        "got: {e}"
    );
}

/// §4.3.2 makearray region positions are 1-based: the face region
/// `[N-1, N-1]` folds to `[0, 0]` at the default N = 1, a NON-EMPTY region
/// below position 1, rejected with `makearray_region_out_of_range`; at N = 2
/// it folds to `[1, 1]` and loads clean. An EMPTY region below 1 (`[N-1,
/// N-2]` folding to `[0, -1]`) contributes nothing and is not refused.
#[test]
fn makearray_region_below_one_is_out_of_range_unless_empty() {
    let path = common::repo_root()
        .join("tests/invalid/template_imports/makearray_region_out_of_range.esm");
    let e = load_path(&path).expect_err("a non-empty region at position 0 must be rejected");
    assert!(
        e.to_string().contains("[makearray_region_out_of_range]"),
        "got: {e}"
    );

    let mut api = BTreeMap::new();
    api.insert("N".to_string(), 2i64);
    load_path_with_options(&path, &api).expect("[1, 1] at N = 2 loads clean");

    let mut doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read fixture"))
            .expect("parse fixture");
    let n_minus = |k: i64| json!({"op": "-", "args": ["N", k]});
    doc["models"]["Faces"]["equations"][0]["rhs"]["regions"][1] = json!([[n_minus(1), n_minus(2)]]);
    earthsci_ast::load_string(&doc.to_string())
        .expect("an empty region [0, -1] below position 1 is not refused");
}

// ---------------------------------------------------------------------------
// JSON float round-trip exactness (serde_json `float_roundtrip`)
// ---------------------------------------------------------------------------

/// A 16-17-significant-digit JSON float literal MUST parse to the SAME f64 bits
/// as `str::parse::<f64>` (the correctly-rounded nearest f64 Julia/Python
/// produce) and re-emit byte-identically. The default serde_json fast path is
/// 1 ulp off on these two literals — the `float_roundtrip` feature fixes it,
/// restoring AST byte identity on parse→emit for full-precision coordinates.
#[test]
fn json_float_literals_round_trip_bit_exact() {
    for lit in ["-104.52369275835723", "42.059133583516356"] {
        let v: Value = serde_json::from_str(lit).expect("parse float literal");
        let parsed = v.as_f64().expect("f64");
        let truth: f64 = lit.parse().expect("std parse");
        assert_eq!(
            parsed.to_bits(),
            truth.to_bits(),
            "{lit}: serde_json parsed {parsed:?} (bits {:016x}), std parses {truth:?} (bits {:016x})",
            parsed.to_bits(),
            truth.to_bits()
        );
        assert_eq!(
            serde_json::to_string(&v).expect("re-emit"),
            lit,
            "{lit} must re-emit byte-identically"
        );
    }

    // End-to-end through the crate load→emit: a const carrying the full-precision
    // coordinates survives parse→emit verbatim (AST byte identity).
    let doc = r#"
        {
          "esm": "2.0.0",
          "metadata": {
            "name": "ulp"
          },
          "models": {
            "M": {
              "variables": {
                "x": {
                  "type": "unknown",
                  "units": "1",
                  "default": 0.5
                },
                "pt": {
                  "type": "unknown",
                  "units": "1"
                }
              },
              "equations": [
                {
                  "lhs": {
                    "op": "D",
                    "args": [
                      "x"
                    ],
                    "wrt": "t"
                  },
                  "rhs": {
                    "op": "-",
                    "args": [
                      "x"
                    ]
                  }
                },
                {
                  "lhs": "pt",
                  "rhs": {
                    "op": "const",
                    "args": [],
                    "value": [
                      -104.52369275835723,
                      42.059133583516356
                    ]
                  }
                }
              ]
            }
          }
        }
        "#
    .to_string();
    let f = earthsci_ast::load_string(&doc).expect("load ulp doc");
    let text = earthsci_ast::to_json(&f).expect("save ulp doc");
    assert!(
        text.contains("-104.52369275835723"),
        "longitude literal must survive verbatim: {text}"
    );
    assert!(
        text.contains("42.059133583516356"),
        "latitude literal must survive verbatim: {text}"
    );
}

/// metaparameter_resolutions: one problem file instantiated at N = 4 / 8 via
/// §4.7 subsystem-ref `bindings` (§9.7.6 binding site 3), compared against
/// the typed round-trip goldens.
#[test]
fn metaparameter_resolutions_via_subsystem_ref_bindings() {
    for (wrapper, golden_name, n) in [
        ("wrapper_n4.esm", "expanded_n4.esm", 4i64),
        ("wrapper_n8.esm", "expanded_n8.esm", 8i64),
    ] {
        let wrapper_path = conf(&["metaparameter_resolutions", wrapper]);
        // Raw pipeline: parse the wrapper and resolve its subsystem refs —
        // the §9.7 machinery of problem.esm closes with the edge bindings.
        let src = std::fs::read_to_string(&wrapper_path).expect("read wrapper");
        let mut v: Value = serde_json::from_str(&src).expect("parse wrapper");
        earthsci_ast::resolve_subsystem_refs_raw(&mut v, wrapper_path.parent().unwrap())
            .expect("resolve subsystem refs");
        assert_eq!(
            v,
            golden(&conf(&["metaparameter_resolutions", golden_name]))
        );

        // Typed anchors through the full load.
        let f = load_path(&wrapper_path).expect("typed load");
        let sweep = &f.models.as_ref().expect("models")["Sweep"];
        let problem =
            serde_json::to_value(&sweep.subsystems.as_ref().expect("subsystems")["Problem"])
                .expect("subsystem serializes");
        let problem = &problem;
        // Expression position: bare "N" substituted as an integer literal.
        assert_eq!(
            *earthsci_ast::observed_definition_json(problem, "npts")
                .expect("npts defining equation"),
            json!(n)
        );
        // Expression-position division stays an AST division (no folding).
        assert_eq!(
            *earthsci_ast::observed_definition_json(problem, "half")
                .expect("half defining equation"),
            json!({"op": "/", "args": [n, 2]})
        );
        // Structural site: the aggregate dense range folded exactly.
        assert_eq!(
            earthsci_ast::observed_definition_json(problem, "ramp")
                .expect("ramp defining equation")["ranges"]["i"],
            json!([1, n / 2])
        );
    }
}

/// Loader-API bindings (§9.7.6 site 4) beat defaults (site 5); binding an
/// undeclared name is `operator_import_unknown_name`.
#[test]
fn loader_api_bindings_and_defaults() {
    let problem = conf(&["metaparameter_resolutions", "problem.esm"]);
    let fdef = load_path(&problem).expect("default load");
    let models = fdef.models.as_ref().expect("models");
    let npts = earthsci_ast::observed_definitions(&models["Problem"])
        .remove("npts")
        .expect("npts defining equation");
    assert_eq!(npts, Expr::Integer(2)); // default

    let mut api = BTreeMap::new();
    api.insert("N".to_string(), 6i64);
    let fapi = load_path_with_options(&problem, &api).expect("API-bound load");
    let models = fapi.models.as_ref().expect("models");
    let npts = earthsci_ast::observed_definitions(&models["Problem"])
        .remove("npts")
        .expect("npts defining equation");
    assert_eq!(npts, Expr::Integer(6)); // API > default

    let mut bogus = BTreeMap::new();
    bogus.insert("Q".to_string(), 1i64);
    let e = load_path_with_options(&problem, &bogus).expect_err("unknown API binding");
    assert!(
        e.to_string().contains("[operator_import_unknown_name]"),
        "got: {e}"
    );
}

/// The valid-suite fixtures: a model-less template-library document loads
/// clean (esm-spec §9.7.1) with its §9.7 constructs consumed, and the
/// minimal consumer lowers the imported match rule at load.
#[test]
fn valid_suite_library_and_minimal_consumer() {
    let valid = common::repo_root().join("tests/valid");
    let lib = load_path(valid.join("template_import_lib.esm")).expect("library load");
    assert!(lib.models.is_none());
    assert_eq!(
        lib.index_sets.as_ref().expect("index_sets")["cells"].size,
        Some(8)
    );

    // Loader-API binding overrides the default on the library itself.
    let mut api = BTreeMap::new();
    api.insert("N".to_string(), 12i64);
    let lib12 =
        load_path_with_options(valid.join("template_import_lib.esm"), &api).expect("N=12 load");
    assert_eq!(
        lib12.index_sets.as_ref().expect("index_sets")["cells"].size,
        Some(12)
    );

    let m = load_path(valid.join("template_import_minimal.esm")).expect("consumer load");
    assert_eq!(
        m.index_sets.as_ref().expect("index_sets")["cells"].size,
        Some(8)
    );
    // scale_by_n(x) lowered by the imported match rule to x * 8 (the
    // zero-parameter n_cells body composed and N folded at registration).
    let doc = saved_expanded(&m);
    assert_eq!(
        obs_def(&doc["models"]["M"], "y"),
        &json!({"op": "*", "args": ["x", 8]})
    );
}

/// A CONSUMER file round-trips to its expanded, folded form (§9.7.6): the
/// load-time constructs — `expression_template_imports` (an import directive)
/// and the `apply_expression_template` CALL SITES it lowers — do not survive.
///
/// This fixture declares no top-level `expression_templates` registry and no
/// top-level `metaparameters` block, so there is no DECLARATION here to preserve
/// (contrast `template_library_round_trips_to_itself`). Option A expands call
/// sites; it does not delete declarations (§9.6.4 rule 5) — the two cases are
/// different, and this test only ever covered the first.
#[test]
fn consumer_round_trip_emits_expanded_folded_form() {
    let f = load_path(conf(&["import_smoke", "fixture.esm"])).expect("load");
    let text = earthsci_ast::to_json(&f).expect("save");
    assert!(!text.contains("operator_imports"));
    // The references survive, with the definitions they name written in the
    // component's `operators` block (esm-spec §9.6.4 rules 1 and 5).
    let saved: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert!(text.contains("apply_operator"));
    assert!(saved["models"]["Advection"]["operators"].is_object());
    let reloaded = earthsci_ast::load_string(&text).expect("reload");
    assert_eq!(
        reloaded.index_sets.as_ref().expect("index_sets")["lon"].size,
        Some(288)
    );
}

/// A TEMPLATE-LIBRARY file MUST round-trip to itself (esm-spec §9.6.4 rule 5).
///
/// The top-level `expression_templates` registry and `metaparameters` block are
/// DECLARATIONS — peers of `index_sets`, not `apply_expression_template` call
/// sites. Option A expands call sites; it does NOT delete declarations. Both
/// survive `parse → emit` VERBATIM.
///
/// The loader deleted them, so a pure library file emitted as
/// `{esm, metadata, index_sets}` — carrying NONE of the five top-level payload
/// keys, which the schema's top-level `anyOf` rejects. With rule 4 (validation
/// runs post-expansion), a conforming template library was UNREPRESENTABLE:
/// legal on disk, illegal the moment it was loaded and re-emitted. A document
/// kind that cannot round-trip to itself is not a document kind.
///
/// VERBATIM is asserted, not merely "present": the folding phases mutate the
/// registry in place, so preserving the WORKING copy would emit the folded form
/// and a library would still not round-trip to ITSELF.
#[test]
fn template_library_round_trips_to_itself() {
    for lib in ["template_import_lib.esm", "template_import_rename_lib.esm"] {
        let path = common::repo_root().join("tests/valid").join(lib);
        // Read through the esm 2.4.0 wire spellings (esm-spec §9.6.12): the
        // library is written with the old field and reference names.
        let original: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&path)
                .expect("read")
                .replace("\"expression_templates\"", "\"operators\"")
                .replace("\"apply_expression_template\"", "\"apply_operator\""),
        )
        .expect("parse source");

        let loaded = load_path(&path).unwrap_or_else(|e| panic!("{lib} must load: {e:?}"));
        let emitted: serde_json::Value =
            serde_json::from_str(&earthsci_ast::to_json(&loaded).expect("save"))
                .expect("parse emit");

        for key in ["operators", "metaparameters"] {
            assert!(
                original.get(key).is_some(),
                "{lib} is only a meaningful pin if it authors `{key}`"
            );
            assert_eq!(
                emitted.get(key),
                original.get(key),
                "{lib}: `{key}` must survive parse → emit VERBATIM (§9.6.4 rule 5)"
            );
        }

        // The emitted document must still carry a top-level payload key — this is
        // the schema `anyOf` that the deletion violated.
        assert!(
            ["models", "reaction_systems", "data_sources", "operators",]
                .iter()
                .any(|k| emitted.get(*k).is_some()),
            "{lib}: emitted form carries none of the top-level payload keys"
        );

        // And it must re-load: legal on disk MUST mean legal after a round-trip.
        earthsci_ast::load_string(&earthsci_ast::to_json(&loaded).expect("save"))
            .unwrap_or_else(|e| panic!("{lib} must re-load after emit: {e:?}"));
    }
}

/// Every resolver-level invalid fixture fails with the exact stable
/// diagnostic code pinned in tests/invalid/expected_errors.json
/// (`resolver_error_code`). The codes are embedded as `[<code>]` in the
/// error string — the crate's established surfacing convention for
/// `ExpressionTemplateError` through `load_string()`.
#[test]
fn invalid_fixtures_fail_with_exact_codes() {
    let invalid_dir = common::repo_root().join("tests/invalid/template_imports");
    let expected: Value = serde_json::from_str(
        &std::fs::read_to_string(common::repo_root().join("tests/invalid/expected_errors.json"))
            .expect("read expected_errors.json"),
    )
    .expect("parse expected_errors.json");

    let mut fixtures: Vec<PathBuf> = std::fs::read_dir(&invalid_dir)
        .expect("read invalid dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "esm"))
        .collect();
    fixtures.sort();
    assert!(!fixtures.is_empty());

    let mut seen_codes: std::collections::HashSet<String> = std::collections::HashSet::new();
    for fixture in &fixtures {
        let fname = fixture.file_name().unwrap().to_string_lossy().into_owned();
        let entry = expected
            .get(&fname)
            .unwrap_or_else(|| panic!("expected_errors.json entry for {fname}"));
        assert_eq!(entry["resolver_only"], json!(true), "{fname}");
        let want = entry["resolver_error_code"]
            .as_str()
            .unwrap_or_else(|| panic!("resolver_error_code for {fname}"));
        let e = load_path(fixture).expect_err(&format!("{fname} must fail to load"));
        let msg = e.to_string();
        assert!(
            msg.contains(&format!("[{want}]")),
            "{fname}: expected code [{want}], got: {msg}"
        );
        seen_codes.insert(want.to_string());
    }
    // The fixture set exercises the §9.6.6 / §9.7 code table reachable through
    // FIXTURES. Two codes are not: `operator_import_unresolved` (a missing file
    // is not representable as a fixture) and `operator_import_version_too_old`
    // (esm 1.0.0 rejects a pre-0.8.0 document at the major-version gate long
    // before the §9.7 constructs are looked at, so no loadable fixture can
    // reach it — its own fixture was retired for that reason). Both are pinned
    // by the unit tests below, directly against the gate functions.
    for code in [
        "operator_import_not_library",
        "operator_library_illegal_payload",
        "subsystem_ref_is_operator_library",
        "operator_import_cycle",
        "operator_import_name_conflict",
        "operator_import_unknown_name",
        "operator_import_index_set_conflict",
        "operator_recursive_body",
        "operator_body_expansion_too_deep",
        "metaparameter_unbound",
        "metaparameter_type_error",
        "metaparameter_name_conflict",
        "makearray_region_out_of_range",
    ] {
        assert!(seen_codes.contains(code), "code not exercised: {code}");
    }
}

// ---------------------------------------------------------------------------
// Unit-level behavior over generated files
// ---------------------------------------------------------------------------

fn model_json(extra_model_fields: &str, top_fields: &str) -> String {
    format!(
        r#"{{
  "esm": "2.0.0",
  "metadata": {{"name": "t"}},{top_fields}
  "models": {{
    "M": {{{extra_model_fields}
      "variables": {{"x": {{"type": "unknown", "units": "1", "default": 0.5}}}},
      "equations": [{{"lhs": {{"op": "D", "args": ["x"], "wrt": "t"}},
                     "rhs": {{"op": "-", "args": ["x"]}}}}]
    }}
  }}
}}"#
    )
}

fn load_in(dir: &Path, text: &str) -> Result<earthsci_ast::EsmFile, earthsci_ast::EsmError> {
    let options = LoadOptions {
        base_path: Some(dir.to_path_buf()),
        metaparameters: BTreeMap::new(),
    };
    load_string_with_options(text, &options)
}

fn load_err_code(dir: &Path, text: &str) -> String {
    let e = load_in(dir, text).expect_err("load must fail");
    e.to_string()
}

#[test]
fn unresolved_missing_and_unparsable_refs() {
    let dir = tempfile::TempDir::new().unwrap();
    let msg = load_err_code(
        dir.path(),
        &model_json(
            r#"
      "operator_imports": [{"ref": "./nope.esm"}],"#,
            "",
        ),
    );
    assert!(msg.contains("[operator_import_unresolved]"), "got: {msg}");

    std::fs::write(dir.path().join("junk.esm"), "{not json").unwrap();
    let msg = load_err_code(
        dir.path(),
        &model_json(
            r#"
      "operator_imports": [{"ref": "./junk.esm"}],"#,
            "",
        ),
    );
    assert!(msg.contains("[operator_import_unresolved]"), "got: {msg}");
}

#[test]
fn only_filters_visibility_not_internal_wiring() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("lib.esm"),
        serde_json::to_string(&json!({
            "esm": "2.0.0",
            "metadata": {"name": "lib"},
            "operators": {
                "t_inner": {"params": [], "body": 7},
                "t_keep": {"params": [], "body": {"op": "*", "args": [2,
                    {"op": "apply_operator", "args": [], "name": "t_inner", "bindings": {}}]}},
                "t_drop": {"params": [], "body": 9}
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Option B (esm-spec §9.7.2): `only` filters explicit visibility, but with
    // bodies no longer inlined the kept template's transitive body-reference
    // closure is CARRIED into the importer's registry (or the surviving
    // reference would dangle). Importing only `t_keep` also carries `t_inner`,
    // and `t_keep`'s body keeps its uninlined reference to it.
    let raw: Value = serde_json::from_str(&model_json(
        r#"
      "operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],"#,
        "",
    ))
    .unwrap();
    let resolved = resolve_template_machinery(&raw, dir.path(), &BTreeMap::new())
        .expect("resolve")
        .expect("machinery present");
    let tpl = &resolved["models"]["M"]["operators"];
    let names: Vec<&String> = tpl.as_object().unwrap().keys().collect();
    assert_eq!(names, vec!["t_inner", "t_keep"]);
    assert_eq!(
        tpl["t_keep"]["body"],
        json!({"op": "*", "args": [2,
            {"op": "apply_operator", "args": [], "name": "t_inner", "bindings": {}}]})
    );

    // Referencing a filtered-out name from an expression position fails.
    let msg = load_err_code(
        dir.path(),
        &model_json(
            r#"
      "operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],
      "operators": {"local_uses_drop": {"params": [],
        "body": {"op": "apply_operator", "args": [], "name": "t_drop", "bindings": {}}}},"#,
            "",
        ),
    );
    assert!(msg.contains("[operator_unknown_definition]"), "got: {msg}");
}

#[test]
fn diamond_with_conflicting_edge_bindings_is_rejected() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("grid.esm"),
        serde_json::to_string(&json!({
            "esm": "2.0.0",
            "metadata": {"name": "grid"},
            "metaparameters": {"NC": {"type": "integer"}},
            "index_sets": {"cells": {"kind": "interval", "size": "NC"}},
            "operators": {"nc": {"params": [], "body": "NC"}}
        }))
        .unwrap(),
    )
    .unwrap();

    let msg = load_err_code(
        dir.path(),
        &model_json(
            r#"
      "operator_imports": [
        {"ref": "./grid.esm", "bindings": {"NC": 4}},
        {"ref": "./grid.esm", "bindings": {"NC": 8}}],"#,
            "",
        ),
    );
    assert!(
        msg.contains("[operator_import_name_conflict]")
            || msg.contains("[operator_import_index_set_conflict]"),
        "got: {msg}"
    );

    // Equal instantiation on both edges dedups cleanly.
    let f = load_in(
        dir.path(),
        &model_json(
            r#"
      "operator_imports": [
        {"ref": "./grid.esm", "bindings": {"NC": 4}},
        {"ref": "./grid.esm", "bindings": {"NC": 4}}],"#,
            "",
        ),
    )
    .expect("equal diamond loads");
    assert_eq!(
        f.index_sets.as_ref().expect("index_sets")["cells"].size,
        Some(4)
    );
}

#[test]
fn edge_bindings_unknown_names_and_non_integer_values() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("lib.esm"),
        serde_json::to_string(&json!({
            "esm": "2.0.0",
            "metadata": {"name": "lib"},
            "metaparameters": {"N": {"type": "integer", "default": 8}},
            "operators": {"n": {"params": [], "body": "N"}}
        }))
        .unwrap(),
    )
    .unwrap();

    let msg = load_err_code(
        dir.path(),
        &model_json(
            r#"
      "operator_imports": [{"ref": "./lib.esm", "bindings": {"Q": 1}}],"#,
            "",
        ),
    );
    assert!(msg.contains("[operator_import_unknown_name]"), "got: {msg}");

    // A non-integer binding is rejected at the resolver level
    // (metaparameter_type_error); the schema also rejects it in the full
    // load_string() pipeline (TemplateImport.bindings is integer-typed).
    let raw: Value = serde_json::from_str(&model_json(
        r#"
      "operator_imports": [{"ref": "./lib.esm", "bindings": {"N": 2.5}}],"#,
        "",
    ))
    .unwrap();
    let e = resolve_template_machinery(&raw, dir.path(), &BTreeMap::new())
        .expect_err("non-integer binding");
    assert_eq!(e.code, "metaparameter_type_error");
}

#[test]
fn metaparameter_fold_ranges_regions_size_exact() {
    let dir = tempfile::TempDir::new().unwrap();
    let f = load_in(
        dir.path(),
        r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "fold"
              },
              "metaparameters": {
                "N": {
                  "type": "integer",
                  "default": 6
                }
              },
              "index_sets": {
                "cells": {
                  "kind": "interval",
                  "size": {
                    "op": "*",
                    "args": [
                      "N",
                      2
                    ]
                  }
                }
              },
              "models": {
                "M": {
                  "variables": {
                    "x": {
                      "type": "unknown",
                      "units": "1",
                      "default": 0.5
                    },
                    "agg": {
                      "type": "unknown",
                      "units": "1"
                    },
                    "ma": {
                      "type": "unknown",
                      "units": "1"
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "x"
                        ],
                        "wrt": "t"
                      },
                      "rhs": {
                        "op": "-",
                        "args": [
                          "x"
                        ]
                      }
                    },
                    {
                      "lhs": "agg",
                      "rhs": {
                        "op": "faq",
                        "output_idx": [
                          "i"
                        ],
                        "args": [
                          "x"
                        ],
                        "ranges": {
                          "i": [
                            1,
                            {
                              "op": "-",
                              "args": [
                                "N",
                                1
                              ]
                            }
                          ]
                        },
                        "expr": {
                          "op": "*",
                          "args": [
                            "x",
                            "i"
                          ]
                        }
                      }
                    },
                    {
                      "lhs": "ma",
                      "rhs": {
                        "op": "makearray",
                        "args": [],
                        "regions": [
                          [
                            [
                              {
                                "op": "/",
                                "args": [
                                  "N",
                                  2
                                ]
                              },
                              "N"
                            ]
                          ]
                        ],
                        "values": [
                          1.5
                        ]
                      }
                    }
                  ]
                }
              }
            }
            "#,
    )
    .expect("fold load");
    assert_eq!(
        f.index_sets.as_ref().expect("index_sets")["cells"].size,
        Some(12)
    );
    let m = &f.models.as_ref().expect("models")["M"];
    let defs = earthsci_ast::observed_definitions(m);
    let agg = serde_json::to_value(defs.get("agg").expect("agg equation")).unwrap();
    assert_eq!(agg["ranges"]["i"], json!([1, 5]));
    let ma = serde_json::to_value(defs.get("ma").expect("ma equation")).unwrap();
    assert_eq!(ma["regions"], json!([[[3, 6]]]));
}

#[test]
fn inexact_division_and_unbound_metaparameters_rejected() {
    let dir = tempfile::TempDir::new().unwrap();
    let msg = load_err_code(
        dir.path(),
        &model_json(
            "",
            r#"
  "metaparameters": {"NX": {"type": "integer", "default": 5}},
  "index_sets": {"half": {"kind": "interval", "size": {"op": "/", "args": ["NX", 2]}}},"#,
        ),
    );
    assert!(msg.contains("[metaparameter_type_error]"), "got: {msg}");

    let msg = load_err_code(
        dir.path(),
        &model_json(
            "",
            r#"
  "metaparameters": {"NX": {"type": "integer"}},"#,
        ),
    );
    assert!(msg.contains("[metaparameter_unbound]"), "got: {msg}");
}

#[test]
fn expression_position_substitution_never_folds() {
    let dir = tempfile::TempDir::new().unwrap();
    let f = load_in(
        dir.path(),
        r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "subst"
              },
              "metaparameters": {
                "N": {
                  "type": "integer",
                  "default": 144
                }
              },
              "models": {
                "M": {
                  "variables": {
                    "x": {
                      "type": "unknown",
                      "units": "1",
                      "default": 0.5
                    },
                    "dlon": {
                      "type": "unknown",
                      "units": "1"
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "x"
                        ],
                        "wrt": "t"
                      },
                      "rhs": {
                        "op": "-",
                        "args": [
                          "x"
                        ]
                      }
                    },
                    {
                      "lhs": "dlon",
                      "rhs": {
                        "op": "/",
                        "args": [
                          360,
                          "N"
                        ]
                      }
                    }
                  ]
                }
              }
            }
            "#,
    )
    .expect("subst load");
    let dlon = earthsci_ast::observed_definitions(&f.models.as_ref().expect("models")["M"])
        .remove("dlon")
        .expect("dlon defining equation");
    assert_eq!(
        serde_json::to_value(&dlon).unwrap(),
        json!({"op": "/", "args": [360, 144]})
    );
}

fn chain_doc(n: usize) -> Value {
    let mut tpl = serde_json::Map::new();
    for i in 1..=n {
        let name = format!("c_{i:02}");
        let decl = if i == n {
            json!({"params": [], "body": 1})
        } else {
            json!({"params": [], "body": {
                "op": "apply_operator", "args": [],
                "name": format!("c_{:02}", i + 1), "bindings": {}}})
        };
        tpl.insert(name, decl);
    }
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "chain"},
        "models": {"M": {
            "operators": Value::Object(tpl),
            "variables": {"x": {"type": "unknown", "default": 0.5}},
            "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                           "rhs": {"op": "-", "args": ["x"]}}]
        }}
    })
}

#[test]
fn body_composition_inlines_and_depth_bound_is_exact() {
    // A 3-deep local chain inlines through the §9.6.3 fixpoint untouched.
    let mut doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "chain3"},
        "models": {"M": {
            "operators": {
                "c1": {"params": [], "body": {"op": "+", "args": [1,
                    {"op": "apply_operator", "args": [], "name": "c2", "bindings": {}}]}},
                "c2": {"params": [], "body": {"op": "+", "args": [2,
                    {"op": "apply_operator", "args": [], "name": "c3", "bindings": {}}]}},
                "c3": {"params": [], "body": 3}
            },
            "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5},
                          "y": {"type": "unknown", "units": "1"}},
            "equations": [
                {"lhs": "y", "rhs": {"op": "apply_operator",
                                               "args": [], "name": "c1", "bindings": {}}},{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                           "rhs": {"op": "-", "args": ["x"]}}]
        }}
    });
    // Option B: the c1 reference survives load (pure evaluable-core chain, no
    // rewrite-target op); `expand` reproduces the fully-inlined image.
    lower_expression_templates(&mut doc).expect("lower");
    expand(&mut doc).expect("expand");
    assert_eq!(
        *earthsci_ast::observed_definition_json(&doc["models"]["M"], "y")
            .expect("y defining equation"),
        json!({"op": "+", "args": [1, {"op": "+", "args": [2, 3]}]})
    );

    // Exactly MAX_TEMPLATE_EXPANSION_DEPTH templates chain: accepted; one
    // more: operator_body_expansion_too_deep (the shared generated fixture
    // pins the reject side; this pins the boundary).
    let mut ok = chain_doc(MAX_TEMPLATE_EXPANSION_DEPTH);
    lower_expression_templates(&mut ok).expect("64-template chain accepted");
    let mut too_deep = chain_doc(MAX_TEMPLATE_EXPANSION_DEPTH + 1);
    let e = lower_expression_templates(&mut too_deep).expect_err("65-template chain rejected");
    assert_eq!(e.code, "operator_body_expansion_too_deep");

    // A body may not reference a `match` rule by name.
    let mut match_ref: Value = serde_json::from_str(&model_json(
        r#"
      "operators": {
        "rule": {"params": ["f"], "match": {"op": "lowerme", "args": ["f"]},
                 "body": {"op": "*", "args": [2, "f"]}},
        "uses_rule": {"params": [], "body": {"op": "apply_operator",
                      "args": [], "name": "rule", "bindings": {"f": 1}}}
      },"#,
        "",
    ))
    .unwrap();
    let e = lower_expression_templates(&mut match_ref).expect_err("match rule not invocable");
    assert_eq!(e.code, "operator_unknown_definition");

    // A `match` pattern may not contain apply nodes.
    let mut match_with_apply: Value = serde_json::from_str(&model_json(
        r#"
      "operators": {
        "frag": {"params": [], "body": 1},
        "rule": {"params": ["f"],
                 "match": {"op": "lowerme", "args": [{"op": "apply_operator",
                           "args": [], "name": "frag", "bindings": {}}]},
                 "body": {"op": "*", "args": [2, "f"]}}
      },"#,
        "",
    ))
    .unwrap();
    let e = lower_expression_templates(&mut match_with_apply).expect_err("apply in match pattern");
    assert_eq!(e.code, "operator_invalid_definition");
}

#[test]
fn version_gate_flags_every_9_7_construct() {
    for snippet in [
        r#""metaparameters": {"N": {"type": "integer"}},"#,
        r#""operators": {"t": {"params": [], "body": 1}},"#,
        r#""reaction_systems": {"R": {"subsystems": {"S": {"operator_imports": []}}}},"#,
    ] {
        // A genuinely pre-0.8.0 version string: this drives the GATE FUNCTION
        // directly, which is the only way left to reach it. A document this old
        // never survives `load_string()` under esm 1.0.0 — the major-version gate
        // refuses it first — which is why the fixture for
        // `operator_import_version_too_old` was retired as unreachable.
        let doc: Value = serde_json::from_str(&format!(
            r#"{{"esm": "0.7.0", "metadata": {{"name": "old"}},{snippet}
             "models": {{"M": {{"variables": {{"x": {{"type": "unknown", "default": 0.5}}}},
                              "equations": []}}}}}}"#
        ))
        .unwrap();
        let e = reject_template_imports_pre_v08(&doc).expect_err("pre-0.8.0 gate");
        assert_eq!(e.code, "operator_import_version_too_old");
    }
    // 0.8.0 files pass the gate.
    let ok: Value = serde_json::from_str(
        r#"{"esm": "2.0.0", "metadata": {"name": "new"},
            "metaparameters": {"N": {"type": "integer", "default": 1}},
            "operators": {"t": {"params": [], "body": 1}}}"#,
    )
    .unwrap();
    reject_template_imports_pre_v08(&ok).expect("0.8.0 passes");
}

/// A top-level `expression_templates` block makes the document a
/// template-library file, which declares none of these keys (esm-spec §9.7.1).
/// Rules are component-local (§9.6.3 constraint 4), so beside a component the
/// block would be visible to nothing; loading refuses it instead.
#[test]
fn root_templates_beside_component_payload_rejected() {
    let head = r#"{"esm": "2.0.0", "metadata": {"name": "impure"}, "operators": {"double": {"params": ["a"], "body": {"op": "*", "args": [2, "a"]}}}, "#;
    for (key, snippet) in [
        (
            "models",
            r#""models": {"M": {"variables": {"x": {"type": "unknown", "default": 1.0}}, "equations": []}}"#,
        ),
        (
            "reaction_systems",
            r#""reaction_systems": {"R": {"species": {}, "reactions": []}}"#,
        ),
        ("data_sources", r#""data_sources": {}"#),
        ("coupling", r#""coupling": []"#),
        ("domain", r#""domain": {"temporal": {}}"#),
    ] {
        let e = load_string(&format!("{head}{snippet}}}"))
            .expect_err(&format!("{key}: must fail to load"));
        let msg = e.to_string();
        assert!(
            msg.contains("[operator_library_illegal_payload]"),
            "{key}: expected code [operator_library_illegal_payload], got: {msg}"
        );
    }
}

/// §9.7.10 "The shared operation" defines a mount-edge injection as extending
/// the target's effective template scope "**as if the target had added those
/// entries to the *end* of its own `expression_template_imports`**". A
/// component's own imports lower a rewrite-target inside a component it mounts
/// as a `subsystems.<k>` — §4.7 resolves a `{ref}` "before validation or any
/// other processing", so the mounted content is part of the document the
/// §9.6.3 fixpoint walks. The injection therefore MUST reach it too, or the
/// two halves of one normative sentence disagree.
///
/// They did: the edge consumed the injected library at the mount and resolved
/// the leaf's own nested `{ref}`s only afterwards, so a rewrite-target one
/// level down escaped every rule and reached evaluation as `unlowered_operator`
/// — unlowerable from any mount edge, by any spelling (issue #311). The three
/// fixtures here are the same leaf under the three injection sites, and the
/// control pins the equivalence rather than the implementation: if the
/// self-import case ever stops lowering the grandchild, THAT is the bug, and
/// the two mount cases should follow it.
#[test]
fn mount_edge_injection_reaches_the_leafs_own_nested_subsystem() {
    let dir = common::repo_root().join("tests/fixtures/mount_edge_injection_nested");

    // The rewrite target lives in the grandchild; lowering it yields `x_in`,
    // whose default is 3.0. A surviving `{"op": "input_x"}` anywhere in the
    // resolved document is the defect.
    let unlowered = |f: &earthsci_ast::EsmFile, what: &str| {
        let v = serde_json::to_value(f).expect("serialize resolved document");
        assert!(
            !v.to_string().contains("input_x"),
            "{what}: the rewrite-target operator survived resolution"
        );
    };

    // Control: the leaf declares the library itself. This is what §9.7.10's
    // equivalence is stated against.
    let f = load_path(dir.join("nested_self_import.esm"))
        .expect("a component's own import must lower its subsystem's rewrite target");
    unlowered(&f, "self-import control");

    // Form A at the top-level `models.<k>` mount.
    let f = load_path(dir.join("nested_model_mount.esm"))
        .expect("a models.<k> mount-edge injection must reach the leaf's nested subsystem");
    unlowered(&f, "models.<k> mount edge");

    // The same at the `subsystems.<k>` mount — §4.7 "a binding MUST NOT make
    // them differ", so this is a differential test of the two forms, not a
    // second copy of the first.
    let f = load_path(dir.join("nested_subsystem_mount.esm"))
        .expect("a subsystems.<k> mount-edge injection must reach the leaf's nested subsystem");
    unlowered(&f, "subsystems.<k> mount edge");

    // TWO mounts below the edge. The reordering is recursive — every edge
    // resolves its own nested mounts before its own fixpoint — so an injection
    // reaches the whole subtree the edge mounts, not just its first level.
    // Without this the fix would read as a one-level special case.
    let f = load_path(dir.join("nested_depth2_mount.esm"))
        .expect("a mount-edge injection must reach a rewrite target two mounts down");
    unlowered(&f, "two levels below the mount edge");
}
