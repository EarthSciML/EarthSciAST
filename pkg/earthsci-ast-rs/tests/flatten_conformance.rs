//! Cross-language `flatten` conformance for the Rust binding.
//!
//! Drives `tests/conformance/flatten/cases.json` — the shared corpus generated
//! by `scripts/generate-flatten-corpus.py` from the Python ORACLE — end to end
//! and compares the WHOLE canonical `FlattenedSystem` field set of
//! esm-libraries-spec §4.7.5 step 4, **in order**.
//!
//! Rust was the binding with no in-tree test against a shared corpus, and that
//! is exactly how a 19-of-50 printer divergence survived here undetected until
//! `display_conformance.rs` closed the same gap for `display`. Order is what
//! this test exists to pin: a parameter vector is positional, so a binding that
//! sorts lexicographically (which Rust's flatten did until the commit that
//! added this file) or iterates a hash map produces a `p` vector whose entries
//! mean different things than the oracle's — a silent, numerically-wrong result
//! rather than an error. Membership-only comparison would not see it.
//!
//! All 19 cases are compared, every recorded field included. `element_type` /
//! `array_type` were briefly exempt: the oracle DROPPED them at load, so the
//! corpus recorded `null` for fixtures that plainly declare them, and Rust —
//! which preserves them, as step 4's "the file's `domain` section, unchanged"
//! requires — was the one that disagreed. The oracle was fixed rather than Rust
//! degraded to match. [`domain_element_type_survives_flatten`] keeps a
//! corpus-independent check so the pass-through stays pinned regardless.
//!
//! Four of the cases (`advanced_coupling`, `full_coupled`,
//! `complete_coupling_types`, `coupled_atmospheric_system`) carry UNDISCRETIZED
//! `grad`/`laplacian`. Rust used to refuse them with `unlowered_operator`; it
//! now flattens them and derives their spatial `independent_variables` per
//! esm-libraries-spec §4.7.6, so they are ordinary compared cases. That list is
//! the one field whose order is lexicographic rather than document order — the
//! axes are discovered by scanning, not declared — and the comparison is an
//! ordered one, so a binding that emitted them in scan order would fail here.

use crate::common::canon;
use earthsci_ast::SystemKind;
use earthsci_ast::extension::lower_expression_templates::emit_document;
use earthsci_ast::{FlattenError, FlattenedSystem, flatten};
use earthsci_ast::{LoadOptions, load_document_with_options, load_path};
use earthsci_ast::{ModelVariable, ParameterUpdateSpec, VariableBound};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::common;

/// Repo-root `tests/` directory — the corpus's own path root.
fn tests_dir() -> PathBuf {
    common::repo_tests_dir()
}

fn corpus() -> Value {
    let raw = std::fs::read_to_string(tests_dir().join("conformance/flatten/cases.json"))
        .expect("shared flatten corpus is readable");
    serde_json::from_str(&raw).expect("shared flatten corpus parses")
}

// ---------------------------------------------------------------------------
// Recording: the corpus's language-neutral shape, produced from Rust
// ---------------------------------------------------------------------------

/// The `update.kind` tags of a variable, in order, `[]` when it has none.
fn update_kinds(var: &ModelVariable) -> Vec<String> {
    match &var.update {
        None => Vec::new(),
        Some(ParameterUpdateSpec::Single(rule)) => vec![rule.kind().to_string()],
        Some(ParameterUpdateSpec::Several(rules)) => {
            rules.iter().map(|r| r.kind().to_string()).collect()
        }
    }
}

/// The owning component of a namespaced name — the corpus's `source_system`.
///
/// Namespacing is `<prefix>.<var>` where `<var>` is a DECLARED variable name
/// and therefore carries no dot of its own, while `<prefix>` grows one segment
/// per nesting level: a subsystem's variable lands at
/// `Parent.Sub.var` and is owned by `Parent.Sub`, not by `Parent`. So the
/// owner is everything up to the LAST dot — splitting on the first one
/// attributed every nested variable to its top-level ancestor.
fn owner(name: &str) -> &str {
    name.rsplit_once('.').map(|(o, _)| o).unwrap_or(name)
}

