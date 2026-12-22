//! The §4.7 edge pipeline at a top-level `models.<k>` `{ref}` mount.
//!
//! "Two mount forms, one mechanism" (esm-spec §4.7) forbids a binding from
//! making the two attachment points differ, and the "Edge pipeline (normative)"
//! paragraph fixes the order: (1) the referenced document resolves in its OWN
//! scope — this edge's `bindings` and §9.7.10 injection, its metaparameter
//! close and fold, the §9.6.3 fixpoint; (2) `index_set_rename` applies to that
//! resolved document; (3) the renamed `index_sets` merge into the mounting
//! registry, deep-equal-or-`subsystem_index_set_conflict`.
//!
//! Rust used to inline this form with a raw pre-pass that deferred all of §9.7
//! to the root, so step (1) never ran and step (3) skipped every axis whose
//! `size` was still a metaparameter expression. These tests pin the closed gap
//! AND the behaviour that must not change with it: the conflict still fires,
//! and the documents that redeclare everything today keep loading unchanged.

use earthsci_ast::{load_path, load_path_with_options};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("esm_toplevel_mount_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap_or_else(|e| panic!("write {name}: {e}"));
    p
}

/// A leaf whose single axis is sized by the leaf's OWN metaparameter. The rest
/// of the file is the minimum that makes it a loadable component.
const SELF_CONTAINED_LEAF: &str = r#"{
  "esm": "2.0.0",
  "metadata": {"name": "leaf"},
  "metaparameters": {"NLEV": {"type": "integer", "default": 4}},
  "index_sets": {"lev": {"kind": "interval", "size": "NLEV"}},
  "models": {"Column": {
    "variables": {"u": {"type":"unknown","units":"1","shape":["lev"],"default":1.0}},
    "equations": [{"lhs": {"op":"D","args":["u"],"wrt":"t"},
                   "rhs": {"op":"*","args":[-1.0,"u"]}}]}}}"#;

