//! Mount-edge index-set renaming (esm-spec §4.7 "Mount-edge index-set
//! renaming") — the fix for EarthSciML/EarthSciAST#198 item 4.
//!
//! `index_sets` is a DOCUMENT-scoped registry, so a document that mounts a
//! 59-layer atmospheric column and a 4-layer soil column — both of which spell
//! their axis `lev`, because both come from the same one-dimensional column
//! family at different lengths — hits the §4.7 deep-equal-or-error merge and
//! fails with
//! `subsystem_index_set_conflict`. That scoping is load-bearing (`shape`,
//! `{"from"}`, `from_faq`, §11.2 dimensionality, §9.6.1 `where` constraints and
//! §2.1 `coordinates` all resolve against the one registry), so the fix is not
//! to re-scope it but to let the ASSEMBLER say "this mount's `lev` is not that
//! mount's `lev`" at the edge.
//!
//! These pin two things: the rename rewrites the mounted component transitively
//! (registry key, variable `shape`, aggregate `{"from"}` range) so both axes
//! reach the merged registry at their own sizes, and a key that names no axis of
//! the RESOLVED mounted document is a loud
//! `subsystem_index_set_rename_unknown_name` rather than a silent no-op. Two
//! more checks are pinned only in the Python binding, which is the only one that
//! builds the variants inline: that the SAME pair still collides without the
//! field, and that two rename keys onto one target is
//! `operator_import_rename_collision`.

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;

use earthsci_ast::load_path;

use crate::common;

fn fixture(rel: &str) -> PathBuf {
    common::repo_tests_dir().join(rel)
}