/// The corpus's DERIVED `role` tag for one entry of one map.
///
/// Derived here rather than carried on Rust's `ModelVariable`, which models the
/// two DECLARED esm 1.0.0 types (`unknown` / `parameter`) and no third. The
/// mapping is total and was read off the corpus itself: `parameters` is
/// `parameter`, an entry of `observed_variables` is `observed` WHEREVER it
/// appears — esm-libraries-spec §4.7.5 step 4 files a materialized arrayed
/// observed in `state_variables` as well, and the role follows the §6.3.1
/// classification, not the map — and a solved-for unknown owned by a
/// `reaction_systems` component is a `species`.
fn role(
    bucket: &str,
    name: &str,
    reaction_systems: &BTreeSet<String>,
    observed: &indexmap::IndexMap<String, ModelVariable>,
) -> String {
    match bucket {
        "parameters" => "parameter".to_string(),
        _ if observed.contains_key(name) => "observed".to_string(),
        _ if reaction_systems.contains(name.split_once('.').map_or(name, |(top, _)| top)) => {
            "species".to_string()
        }
        _ => "state".to_string(),
    }
}

/// One flattened variable in the corpus's serialization.
fn variable_record(
    bucket: &str,
    name: &str,
    var: &ModelVariable,
    reaction_systems: &BTreeSet<String>,
    observed: &indexmap::IndexMap<String, ModelVariable>,
) -> Value {
    serde_json::json!({
        "name": name,
        "role": role(bucket, name, reaction_systems, observed),
        "units": var.units,
        "default": var.default,
        // THE CORPUS CANNOT DISTINGUISH A DECLARED-EMPTY SHAPE FROM AN ABSENT
        // ONE. The generator writes `list(var.shape) if var.shape else None`,
        // so `"shape": []` — which three `parameter_cadences` parameters
        // actually declare — records as `null`, indistinguishable from a
        // parameter that declares no `shape` at all. Both mean "scalar", so
        // nothing is lost today; but a future rule that had to tell the two
        // apart could not be pinned by this corpus without changing the
        // generator first.
        //
        // Rust keeps the declared `Some([])` on the variable — only this RECORD
        // normalizes, exactly as the generator does, so the comparison is
        // like-for-like rather than a degradation of the flattened form.
        "shape": var.shape.as_ref().filter(|s| !s.is_empty()),
        "update_kinds": update_kinds(var),
        "distribution_kind": var.distribution.as_ref().map(|d| d.kind()),
        "source_system": owner(name),
        "lb": bound_record(var.lb.as_ref()),
        "ub": bound_record(var.ub.as_ref()),
    })
}

/// A flattened `lb` / `ub` as the corpus records it (esm-libraries-spec
/// §4.7.5): `null` when absent, the number as authored, otherwise the bound
/// in canonical JSON (a reference is its namespaced name).
fn bound_record(bound: Option<&VariableBound>) -> Value {
    match bound {
        None => Value::Null,
        Some(VariableBound::Number(n)) => Value::Number(n.clone()),
        Some(VariableBound::Reference(name)) => Value::String(name.clone()),
        Some(VariableBound::Expression(expr)) => canon(expr),
    }
}

fn variable_map(
    bucket: &str,
    m: &indexmap::IndexMap<String, ModelVariable>,
    reaction_systems: &BTreeSet<String>,
    observed: &indexmap::IndexMap<String, ModelVariable>,
) -> Value {
    Value::Array(
        m.iter()
            .map(|(n, v)| variable_record(bucket, n, v, reaction_systems, observed))
            .collect(),
    )
}

fn names(m: &indexmap::IndexMap<String, ModelVariable>) -> Value {
    Value::Array(m.keys().map(|k| Value::String(k.clone())).collect())
}

fn keys<V>(m: &indexmap::IndexMap<String, V>) -> Value {
    Value::Array(m.keys().map(|k| Value::String(k.clone())).collect())
}