/// Step (1) + (3): §9.7.5's promise, "the importing model's variables may be
/// shaped over the mesh file's axes WITHOUT redeclaring them, the mesh file
/// stays the source of truth for its own sizes". The importer declares no
/// `index_sets` at all and the leaf's axis arrives folded to the LEAF's own
/// default, not skipped and not resolved in the root's scope.
#[test]
fn leaf_metaparameter_sized_axis_folds_at_the_edge_and_merges() {
    let dir = scratch("fold");
    write(&dir, "leaf.esm", SELF_CONTAINED_LEAF);
    let host = write(
        &dir,
        "host.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );

    let f = load_path(&host).expect("the importer must not have to redeclare the leaf's axis");
    let isets = f.index_sets.as_ref().expect("index_sets");
    assert_eq!(isets["lev"].size, Some(4));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Step (1), §9.7.6 binding site 3: the edge's `bindings` close the leaf's
/// metaparameters, so the merged axis takes the ASSEMBLER's size. Before the
/// edge ran the close, `bindings` at this mount form were read by nobody.
#[test]
fn edge_bindings_close_the_leaf_at_a_toplevel_mount() {
    let dir = scratch("bindings");
    write(&dir, "leaf.esm", SELF_CONTAINED_LEAF);
    let host = write(
        &dir,
        "host.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "models":{"M":{"ref":"./leaf.esm","bindings":{"NLEV":9}}}}"#,
    );

    let f = load_path(&host).expect("edge bindings must close the leaf");
    assert_eq!(
        f.index_sets.as_ref().expect("index_sets")["lev"].size,
        Some(9),
        "the edge's `bindings` must beat the leaf's own default"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_mounted_leaf_cannot_declare_a_dotted_independent_variable() {
    let dir = tempfile::tempdir().expect("scratch dir");
    write(
        dir.path(),
        "leaf.esm",
        include_str!("../../../tests/invalid/dotted_independent_variable.esm"),
    );
    let host = write(
        dir.path(),
        "host.esm",
        r#"{"esm":"2.6.0","metadata":{"name":"host"},"models":{"Air":{"ref":"./leaf.esm"}}}"#,
    );
    let err = load_path(&host).expect_err("a leaf's clock is checked before mounting");
    assert_eq!(err.code(), Some("dotted_independent_variable"), "{err}");
    assert!(
        err.to_string()
            .contains("leaf.esm: /domain/independent_variable"),
        "{err}"
    );
}

#[test]
fn repeated_mounts_close_the_same_leaf_independently() {
    let dir = tempfile::tempdir().expect("scratch dir");
    let mut leaf: serde_json::Value = serde_json::from_str(SELF_CONTAINED_LEAF).unwrap();
    leaf["models"]["Column"]["equations"][0]["rhs"]["args"][0] = serde_json::json!("NLEV");
    write(dir.path(), "leaf.esm", &leaf.to_string());
    let host = write(
        dir.path(),
        "host.esm",
        r#"{"esm":"2.0.0","metadata":{"name":"host"},"models":{
            "Air":{"ref":"leaf.esm","model":"Column","bindings":{"NLEV":9}},
            "Soil":{"ref":"./leaf.esm","bindings":{"NLEV":3},
                    "index_set_rename":{"lev":"soil_lev"}}
        }}"#,
    );

    let doc = serde_json::to_value(load_path(&host).expect("both mounts load")).unwrap();
    assert_eq!(doc["index_sets"]["lev"]["size"], 9);
    assert_eq!(doc["index_sets"]["soil_lev"]["size"], 3);
    for (model, axis, size) in [("Air", "lev", 9), ("Soil", "soil_lev", 3)] {
        let component = &doc["models"][model];
        assert_eq!(component["variables"]["u"]["shape"][0], axis);
        assert_eq!(component["equations"][0]["rhs"]["args"][0], size);
    }
}

/// FALSIFICATION 1 — the merge must not become permissive. A mounted leaf whose
/// axis collides non-deep-equal with the importer's own declaration is still a
/// load-time `subsystem_index_set_conflict` naming both contributors and the
/// `index_set_rename` remedy (esm-spec §4.7, §9.6.6). The collision is now
/// reachable on an axis it could not reach before: one the edge just FOLDED.
#[test]
fn a_folded_leaf_axis_still_collides_loudly() {
    let dir = scratch("conflict");
    write(&dir, "leaf.esm", SELF_CONTAINED_LEAF);
    let host = write(
        &dir,
        "host.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "index_sets":{"lev":{"kind":"interval","size":59}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );

    let e = load_path(&host).expect_err("a size disagreement must fail at load, not silently win");
    let text = e.to_string();
    assert!(
        text.contains("subsystem_index_set_conflict"),
        "stable code required: {text}"
    );
    for needle in ["size=4", "size=59", "index_set_rename"] {
        assert!(
            text.contains(needle),
            "the diagnostic must name both contributors and the remedy ({needle}): {text}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// FALSIFICATION 2 — backward compatibility, the case that matters most. A leaf
/// that is NOT self-contained (its axes are sized by names only the assembler
/// declares) cannot size that axis at the edge, so the symbolic `size` merges up
/// for the ROOT's close to resolve — the same deferral
/// `a_mounted_leaf_defers_an_assembler_scoped_size_to_the_assemblers_close`
/// pins for a leaf that DOES carry machinery. That is the
/// shape of every verbose assembly written against the old behaviour: it must
/// keep loading whether it restates the leaf's axes byte-identically or not,
/// and both spellings must produce the same registry.
#[test]
fn an_assembler_scoped_axis_merges_symbolically_with_or_without_restatement() {
    let dir = scratch("compat");
    write(
        &dir,
        "leaf.esm",
        r#"{
  "esm": "2.0.0",
  "metadata": {"name": "leaf"},
  "index_sets": {"rows": {"kind": "interval", "size": "n_rows"}},
  "models": {"Census": {
    "variables": {"u": {"type":"unknown","units":"1","shape":["rows"],"default":1.0}},
    "equations": [{"lhs": {"op":"D","args":["u"],"wrt":"t"},
                   "rhs": {"op":"*","args":[-1.0,"u"]}}]}}}"#,
    );
    // The verbose spelling: the assembler restates the leaf's axis, byte for
    // byte, exactly as the 500-line hand-written mounts do today.
    let verbose = write(
        &dir,
        "verbose.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"verbose"},
            "metaparameters":{"n_rows":{"type":"integer","default":7}},
            "index_sets":{"rows":{"kind":"interval","size":"n_rows"}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );
    // The terse spelling: the same document with the restatement deleted.
    let terse = write(
        &dir,
        "terse.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"terse"},
            "metaparameters":{"n_rows":{"type":"integer","default":7}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );

    let a = load_path(&verbose).expect("today's verbose-but-correct document must keep loading");
    let b = load_path(&terse).expect("and the restatement must be deletable");
    assert_eq!(
        a.index_sets.as_ref().expect("index_sets")["rows"].size,
        Some(7)
    );
    assert_eq!(
        serde_json::to_value(a.index_sets.as_ref()).expect("json"),
        serde_json::to_value(b.index_sets.as_ref()).expect("json"),
        "restating a leaf's axis must be exactly idempotent"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// FALSIFICATION 3 — round trip (esm-spec §4.7 "Round trip"). A mount edge is
/// consumed at load, so `bindings` / `index_set_rename` must not survive
/// `parse → emit`, and `emit ∘ load` must be a byte-wise fixed point: the
/// emitted document carries the inlined component with its axes already spelled
/// under the post-rename names, so a second load has no edge left to rename.
#[test]
fn a_consumed_mount_edge_round_trips_to_a_fixed_point() {
    let dir = scratch("roundtrip");
    write(&dir, "leaf.esm", SELF_CONTAINED_LEAF);
    let host = write(
        &dir,
        "host.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "models":{"M":{"ref":"./leaf.esm","bindings":{"NLEV":6},
                           "index_set_rename":{"lev":"soil.lev"}}}}"#,
    );

    let first = load_path(&host).expect("mount with both edge fields loads");
    let emitted = serde_json::to_string_pretty(&first).expect("emit");
    assert!(
        !emitted.contains("index_set_rename") && !emitted.contains("\"bindings\""),
        "an edge field must not survive parse → emit: {emitted}"
    );
    assert!(
        emitted.contains("soil.lev") && !emitted.contains("\"lev\""),
        "the emitted document must spell the axis post-rename: {emitted}"
    );

    let again = write(&dir, "again.esm", &emitted);
    let second = load_path(&again).expect("the emitted document must load");
    assert_eq!(
        emitted,
        serde_json::to_string_pretty(&second).expect("emit"),
        "emit ∘ load must be a byte-wise fixed point"
    );
    assert_eq!(
        second.index_sets.as_ref().expect("index_sets")["soil.lev"].size,
        Some(6)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A mounted leaf DEFERS a size it cannot close, and the assembler's close
/// resolves it — §9.7.6 site 5 ("a metaparameter an edge leaves unbound … is
/// closed at some enclosing document's close") applied to the axis the name
/// sizes.
///
/// A leaf resolved at a §4.7 mount edge is NOT the last scope that can close a
/// name. Its `index_sets` merge into the MOUNTING document's registry (§4.7
/// "Index-set merge") and close there, so an axis sized by a name only the
/// assembler declares stays symbolic at the edge and folds at the root instead
/// of being `metaparameter_unbound` here.
///
/// This test used to pin the opposite, and what decided it is why that was
/// wrong: strictness turned on `has_import_machinery`, a WHOLE-DOCUMENT boolean.
/// The leaf below differs from the one in
/// `an_assembler_scoped_axis_merges_symbolically_with_or_without_restatement`
/// only by declaring an UNRELATED metaparameter — so adding one metaparameter a
/// leaf uses for something else, or one `expression_template_imports` entry for
/// a library it never calls, flipped its axis from "merges symbolically and the
/// assembler closes it" to `metaparameter_unbound`. Whether a document's shape
/// resolves must not depend on that.
///
/// The leaf's own close stays strict about its OWN declared names: a leaf
/// metaparameter with no `default` and no edge binding is still
/// `metaparameter_unbound` at the mount. What defers is only the index-set
/// `size` fold, because that one has a later scope to run in.
///
/// Python agrees on this document. The two bindings still differ on WHERE the
/// §4.7 merge sits relative to the mounting document's own §9.7.6 close — Rust
/// and Julia merge before it, Python after — so a host that ALSO restates the
/// leaf's axis verbatim (`size: "n_rows"`) loads here and raises
/// `subsystem_index_set_conflict` in Python, which compares its already-folded
/// `size: 7` against the leaf's `"n_rows"`. Deleting the restatement loads in
/// all three. Recorded in `docs/content/rfcs/mount-edge-index-set-renaming.md`
/// §6 open question 2; settling which side merges is a spec question and is not
/// attempted here.
#[test]
fn a_mounted_leaf_defers_an_assembler_scoped_size_to_the_assemblers_close() {
    let dir = scratch("deferred");
    write(
        &dir,
        "leaf.esm",
        r#"{
  "esm": "2.0.0",
  "metadata": {"name": "leaf"},
  "metaparameters": {"UNRELATED": {"type": "integer", "default": 1}},
  "index_sets": {"rows": {"kind": "interval", "size": "n_rows"}},
  "models": {"Census": {
    "variables": {"u": {"type":"unknown","units":"1","shape":["rows"],"default":1.0}},
    "equations": [{"lhs": {"op":"D","args":["u"],"wrt":"t"},
                   "rhs": {"op":"*","args":[-1.0,"u"]}}]}}}"#,
    );
    let host = write(
        &dir,
        "host.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "metaparameters":{"n_rows":{"type":"integer","default":7}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );

    let doc = load_path(&host)
        .expect("a mounted leaf defers a size only the assembler can close (esm-spec §9.7.6)");
    assert_eq!(
        doc.index_sets.as_ref().expect("index_sets")["rows"].size,
        Some(7),
        "the leaf's symbolic size merged up and the assembler's own close folded it"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// FALSIFICATION 5 — the backfill must not reach past the loader API into the
/// mounting document's OWN declared defaults.
///
/// §9.7.6 site 4 is the loader API; a mounting document's `metaparameters`
/// defaults are site 5, its own close, and they are NOT a binding on anything
/// it mounts. Forwarding them would let an assembler's unrelated `NLEV` silently
/// resize a leaf axis the edge never bound — and give a DIFFERENT answer from
/// the one the same leaf gets at a `subsystems.<k>` mount, which is precisely
/// what §4.7 forbids. Python backfills from `loader_metaparameters` only; this
/// pins Rust to that.
#[test]
fn an_assemblers_own_default_never_overrides_a_leafs_own() {
    let dir = scratch("assembler_default");
    write(&dir, "leaf.esm", SELF_CONTAINED_LEAF);
    // The assembler happens to declare a metaparameter of the SAME NAME, for
    // its own purposes, and does not bind it on the edge.
    let top = write(
        &dir,
        "top.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"top"},
            "metaparameters":{"NLEV":{"type":"integer","default":12}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );
    // The same leaf, the same assembler, through the OTHER attachment point.
    let sub = write(
        &dir,
        "sub.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"sub"},
            "metaparameters":{"NLEV":{"type":"integer","default":12}},
            "models":{"Host":{
              "subsystems":{"M":{"ref":"./leaf.esm"}},
              "variables":{"q":{"type":"unknown","units":"1","default":1.0}},
              "equations":[{"lhs":{"op":"D","args":["q"],"wrt":"t"},
                            "rhs":{"op":"*","args":[-1.0,"q"]}}]}}}"#,
    );

    let a = load_path(&top).expect("top-level mount loads");
    let b = load_path(&sub).expect("subsystem mount loads");
    let size_of =
        |f: &earthsci_ast::EsmFile| f.index_sets.as_ref().expect("index_sets")["lev"].size;
    assert_eq!(
        size_of(&a),
        Some(4),
        "the LEAF's own default must win: the assembler never bound NLEV on this edge"
    );
    assert_eq!(
        size_of(&a),
        size_of(&b),
        "esm-spec §4.7: the two mount forms MUST NOT differ"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// FALSIFICATION 6 — the backfill's precedence, both halves.
///
/// The loader API (§9.7.6 site 4) DOES reach a leaf, for the names the leaf
/// declares, so a bare `{ref}` mount still inherits the caller's grid instead of
/// falling to the leaf's defaults. An explicit edge `bindings` entry (site 3)
/// outranks it. Neither half was exercised before: deleting the backfill
/// outright, or reversing the precedence, left the suite green.
///
/// Note the host must DECLARE a name for the loader API to bind it — binding an
/// undeclared one is `operator_import_unknown_name` at the root, before any
/// mount is reached. So `api_meta` is always a subset of what the host declares,
/// and what FALSIFICATION 5 forbids forwarding is precisely the remainder: the
/// host's own DEFAULTS, for names the caller did not bind.
#[test]
fn the_loader_api_backfills_a_leaf_and_an_edge_binding_outranks_it() {
    let dir = scratch("backfill_precedence");
    write(&dir, "leaf.esm", SELF_CONTAINED_LEAF);
    let bare = write(
        &dir,
        "bare.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"bare"},
            "metaparameters":{"NLEV":{"type":"integer","default":12}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );
    let bound = write(
        &dir,
        "bound.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"bound"},
            "metaparameters":{"NLEV":{"type":"integer","default":12}},
            "models":{"M":{"ref":"./leaf.esm","bindings":{"NLEV":7}}}}"#,
    );
    let api: BTreeMap<String, i64> = [("NLEV".to_string(), 9i64)].into_iter().collect();

    let size_of =
        |f: &earthsci_ast::EsmFile| f.index_sets.as_ref().expect("index_sets")["lev"].size;
    assert_eq!(
        size_of(&load_path_with_options(&bare, &api).expect("bare mount loads")),
        Some(9),
        "site 4 backfills a name the leaf declares, over the leaf's own default"
    );
    assert_eq!(
        size_of(&load_path_with_options(&bound, &api).expect("bound mount loads")),
        Some(7),
        "site 3 — the explicit edge binding — must outrank the site-4 backfill"
    );
    // And with the SAME host, no API binding: the host's own default of 12 must
    // NOT reach the leaf. This is FALSIFICATION 5's rule at the one document
    // where the two environments differ only in that default.
    assert_eq!(
        size_of(&load_path(&bare).expect("bare mount loads with no API bindings")),
        Some(4),
        "an unbound host default is site 5, its own close — never a binding on a mount"
    );

    // A name the LEAF does not declare is never forwarded, so it cannot raise
    // `operator_import_unknown_name` against the leaf.
    let other = write(
        &dir,
        "other.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"other"},
            "metaparameters":{"NROWS":{"type":"integer","default":2}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );
    let unrelated: BTreeMap<String, i64> = [("NROWS".to_string(), 3i64)].into_iter().collect();
    assert_eq!(
        size_of(&load_path_with_options(&other, &unrelated).expect("an unrelated name is inert")),
        Some(4),
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// FALSIFICATION 7, INVERTED — the restatement asymmetry is gone.
///
/// This used to pin a refusal: a `size` the mounted leaf could not close reached
/// the merge unfolded, so idempotence was SYNTACTIC. Restating the leaf's axis
/// verbatim (`size: "n_rows"`) merged clean while restating it with the concrete
/// number the name folds to (`size: 7`) was `subsystem_index_set_conflict` —
/// even though the two say the same thing once the root closes. The more
/// concrete, more obviously-correct spelling was the one rejected.
///
/// RFC `mount-edge-index-set-renaming.md` open question 2 settled that: the §4.7
/// merge runs POST-CLOSE and folds the contribution against the mounting
/// document's closed environment before comparing, so both spellings fold to 7
/// and both are idempotent. All five bindings agree.
#[test]
fn a_concrete_restatement_of_a_symbolic_leaf_axis_is_idempotent() {
    let dir = scratch("concrete_restatement");
    write(
        &dir,
        "leaf.esm",
        r#"{
  "esm": "2.0.0",
  "metadata": {"name": "leaf"},
  "index_sets": {"rows": {"kind": "interval", "size": "n_rows"}},
  "models": {"Census": {
    "variables": {"u": {"type":"unknown","units":"1","shape":["rows"],"default":1.0}},
    "equations": [{"lhs": {"op":"D","args":["u"],"wrt":"t"},
                   "rhs": {"op":"*","args":[-1.0,"u"]}}]}}}"#,
    );
    let host = write(
        &dir,
        "host.esm",
        r#"{"esm": "2.0.0","metadata":{"name":"host"},
            "metaparameters":{"n_rows":{"type":"integer","default":7}},
            "index_sets":{"rows":{"kind":"interval","size":7}},
            "models":{"M":{"ref":"./leaf.esm"}}}"#,
    );

    let doc = load_path(&host)
        .expect("a concrete restatement folds to the same integer and is idempotent");
    let rows = |f: &earthsci_ast::EsmFile| f.index_sets.as_ref().expect("index_sets")["rows"].size;
    assert_eq!(
        rows(&doc),
        Some(7),
        "one registry entry at the folded size, not a collision"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