/// The shared fixture: `Host` mounts both columns, renaming the soil axis.
/// Both axes must reach the merged registry at their own sizes.
#[test]
fn mount_rename_lets_two_columns_with_one_axis_name_coexist() {
    let path = fixture("valid/mount_rename_two_columns.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    let sets = value
        .get("index_sets")
        .and_then(|v| v.as_object())
        .expect("the merged registry survives the mount");

    assert_eq!(
        sets.get("lev")
            .and_then(|s| s.get("size"))
            .and_then(|s| s.as_i64()),
        Some(59),
        "the un-renamed atmospheric mount keeps `lev` at its own size: {sets:?}"
    );
    assert_eq!(
        sets.get("soil_lev")
            .and_then(|s| s.get("size"))
            .and_then(|s| s.as_i64()),
        Some(4),
        "the renamed soil mount lands as `soil_lev`: {sets:?}"
    );
}

/// Every `shape` list in a rendered document, paired with the variable name it
/// hangs off, so the assertion below does not depend on where this binding
/// stores a mounted component (Rust namespaces the mount into the parent model
/// rather than keeping a `subsystems` map on the typed `EsmFile`).
fn shapes_by_variable(value: &serde_json::Value, out: &mut Vec<(String, Vec<String>)>) {
    match value {
        serde_json::Value::Object(obj) => {
            for (name, decl) in obj {
                if let Some(shape) = decl.get("shape").and_then(|s| s.as_array()) {
                    let axes: Vec<String> = shape
                        .iter()
                        .filter_map(|e| e.as_str().map(String::from))
                        .collect();
                    if !axes.is_empty() {
                        out.push((name.clone(), axes));
                    }
                }
                shapes_by_variable(decl, out);
            }
        }
        serde_json::Value::Array(arr) => {
            for v in arr {
                shapes_by_variable(v, out);
            }
        }
        _ => {}
    }
}

/// Transitivity (esm-spec §4.7): the rename rewrites the mounted component's
/// own references, not just the registry key — a `shape` list that still said
/// `lev` would resolve against the 59-layer axis and allocate 59 soil layers.
#[test]
fn mount_rename_rewrites_shape_and_range_inside_the_mounted_component() {
    let path = fixture("valid/mount_rename_two_columns.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");

    let mut shapes = Vec::new();
    shapes_by_variable(&value, &mut shapes);

    let soil = shapes
        .iter()
        .find(|(name, _)| name.ends_with("Tsoil"))
        .unwrap_or_else(|| panic!("the soil unknown survives the mount: {shapes:?}"));
    assert_eq!(
        soil.1,
        vec!["soil_lev".to_string()],
        "the renamed soil axis reaches the mounted component's shape: {shapes:?}"
    );

    let atm = shapes
        .iter()
        .find(|(name, _)| name.ends_with('T') && !name.ends_with("Tsoil"))
        .unwrap_or_else(|| panic!("the atmospheric unknown survives the mount: {shapes:?}"));
    assert_eq!(
        atm.1,
        vec!["lev".to_string()],
        "the un-renamed atmospheric mount is untouched: {shapes:?}"
    );

    // The soil aggregate's `{"from"}` range follows the axis too, so the
    // renamed axis appears at least twice outside the registry.
    let rendered = value.to_string();
    assert!(
        rendered.matches("soil_lev").count() >= 3,
        "registry key + shape + range all spell the renamed axis: {rendered}"
    );
}

/// A rename key that names nothing the RESOLVED mounted document declares is a
/// typo, and renames never invent names (the §9.7.7 rule at a mount edge).
#[test]
fn mount_rename_unknown_index_set_is_a_loud_load_error() {
    let path = fixture("invalid/template_imports/mount_rename_unknown_index_set.esm");
    let err = load_path(&path).expect_err("a misspelled rename key must not load");
    let text = format!("{err}");
    assert!(
        text.contains("subsystem_index_set_rename_unknown_name") || text.contains("celsl"),
        "the diagnostic names the offending key: {text}"
    );
}

/// esm-spec §4.7 "Where it applies": `index_set_rename` is normative at BOTH
/// mount forms, with the same meaning and the same pipeline — "a binding MUST
/// NOT make the two forms differ". Rust used to refuse the field at a top-level
/// `models.<k>` `{ref}` with `subsystem_index_set_rename_unsupported_mount_form`,
/// because that form was a raw pre-pass with no resolved mounted document to
/// rename. The form now runs the §4.7 edge pipeline, so the rename applies: the
/// spec says the refusal "closes when that gap does".
#[test]
fn index_set_rename_applies_at_a_toplevel_model_ref_mount() {
    let dir =
        std::env::temp_dir().join(format!("esm_mount_rename_toplevel_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    std::fs::write(
        dir.join("leaf.esm"),
        r#"{"esm": "2.0.0","metadata":{"name":"leaf"},
            "index_sets":{"ax":{"kind":"interval","size":3}},
            "models":{"Leaf":{
              "variables":{"u":{"type":"unknown","units":"1","shape":["ax"],"default":1.0}},
              "equations":[{"lhs":{"op":"D","args":["u"],"wrt":"t"},
                            "rhs":{"op":"*","args":[-1.0,"u"]}}]}}}"#,
    )
    .expect("write leaf");
    std::fs::write(
        dir.join("host.esm"),
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "models":{"L":{"ref":"./leaf.esm","index_set_rename":{"ax":"renamed_ax"}}}}"#,
    )
    .expect("write host");

    let f = load_path(dir.join("host.esm")).expect("a top-level model ref applies the rename");
    let isets = f.index_sets.as_ref().expect("index_sets");
    assert!(
        isets.contains_key("renamed_ax") && !isets.contains_key("ax"),
        "the leaf's axis must merge under its POST-rename name: {isets:?}"
    );
    assert_eq!(isets["renamed_ax"].size, Some(3));
    // §4.7 transitivity: the rename rewrites every occurrence, not only the
    // registry key — the mounted component's `shape` entries included.
    let models = f.models.as_ref().expect("models");
    assert_eq!(
        models["L"].variables["u"].shape.as_deref(),
        Some(&["renamed_ax".to_string()][..]),
        "a mounted ModelVariable's shape must follow the rename"
    );

    // A key that the resolved mounted document does not declare is still
    // `subsystem_index_set_rename_unknown_name` — renames never invent names.
    std::fs::write(
        dir.join("host_bad.esm"),
        r#"{"esm": "2.0.0","metadata":{"name":"host_bad"},
            "models":{"L":{"ref":"./leaf.esm","index_set_rename":{"nope":"renamed_ax"}}}}"#,
    )
    .expect("write host_bad");
    let err = load_path(dir.join("host_bad.esm")).expect_err("unknown rename key must be refused");
    assert!(
        err.to_string()
            .contains("subsystem_index_set_rename_unknown_name"),
        "got: {err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The shared top-level-form fixtures, driven by all five bindings.
///
/// esm-spec §4.7 "Two mount forms, one mechanism": this pair is the
/// `mount_rename_two_columns` assembly written at the top-level `models.<k>`
/// attachment point. A binding that applies the field at one form and ignores it
/// at the other passes the `subsystems.<k>` fixtures above and fails these.
#[test]
fn the_shared_toplevel_form_fixtures() {
    let path = fixture("valid/mount_rename_two_columns_toplevel.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    let sets = value.get("index_sets").expect("merged registry");
    assert_eq!(sets["lev"]["size"], 59, "the un-renamed atmospheric mount");
    assert_eq!(sets["soil_lev"]["size"], 4, "the renamed soil mount");

    // Each component lands as a TOP-LEVEL system under its mount key, which is
    // what makes a `Soil.Tsoil` coupling endpoint resolve with no rewriting.
    let models = file.models.as_ref().expect("models");
    assert_eq!(
        models["Soil"].variables["Tsoil"].shape.as_deref(),
        Some(&["soil_lev".to_string()][..]),
    );
    assert_eq!(
        models["Atm"].variables["T"].shape.as_deref(),
        Some(&["lev".to_string()][..]),
    );

    let bad = fixture("invalid/template_imports/mount_rename_unknown_index_set_toplevel.esm");
    let err = load_path(&bad).expect_err("a misspelled rename key must not load");
    let text = format!("{err}");
    assert!(
        text.contains("subsystem_index_set_rename_unknown_name") && text.contains("celsl"),
        "the diagnostic names the code and the offending key: {text}"
    );
    assert!(
        text.contains("top-level model ref"),
        "the diagnostic names the mount form: {text}"
    );
}

/// An assembly mounted by another assembly, at both attachment points.
///
/// esm-spec §4.7 "Two mount forms, one mechanism": the top-level form lands its
/// component as a TOP-LEVEL system, which is exactly what the form mounts — so
/// it has to compose with itself, and which attachment point mounted a file
/// cannot change what that file IS. Rust already composed at both forms; these
/// pin it so the shared fixtures cannot drift away from the binding that
/// defines the answer.
#[test]
fn a_mounted_assembly_resolves_through_at_either_form() {
    let path = fixture("valid/mount_chain_outer.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let models = file.models.as_ref().expect("models");
    assert_eq!(
        models["Deep"].variables["Tsoil"].shape.as_deref(),
        Some(&["soil_lev".to_string()][..]),
        "the inner mount must resolve through, not land as a bare edge"
    );
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    let sets = value.get("index_sets").expect("merged registry");
    // The axis name the INNER edge chose reaches the OUTER document's registry.
    assert_eq!(sets["soil_lev"]["size"], 4);
    assert!(
        sets.get("lev").is_none(),
        "the pre-rename axis must not survive: {sets}"
    );

    let path = fixture("valid/mount_chain_via_subsystem.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    let deep = &value["models"]["Host"]["subsystems"]["Deep"];
    assert!(
        deep.get("ref").is_none(),
        "a bare mount edge was spliced in as the component: {deep}"
    );
    assert_eq!(deep["variables"]["Tsoil"]["shape"][0], "soil_lev");
    assert_eq!(value["index_sets"]["soil_lev"]["size"], 4);
}

/// esm-spec §4.7: "Renaming is **per edge**: step 2 covers what THIS referenced
/// document declares and imports, and an axis reaching the registry through a
/// mount *nested inside* the referenced document is renamed (or not) at that
/// nested edge, by its own `index_set_rename`."
///
/// This binding resolves the leaf's own nested `{ref}`s BEFORE the edge's
/// injection and the §9.6.3 fixpoint (issue #311, so an injected rule reaches a
/// rewrite-target in the leaf's own subtree). That puts the nested
/// contribution in `index_sets` by the time `index_set_rename` runs, where the
/// four other bindings — which still resolve nested refs after the rename —
/// cannot see it. Holding it out of this edge's vocabulary is what keeps the
/// five agreeing: without it, Rust silently renamed an axis the edge has no
/// standing to name, while Julia, Python, TypeScript and Go all refused the
/// same document.
///
/// Measured 2026-09-13 on both fixtures below: Julia, Python, TypeScript and Go
/// all raise `subsystem_index_set_rename_unknown_name` with this same message.
#[test]
fn a_mount_edge_rename_cannot_name_an_axis_a_nested_mount_contributed() {
    for (rel, noun) in [
        (
            "fixtures/mount_edge_rename_nested_scope/rename_scope_nested_only_axis.esm",
            "subsystem ref",
        ),
        (
            "fixtures/mount_edge_rename_nested_scope/rename_scope_nested_only_axis_toplevel.esm",
            "top-level model ref",
        ),
    ] {
        let path = fixture(rel);
        let err = load_path(&path).expect_err(
            "`lev` is declared only by the leaf's own nested mount, so this edge cannot rename it",
        );
        let msg = err.to_string();
        assert!(
            msg.contains("subsystem_index_set_rename_unknown_name"),
            "{rel}: expected subsystem_index_set_rename_unknown_name, got: {msg}"
        );
        assert!(
            msg.contains(noun) && msg.contains("index set 'lev'"),
            "{rel}: the diagnostic must name this edge and the axis: {msg}"
        );
    }
}

/// The same edge, one level in: mounting the GRANDCHILD directly does rename
/// `lev`, because there it is what the referenced document itself declares.
/// This is the other half of the per-edge rule — the exclusion above must not
/// turn into "a nested axis can never be renamed".
#[test]
fn the_nested_edge_itself_may_rename_the_axis_it_contributes() {
    let path = fixture("fixtures/mount_edge_rename_nested_scope/rename_scope_grandchild.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    assert_eq!(value["index_sets"]["lev"]["size"], 4);
}

/// The OTHER end of the per-edge rule from
/// `a_mount_edge_rename_cannot_name_an_axis_a_nested_mount_contributed`, and
/// the one a future reader is most likely to collapse into it.
///
/// That test says an edge may NOT rename an axis only a nested mount
/// contributes. This one says an edge MUST rename an axis the referenced
/// document declares ITSELF, even where a component it mounts declares a
/// deep-equal one of the same name — because §4.7's deep-equal merge has
/// already made those ONE axis, so a rename that reached only half of it would
/// leave the mounted document referring to a name its own registry no longer
/// holds.
///
/// The observable difference is the registry: `{soil_lev}` alone, with the
/// nested component's `shape` re-pointed, NOT `{lev, soil_lev}` with the nested
/// component still on `lev`. Measured 2026-09-13: Rust, Go and TypeScript all
/// produce the former at both mount forms.
#[test]
fn a_mount_edge_rename_reaches_an_axis_the_leaf_shares_with_its_own_nested_mount() {
    for rel in [
        "fixtures/mount_edge_rename_nested_scope/rename_scope_shared_axis.esm",
        "fixtures/mount_edge_rename_nested_scope/rename_scope_shared_axis_toplevel.esm",
    ] {
        let path = fixture(rel);
        let file =
            load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
        let value = serde_json::to_value(&file).expect("document renders as JSON");
        let sets = value
            .get("index_sets")
            .and_then(|v| v.as_object())
            .unwrap_or_else(|| panic!("{rel}: the merged registry survives the mount"));
        assert_eq!(
            sets.keys().collect::<Vec<_>>(),
            vec!["soil_lev"],
            "{rel}: the shared axis must arrive ONCE, under the post-rename name: {sets:?}"
        );
        assert_eq!(sets["soil_lev"]["size"], 4, "{rel}");
        let text = value.to_string();
        assert!(
            !text.contains("\"lev\""),
            "{rel}: a reference to the pre-rename name survived somewhere in the mounted subtree"
        );
    }
}

/// esm-spec §4.7 "Which environment it folds against": a merge folds against
/// the closed metaparameter environment of whatever registry it lands in.
///
/// The fixture makes the two candidate environments disagree on purpose. The
/// grandchild sizes an axis `"n_lev"` and carries no §9.7 machinery, so the
/// name survives its own load unfolded; the leaf declares `n_lev: 4` and mounts
/// it; the assembly declares an unrelated `n_lev: 9` and mounts the leaf. The
/// axis lands in the LEAF's registry, so the leaf's close is the one that
/// speaks and the answer is 4. Folding against the assembly's environment
/// instead gives 9 — an unrelated same-named metaparameter one level up
/// silently resizing an axis the leaf owns, which is exactly what Go and
/// TypeScript did before this rule was settled (both measured at 9).
#[test]
fn a_merge_folds_against_the_environment_of_the_registry_it_lands_in() {
    let path = fixture("fixtures/mount_merge_fold_env/fold_env_root.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    assert_eq!(
        value["index_sets"]["prof"]["size"], 4,
        "the contributed axis must fold against the LEAF's n_lev (4), never the assembly's (9): {}",
        value["index_sets"]
    );

    // And "the leaf's closed environment" means CLOSED: an explicit edge
    // binding closes the referenced document and wins over its own default
    // (§9.7.6 site 3), so the same axis is 7 when the edge binds 7. An axis the
    // leaf declares ITSELF already folds to 7 through that close, so answering
    // 4 here would make one resolved document disagree with itself.
    let path = fixture("fixtures/mount_merge_fold_env/fold_env_bound_root.esm");
    let file = load_path(&path).unwrap_or_else(|e| panic!("{} does not load: {e}", path.display()));
    let value = serde_json::to_value(&file).expect("document renders as JSON");
    assert_eq!(
        value["index_sets"]["prof"]["size"], 7,
        "an edge binding closes the leaf, so the contributed axis folds to 7: {}",
        value["index_sets"]
    );
}

/// esm-spec §4.7 "Two mount forms, one mechanism": this binding mounts a
/// top-level `reaction_systems.<k>` `{ref}`, splicing the leaf's reaction
/// system in under the key, as all five bindings now do.
/// The shared contract for the form is `tests/conformance/toplevel_reaction_system_ref/`.
#[test]
fn a_toplevel_reaction_system_ref_is_mounted() {
    let path = fixture("fixtures/mount_form_unsupported/toplevel_reaction_system_ref.esm");
    let file = load_path(&path)
        .unwrap_or_else(|e| panic!("a top-level reaction_systems.<k> {{ref}} must mount: {e}"));
    let rs = file
        .reaction_systems
        .as_ref()
        .and_then(|m| m.get("Chem"))
        .expect("the mounted reaction system lands under its key");
    let mut species: Vec<&str> = rs.species.keys().map(String::as_str).collect();
    species.sort_unstable();
    assert_eq!(species, ["A", "B"]);
    assert_eq!(rs.reactions.len(), 1);
}

/// The refusal of `tests/fixtures/mount_nested_axis_messages/<name>`.
fn nested_axis_refusal(dir: &std::path::Path, name: &str) -> String {
    load_path(dir.join(name))
        .expect_err("the document does not load")
        .to_string()
}

/// A copy of the shared fixtures a test may edit.
fn nested_axis_fixtures(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("esm_nested_axis_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    for entry in std::fs::read_dir(fixture("fixtures/mount_nested_axis_messages")).expect("dir") {
        let path = entry.expect("entry").path();
        std::fs::copy(&path, dir.join(path.file_name().expect("name"))).expect("copy");
    }
    dir.canonicalize().expect("scratch dir exists")
}

/// Write the edge a diagnostic suggests into the file it names; returns both.
fn follow_nested_axis_advice(message: &str) -> (PathBuf, serde_json::Value) {
    fn put(node: &mut serde_json::Value, edge: &serde_json::Value) {
        match node {
            serde_json::Value::Object(o) if o.get("ref") == Some(&edge["ref"]) => {
                o.insert("index_set_rename".into(), edge["index_set_rename"].clone());
            }
            serde_json::Value::Object(o) => o.values_mut().for_each(|v| put(v, edge)),
            _ => {}
        }
    }
    let (_, rest) = message
        .split_once("nested mount's edge, in ")
        .expect(message);
    let (file, rest) = rest.split_once(", not at the outer edge: ").expect(message);
    let edge = rest.split_once("}}").expect(message).0.to_string() + "}}";
    let edge: serde_json::Value = serde_json::from_str(&edge).expect("the edge is JSON");
    let text = std::fs::read_to_string(file).expect("the named file exists");
    let mut doc: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    put(&mut doc, &edge);
    std::fs::write(file, doc.to_string()).expect("write");
    (PathBuf::from(file), edge)
}

/// Issue #1230: a `subsystem_index_set_conflict` over an axis that only a nested
/// mount contributes points to that mount's edge, the one place a rename is
/// accepted, and following it makes the document load.
#[test]
fn a_conflict_over_a_nested_axis_points_to_the_edge_that_can_rename_it() {
    for (root, through, holder, to) in [
        ("conflict_nested.esm", "./sub.esm", "sub.esm", "src_cells_2"),
        (
            "conflict_nested_subsystem.esm",
            "./sub.esm",
            "sub.esm",
            "src_cells_2",
        ),
        (
            "conflict_nested_twice.esm",
            "./mid.esm",
            "sub.esm",
            "src_cells_2",
        ),
        (
            "conflict_nested_renamed.esm",
            "./sub_cells.esm",
            "sub_cells.esm",
            "cells_2",
        ),
    ] {
        let dir = nested_axis_fixtures(root);
        let message = nested_axis_refusal(&dir, root);
        assert!(
            message.contains("[subsystem_index_set_conflict]")
                && message.contains(&format!("from subsystem ref '{through}'")),
            "{root}: {message}"
        );
        let (file, edge) = follow_nested_axis_advice(&message);
        assert_eq!(file, dir.join(holder), "{root}: {message}");
        assert_eq!(
            edge,
            serde_json::json!({"ref": "./leaf.esm", "index_set_rename": {"src_cells": to}}),
            "{root}"
        );
        let loaded = load_path(dir.join(root)).unwrap_or_else(|e| panic!("{root}: {e}"));
        assert_eq!(loaded.index_sets.expect("index_sets")[to].size, Some(77));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// An axis the mounted document declares itself is still renamed on this edge.
#[test]
fn a_conflict_over_an_own_axis_suggests_this_edge() {
    let message = nested_axis_refusal(
        &fixture("fixtures/mount_nested_axis_messages"),
        "conflict_direct.esm",
    );
    assert!(
        message.ends_with(
            r#", e.g. {"ref": "./leaf.esm", "index_set_rename": {"src_cells": "src_cells_2"}}."#
        ),
        "{message}"
    );
}

/// Issue #1230: naming a nested mount's axis on the outer edge says where the
/// axis comes from, and the edge it shows is the one to write there.
#[test]
fn renaming_a_nested_axis_on_the_outer_edge_points_to_the_nested_edge() {
    let dir = nested_axis_fixtures("rename");
    let message = nested_axis_refusal(&dir, "rename_nested.esm");
    assert!(
        message.contains("[subsystem_index_set_rename_unknown_name]"),
        "{message}"
    );
    let (file, edge) = follow_nested_axis_advice(&message);
    assert_eq!(file, dir.join("sub.esm"));
    assert_eq!(
        edge,
        serde_json::json!({"ref": "./leaf.esm", "index_set_rename": {"src_cells": "src_cells_leaf"}})
    );
    // The same document without the outer rename.
    let loaded = load_path(dir.join("conflict_nested.esm")).expect("the advice works");
    assert_eq!(
        loaded.index_sets.expect("index_sets")["src_cells_leaf"].size,
        Some(77)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shared_nested_axis_requires_both_renames() {
    let root = "conflict_shared.esm";
    let dir = nested_axis_fixtures(root);
    let message = nested_axis_refusal(&dir, root);
    for line in message
        .lines()
        .filter(|line| line.contains("nested mount's edge"))
    {
        follow_nested_axis_advice(line);
    }
    let loaded = load_path(dir.join(root)).expect("the advice works");
    assert_eq!(loaded.index_sets.unwrap()["cells_2"].size, Some(77));
    let _ = std::fs::remove_dir_all(&dir);
}