/// `lifted_shapes` as the corpus records it: a plain object keyed by state
/// name. The generator sorts its keys, and a JSON object compares by key, so
/// this map is the one place the corpus does NOT pin order.
fn lifted_shapes(flat: &FlattenedSystem) -> Value {
    let mut out = serde_json::Map::new();
    let mut sorted: Vec<_> = flat.lifted_shapes.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in sorted {
        out.insert(k.clone(), Value::from(v.clone()));
    }
    Value::Object(out)
}

fn kind_str(k: SystemKind) -> &'static str {
    k.as_str()
}

/// The equations with their per-term provenance (esm-libraries-spec §4.7.5),
/// as the corpus records them: each expression in canonical JSON
/// (CONFORMANCE §5.4) and each contribution's origins in serde's untagged `{"component": …}` /
/// `{"coupling": …}` form, which is the corpus form.
///
/// `flatten` keeps operator references; the corpus records the expanded
/// image, so a system whose registry is not empty is compared after a
/// test-local expansion (the Julia test's `expand_flattened_refs`).
fn equations(flat: &FlattenedSystem) -> Vec<Value> {
    let expanded;
    let flat = if flat.template_registry.is_empty() {
        flat
    } else {
        expanded = crate::flatten_wire_conformance::expanded(flat);
        &expanded
    };
    assert_eq!(
        flat.equation_contributions.len(),
        flat.equations.len(),
        "one contribution list per equation"
    );
    flat.equations
        .iter()
        .zip(&flat.equation_contributions)
        .map(|(e, contributions)| {
            serde_json::json!({
                "lhs": canon(&e.lhs),
                "rhs": canon(&e.rhs),
                "contributions": contributions
                    .iter()
                    .map(|c| serde_json::json!({
                        "rhs": canon(&c.expr),
                        "origins": c.origins,
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// The whole step-4 field set of `flat`, in the corpus's own serialization.
///
/// Every field the generator's `_record()` pins is produced here, EXCEPT the
/// two it cannot be asked for:
///   * `equations[].source_system` — the oracle's SLOT OWNER, which Rust's
///     `Equation` does not carry. Provenance proper, `contributions`, IS
///     compared, in order, for every case.
///   * `metadata.operator_applies` / `metadata.callbacks` / the exact
///     `metadata.coupling_rules` PROSE — Rust records one flat
///     `coupling_rules_applied` list of human-readable descriptions with its own
///     wording. `metadata.source_systems`, the one metadata field that is a
///     contract rather than a debugging aid, IS compared.
fn record(flat: &FlattenedSystem, reaction_systems: &BTreeSet<String>) -> Value {
    serde_json::json!({
        "system_kind": kind_str(flat.system_kind()),
        "independent_variables": flat.independent_variables,
        "state_variables": variable_map(
            "state_variables",
            &flat.state_variables,
            reaction_systems,
            &flat.observed_variables,
        ),
        "parameters":
            variable_map("parameters", &flat.parameters, reaction_systems, &flat.observed_variables),
        "observed_variables": variable_map(
            "observed_variables",
            &flat.observed_variables,
            reaction_systems,
            &flat.observed_variables,
        ),
        "algebraic_variables": names(&flat.algebraic_variables),
        "brownian_parameters": names(&flat.brownian_parameters),
        "discrete_parameters": names(&flat.discrete_parameters),
        "equation_count": flat.equations.len(),
        "equations": equations(flat),
        "continuous_events": flat
            .continuous_events
            .iter()
            .map(|e| serde_json::json!({
                "name": e.name,
                "conditions": e.conditions.iter().map(canon).collect::<Vec<_>>(),
                "affects": e
                    .affects
                    .iter()
                    .map(|a| serde_json::json!({"lhs": a.lhs, "rhs": canon(&a.rhs)}))
                    .collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>(),
        "discrete_events": flat
            .discrete_events
            .iter()
            .map(|e| serde_json::json!({"name": e.name}))
            .collect::<Vec<_>>(),
        "source_systems": flat.metadata.source_systems,
        "index_sets": keys(&flat.index_sets),
        "template_registry": keys(&flat.template_registry),
        "field_ics": flat
            .field_ics
            .iter()
            .map(|(s, e)| serde_json::json!({"state": s, "expr": canon(e)}))
            .collect::<Vec<_>>(),
        "loader_fields": flat
            .loader_fields
            .iter()
            .map(|lf| serde_json::json!({
                "name": lf.name,
                "owner": lf.owner,
                "source": lf.source,
                "file_variable": lf.file_variable,
                "cadence": lf.cadence,
            }))
            .collect::<Vec<_>>(),
        "lifted_shapes": lifted_shapes(flat),
    })
}

/// The same shape, read out of one corpus case, so the two are compared as
/// like-for-like JSON and a diff names the field.
fn expected(case: &Value) -> Value {
    let strip_source = |eqs: &Value| -> Vec<Value> {
        eqs.as_array()
            .unwrap()
            .iter()
            .map(|e| {
                serde_json::json!({
                    "lhs": e["lhs"],
                    "rhs": e["rhs"],
                    "contributions": e["contributions"],
                })
            })
            .collect()
    };
    serde_json::json!({
        "system_kind": case["system_kind"],
        "independent_variables": case["independent_variables"],
        "state_variables": case["state_variables"],
        "parameters": case["parameters"],
        "observed_variables": case["observed_variables"],
        "algebraic_variables": case["algebraic_variables"],
        "brownian_parameters": case["brownian_parameters"],
        "discrete_parameters": case["discrete_parameters"],
        "equation_count": case["equation_count"],
        "equations": strip_source(&case["equations"]),
        "continuous_events": case["continuous_events"],
        "discrete_events": case["discrete_events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| serde_json::json!({"name": e["name"]}))
            .collect::<Vec<_>>(),
        "source_systems": case["metadata"]["source_systems"],
        "index_sets": case["index_sets"],
        "template_registry": case["template_registry"],
        "field_ics": case["field_ics"],
        "loader_fields": case["loader_fields"],
        "lifted_shapes": case["lifted_shapes"],
    })
}

/// Numeric equality that does not care whether the oracle emitted `40` or
/// `40.0` — JSON has one number type and Python's `json` renders an int-valued
/// float as an int. Everything else compares structurally.
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => x == y,
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_eq(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|other| json_eq(v, other)))
        }
        _ => a == b,
    }
}

/// Walk two records together and report every FIELD that differs, by path.
fn diffs(path: &str, got: &Value, want: &Value, out: &mut Vec<String>) {
    if json_eq(got, want) {
        return;
    }
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => {
            let mut ks: BTreeSet<&String> = g.keys().collect();
            ks.extend(w.keys());
            for k in ks {
                let null = Value::Null;
                diffs(
                    &format!("{path}.{k}"),
                    g.get(k).unwrap_or(&null),
                    w.get(k).unwrap_or(&null),
                    out,
                );
            }
        }
        (Value::Array(g), Value::Array(w)) if g.len() == w.len() => {
            for (i, (a, b)) in g.iter().zip(w).enumerate() {
                diffs(&format!("{path}[{i}]"), a, b, out);
            }
        }
        _ => out.push(format!(
            "{path}:\n      rust   = {got}\n      oracle = {want}"
        )),
    }
}

/// Case ⇒ the corpus fields Rust deliberately does not match, and why.
///
/// Every entry is a DIVERGENCE REPORT, in the same spirit as Julia's
/// `_FC_DIVERGENCES`: not "Rust is wrong and we shrug", but a place where this
/// binding and the oracle answer differently and the reason is recorded in the
/// source rather than left to a diff. The rest of the case is still compared in
/// full, so a regression anywhere else still fails.
///
/// * `equations` on `advection_reaction_loaded_ic_bc`: the corpus records the
///   oracle's EXPANDED equations, where the lifted operator `makearray` carries
///   the site's loop symbols as its `output_idx`. This binding keeps the
///   reference (esm-spec §9.6.4 rules 1 and 7), so the lift reads it per cell as
///   `index(<reference>, i, j)` and the shared definition body carries no
///   site-specific `output_idx`. Julia keeps the reference too and records the
///   same case in `_FC_DIVERGENCES`.
const FC_DIVERGENCES: &[(&str, &str)] = &[("advection_reaction_loaded_ic_bc", "equations")];

/// True when `diff` — a `diffs` line, which always begins `{path}:` — reports a
/// field this case is recorded as diverging on. Matches the field itself and
/// anything nested under it, so the entry does not have to predict whether the
/// mismatch surfaces at `loader_fields` or at `loader_fields[2].name`.
fn fc_diverges(id: &str, diff: &str) -> bool {
    let path = match diff.find(':') {
        Some(i) => &diff[..i],
        None => diff,
    };
    let Some(field) = path.strip_prefix(id).and_then(|r| r.strip_prefix('.')) else {
        return false;
    };
    FC_DIVERGENCES.iter().any(|(case, key)| {
        *case == id
            && (field == *key
                || field
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('[')))
    })
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// Every corpus case, compared field-for-field INCLUDING ORDER.
#[test]
fn flatten_matches_the_shared_corpus() {
    let corpus = corpus();
    let cases = corpus["cases"].as_array().expect("corpus has cases");
    assert!(
        cases.len() >= 19,
        "corpus shrank unexpectedly: {} cases",
        cases.len()
    );

    let mut failures: Vec<String> = Vec::new();
    let mut compared = 0usize;
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let path = tests_dir().join(case["fixture"].as_str().unwrap());
        let file = match load_path(&path) {
            Ok(f) => f,
            Err(e) => {
                failures.push(format!("{id}: load failed: {e}"));
                continue;
            }
        };
        let reaction_systems: BTreeSet<String> = file
            .reaction_systems
            .as_ref()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let flat = match flatten(&file) {
            Ok(f) => f,
            Err(e) => {
                failures.push(format!("{id}: flatten failed: {e:?}"));
                continue;
            }
        };
        compared += 1;
        let mut case_diffs = Vec::new();
        diffs(
            id,
            &record(&flat, &reaction_systems),
            &expected(case),
            &mut case_diffs,
        );
        failures.extend(case_diffs.into_iter().filter(|d| !fc_diverges(id, d)));
    }

    assert_eq!(
        compared,
        cases.len(),
        "every corpus case must be flattened and compared"
    );
    assert!(
        failures.is_empty(),
        "{} field(s) diverge from the flatten oracle:\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

/// esm-spec §9.6.4 rules 3 and 5: a definition rewritten in two scopes has two
/// entries in the emitted document, which loads to the same system and emits the
/// same text.
#[test]
fn an_emitted_document_keeps_the_scopes_of_its_definitions() {
    let corpus = corpus();
    let mut seen = 0usize;
    for case in corpus["cases"].as_array().expect("corpus has cases") {
        let fixture = case["fixture"].as_str().unwrap();
        // `emit_document` leaves a `{ref}` as it is.
        if !fixture.contains("/subsystem_scope/") || fixture.contains("mounted") {
            continue;
        }
        seen += 1;
        let path = tests_dir().join(fixture);
        let base = path.parent().unwrap();
        let authored: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let emitted = emit_document(&authored, base).expect("emits");
        assert!(!emitted.to_string().contains("__esm"), "{fixture}");
        assert_eq!(emit_document(&emitted, base).unwrap(), emitted, "{fixture}");
        let options = LoadOptions {
            base_path: Some(base.to_path_buf()),
            ..LoadOptions::default()
        };
        let system = |document| {
            let file = load_document_with_options(document, &options)
                .unwrap_or_else(|e| panic!("{fixture}: {e}"));
            record(&flatten(&file).expect("flattens"), &BTreeSet::new())
        };
        assert_eq!(system(&emitted), system(&authored), "{fixture}");
    }
    assert!(seen > 0, "the corpus has the subsystem_scope cases");
}

/// The key the loader puts on a mounted component is not one a document can write.
#[test]
fn an_authored_mount_mark_is_refused() {
    let path =
        tests_dir().join("conformance/expression_templates/subsystem_scope/definition_body.esm");
    let mut document: Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    document["models"]["A"]["subsystems"]["S"]["__esm_mounted"] = Value::Bool(true);
    let error = load_document_with_options(&document, &LoadOptions::default())
        .expect_err("a private key is refused");
    assert!(error.to_string().contains("__esm_mounted"), "{error}");
}

/// Every document the corpus records as a REFUSAL must be refused here too.
///
/// The corpus names the oracle's exception CLASS; Rust's taxonomy is its own,
/// so what is pinned is the refusal itself and the STAGE it happens at — the
/// nonterminating-rewrite fixture is rejected at LOAD (esm-spec §9.6.3), which
/// is the corpus's own stated reason for recording it, and never reaches step 4.
/// Where the two taxonomies share a name the variant is pinned too: a
/// `ConflictingDerivativeError` refusal must be `FlattenError::ConflictingDerivative`,
/// a `VariableMapShapeConflictError` one `FlattenError::VariableMapShapeConflict`,
/// and an `EquationCountMismatchError` one carrying `equation_count_mismatch`.
/// An entry that names a `code` must be refused with that diagnostic code, at
/// load or at flatten.
#[test]
fn corpus_refusals_are_refused() {
    let corpus = corpus();
    let mut failures = Vec::new();
    for entry in corpus["refusals"].as_array().expect("corpus has refusals") {
        let rel = entry["fixture"].as_str().unwrap();
        let path = tests_dir().join(rel);
        match load_path(&path) {
            // Refused at load — never reaches step 4. A pinned code must be
            // the load refusal's own or one of the findings it located.
            Err(e) => {
                if let Some(code) = entry["code"].as_str()
                    && e.code() != Some(code)
                    && !e.findings().iter().any(|f| f.code.to_string() == code)
                {
                    failures.push(format!(
                        "{rel}: the corpus pins the code {code}, Rust refuses at load with \
                         {:?}: {e}",
                        e.code()
                    ));
                }
            }
            Ok(file) => match flatten(&file) {
                Ok(_) => failures.push(format!(
                    "{rel}: flattened, but the oracle refuses it with {}",
                    entry["error"]
                )),
                Err(e) => {
                    let same_class = match entry["error"].as_str() {
                        Some("ConflictingDerivativeError") => {
                            matches!(e, FlattenError::ConflictingDerivative { .. })
                        }
                        Some("VariableMapShapeConflictError") => {
                            matches!(e, FlattenError::VariableMapShapeConflict { .. })
                        }
                        Some("EquationCountMismatchError") => {
                            e.code() == Some("equation_count_mismatch")
                        }
                        _ => true,
                    };
                    if !same_class {
                        failures.push(format!(
                            "{rel}: the oracle refuses it with {}, Rust with {e:?}",
                            entry["error"]
                        ));
                    }
                    if let Some(code) = entry["code"].as_str()
                        && e.code() != Some(code)
                    {
                        failures.push(format!(
                            "{rel}: the corpus pins the code {code}, Rust refuses with {:?}: {e}",
                            e.code()
                        ));
                    }
                }
            },
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `domain.element_type` survives flatten — pinned independently of the corpus.
///
/// `domain` is, per esm-libraries-spec §4.7.5 step 4, "the file's `domain`
/// section, unchanged" — `element_type` (float precision) and `array_type`
/// (array backend, e.g. `"CuArray"`) included.
///
/// HISTORY. Both fields used to be `null` for EVERY corpus case: the Python
/// oracle's `Domain` dataclass modelled neither, so it dropped them at load
/// (and its round trip was lossy too). Rust preserved them and was right, so
/// the comparison below skipped them and this test asserted the gap from both
/// sides. The oracle was fixed on 2026-08-24 and the corpus regenerated, so
/// `domain_passthrough_matches_the_corpus` now compares BOTH fields for all 19
/// cases. What survives here is the corpus-INDEPENDENT half, so the
/// pass-through stays pinned even if no corpus fixture declares the field.
#[test]
fn domain_element_type_survives_flatten() {
    let path = tests_dir().join("valid/model_only.esm");
    let file = load_path(&path).expect("load");
    let flat = flatten(&file).expect("flatten");
    assert_eq!(
        flat.domain.as_ref().and_then(|d| d.element_type.as_deref()),
        Some("Float32"),
        "valid/model_only.esm declares Float32; it must survive flatten"
    );
}

/// The whole `domain` record, compared for every case.
///
/// `element_type` / `array_type` were once exempt here because the oracle could
/// not represent them (see `domain_element_type_survives_flatten`). That gap is
/// closed, so all of `independent_variable`, `element_type` and `array_type` are
/// compared, along with the presence/absence of the section itself.
#[test]
fn domain_passthrough_matches_the_corpus() {
    let corpus = corpus();
    let mut failures = Vec::new();
    for case in corpus["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let file = load_path(tests_dir().join(case["fixture"].as_str().unwrap())).expect("load");
        let domain = flatten(&file)
            .unwrap_or_else(|e| panic!("{id}: flatten failed: {e:?}"))
            .domain;
        let want = &case["domain"];
        if want.is_null() {
            if domain.is_some() {
                failures.push(format!("{id}: oracle has no domain, Rust has one"));
            }
            continue;
        }
        let Some(domain) = domain else {
            failures.push(format!("{id}: oracle has a domain, Rust has none"));
            continue;
        };
        let got = domain.independent_variable.clone();
        let expect = want["independent_variable"].as_str().map(str::to_string);
        if got != expect {
            failures.push(format!(
                "{id}: domain.independent_variable rust={got:?} oracle={expect:?}"
            ));
        }
        let got_elem = domain.element_type.clone();
        let want_elem = want["element_type"].as_str().map(str::to_string);
        if got_elem != want_elem {
            failures.push(format!(
                "{id}: domain.element_type rust={got_elem:?} oracle={want_elem:?}"
            ));
        }
        let got_arr = domain.array_type.clone();
        let want_arr = want["array_type"].as_str().map(str::to_string);
        if got_arr != want_arr {
            failures.push(format!(
                "{id}: domain.array_type rust={got_arr:?} oracle={want_arr:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A reaction system's data-fed parameter is FETCHED, not merely classified.
///
/// `minimal_chemistry`'s `SimpleOzone.T` declares
/// `update: {kind: "data", source: "GEOSFP", from: {file_variable: "T"}}`, so
/// something has to read GEOSFP's `T` and bind it: `collect_loader_fields`
/// walks the flattened parameter map, which holds every component's
/// parameters, reaction systems' included.
#[test]
fn rust_fetches_reaction_system_data_bindings() {
    let file = load_path(tests_dir().join("valid/minimal_chemistry.esm")).expect("loads");
    let flat = flatten(&file).expect("flattens");

    let field = flat
        .loader_fields
        .iter()
        .find(|f| f.name == "SimpleOzone.T")
        .expect("the reaction system's data-fed parameter has a loader field");
    assert_eq!(field.owner, "SimpleOzone");
    assert_eq!(field.source, "GEOSFP");
    assert_eq!(field.file_variable, "T");

    // And it is classified DISCRETE, which is what the `update` block now
    // carried through lowering seeds (CONFORMANCE_SPEC §5.7.2).
    assert!(
        flat.discrete_parameters.contains_key("SimpleOzone.T"),
        "SimpleOzone.T must be discrete: {:?}",
        flat.discrete_parameters.keys().collect::<Vec<_>>()
    );
}

/// Each region takes the equation that writes the same elements
/// (esm-libraries-spec §4.7.1 step 3).
#[test]
fn definitions_in_regions_compose_region_by_region() {
    let file = load_path(tests_dir().join("coupling/compose_definitions_regions.esm"));
    let flat = flatten(&file.expect("loads")).expect("flattens");
    let written = equations(&flat);
    assert_eq!(written.len(), 2);
    let element = serde_json::json!({
        "lhs": {"op": "index", "args": ["A.w", 3]},
        "rhs": {"op": "+", "args": [6, 30]},
    });
    for side in ["lhs", "rhs"] {
        assert!(
            json_eq(&written[1][side], &canon(&element[side])),
            "{:?}",
            written[1]
        );
    }
}
