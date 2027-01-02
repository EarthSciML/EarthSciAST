//! Conformance tests for the out-of-line-expression-templates RFC (Option B,
//! reference-preserving expression templates): esm-spec §9.6.4 (rules 1-8),
//! §9.6.7 (new fixtures), §9.6.9 (validation discharge), §10.7 (flatten
//! registry merge). Mirrors the Julia reference suite
//! `EarthSciAST.jl/test/out_of_line_templates_test.jl` and drives the SAME
//! shared fixtures under `tests/conformance/expression_templates/`.

use earthsci_ast::extension::lower_expression_templates as oob;
use earthsci_ast::resolve_template_machinery;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// An observed unknown's defining expression: from esm 1.0.0 that is the RHS of
/// the equation whose LHS is the bare variable (esm-spec §6.3.1), not a field
/// on the variable.
fn obs_def<'a>(model: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    earthsci_ast::observed_definition_json(model, name)
        .unwrap_or_else(|| panic!("{name} has no defining equation"))
}

use crate::common;

/// A nested call's FAQ range parameter names an index set in the caller.
#[test]
#[cfg(all(not(target_arch = "wasm32"), feature = "solve"))]
fn nested_template_binding_uses_named_faq_range() {
    use earthsci_ast::{Compiler, ProblemOptions, esm_problem, observed_field};
    use serde_json::json;

    let mut doc = json!({
        "esm": "2.6.0",
        "metadata": {"name": "band_gather"},
        "index_sets": {
            "points": {"kind": "interval", "size": 4},
            "bands": {"kind": "interval", "size": 2}
        },
        "models": {"M": {
            "operators": {
                "band_gather": {"params": ["x", "band_of", "point_set"], "body": {
                    "op": "faq", "args": [], "output_idx": ["g"],
                    "ranges": {"g": {"from": "point_set"}},
                    "expr": {"op": "index", "args": ["x", {"op": "index", "args": ["band_of", "g"]}]}
                }},
                "scaled": {"params": ["scale", "values"], "body": {"op": "*", "args": ["scale", "values"]}}
            },
            "variables": {
                "band_of": {"type": "parameter", "units": "1", "shape": ["points"], "default": [1, 2, 2, 1]},
                "x": {"type": "parameter", "units": "1", "shape": ["bands"], "default": [0.5, 1.5]},
                "scale": {"type": "parameter", "units": "1", "shape": ["points"], "default": [2, 4, 6, 8]},
                "out": {"type": "unknown", "units": "1", "shape": ["points"]}
            },
            "equations": [{"lhs": "out", "rhs": {
                "op": "apply_operator", "args": [], "name": "scaled",
                "bindings": {"scale": "scale", "values": {
                    "op": "apply_operator", "args": [], "name": "band_gather",
                    "bindings": {"x": "x", "band_of": "band_of", "point_set": "points"}
                }}
            }}]
        }}
    });
    let check = |doc: &Value, expected: &[f64]| {
        for compiler in [Compiler::Native, Compiler::Interpreter] {
            let options = ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            };
            let problem = esm_problem(doc, (0.0, 0.0), options)
                .unwrap_or_else(|err| panic!("{compiler:?}: {err}"));
            let got = observed_field(&problem, "M.out").expect("observed field");
            assert_eq!(got.as_slice().unwrap(), expected, "{compiler:?}");
        }
    };
    // Both the referenced and inline FAQ supply named output axes to the lift.
    check(&doc, &[1.0, 6.0, 9.0, 4.0]);
    let mut inline = doc.clone();
    let model = &mut inline["models"]["M"];
    let mut faq = model["operators"]["band_gather"]["body"].clone();
    faq["ranges"]["g"]["from"] = json!("points");
    model["equations"][0]["rhs"]["bindings"]["values"] = faq;
    check(&inline, &[1.0, 6.0, 9.0, 4.0]);

    let mut inferred = doc.clone();
    inferred["index_sets"]["columns"] = json!({"kind": "interval", "size": 2});
    let variables = &mut inferred["models"]["M"]["variables"];
    variables["scale"]["shape"] = json!(["columns"]);
    variables["scale"]["default"] = json!([2, 4]);
    variables["out"].as_object_mut().unwrap().remove("shape");
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let options = ProblemOptions {
            compiler: Some(compiler),
            ..Default::default()
        };
        let problem = esm_problem(&inferred, (0.0, 0.0), options)
            .unwrap_or_else(|err| panic!("{compiler:?}: {err}"));
        let got = observed_field(&problem, "M.out").expect("observed field");
        assert_eq!(got.shape(), &[2, 4], "{compiler:?}");
        let expected = [[1.0, 3.0, 3.0, 1.0], [2.0, 6.0, 6.0, 2.0]];
        for (column, values) in expected.iter().enumerate() {
            for (point, &value) in values.iter().enumerate() {
                assert_eq!(got[[column, point]], value, "{compiler:?}");
            }
        }
    }

    doc["models"]["M"]["equations"][0]["rhs"]["bindings"]["scale"] = json!(2);
    check(&doc, &[1.0, 3.0, 3.0, 1.0]);
}

fn conf(dir: &str) -> PathBuf {
    common::repo_fixture("conformance/expression_templates").join(dir)
}

/// Option-B load: resolve_template_machinery + lower_expression_templates
/// (surviving references preserved). Mirrors the Julia `_load`.
fn load_b(
    dir: &str,
    fixture: &str,
) -> Result<Value, earthsci_ast::extension::diagnostic::DiagnosticError> {
    let p = conf(dir);
    let src = std::fs::read_to_string(p.join(fixture)).expect("read fixture");
    let raw: Value = serde_json::from_str(&src).expect("parse fixture");
    let resolved = resolve_template_machinery(&raw, &p, &BTreeMap::new())?;
    let mut loaded = resolved.unwrap_or(raw);
    oob::lower_expression_templates(&mut loaded)?;
    Ok(loaded)
}

/// emit_esm_string(emit_document(raw, dir)). Mirrors the Julia `_emit`.
fn emit(dir: &str, fixture: &str) -> String {
    let p = conf(dir);
    let src = std::fs::read_to_string(p.join(fixture)).expect("read fixture");
    let raw: Value = serde_json::from_str(&src).expect("parse fixture");
    let doc = oob::emit_document(&raw, &p).expect("emit_document");
    oob::emit_esm_string(&doc)
}

/// Normalize numbers (integral float -> int) recursively for structural compare
/// (JSON3 reads `0.0` as `0`; serde_json keeps it a float). Mirrors `_normj`.
fn normj(v: &Value) -> Value {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64()
                && !n.is_i64()
                && !n.is_u64()
                && f.is_finite()
                && f.fract() == 0.0
            {
                return Value::Number(serde_json::Number::from(f as i64));
            }
            v.clone()
        }
        Value::Array(a) => Value::Array(a.iter().map(normj).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), normj(x))).collect()),
        _ => v.clone(),
    }
}

/// [`normj`], plus a canonical ORDER for each model's `equations` array.
///
/// The expansion pass never reorders equations, so a mismatch in their order is
/// a property of the fixture/golden pair rather than of the expansion — and two
/// shared goldens (`faq_int_ratio_golden`, `import_rebind_keyed_factors`)
/// list the equations esm 1.0.0 moved out of `variables[..].expression` in a
/// different order from the fixture they were generated from. Comparing the
/// equation SET keeps every byte of content pinned while leaving that ordering
/// discrepancy to be fixed centrally (see the port report's SHARED FILE CHANGES
/// NEEDED).
fn canon_models(v: &Value) -> Value {
    let mut out = normj(v);
    if let Value::Object(models) = &mut out {
        for model in models.values_mut() {
            if let Some(Value::Array(eqs)) = model.get_mut("equations") {
                eqs.sort_by_key(|e| e.to_string());
            }
        }
    }
    out
}

fn is_apply(v: &Value) -> bool {
    v.get("op").and_then(|o| o.as_str()) == Some("apply_operator")
}

// ---------------------------------------------------------------------------
// BRIDGE GATE (esm-spec §9.6.7, RFC §12 gate 1): Expand(load_string(fixture)) is
// structurally equal to the existing expanded*.esm oracle. The 21 goldens are
// NOT regenerated — they are the Option-A image `expand` must reproduce.
// ---------------------------------------------------------------------------
#[test]
fn bridge_expand_equals_expanded_oracle() {
    let cases: &[(&str, &str, &str)] = &[
        ("faq_int_ratio_golden", "fixture.esm", "expanded.esm"),
        ("arrhenius_smoke", "fixture.esm", "expanded.esm"),
        ("constrained_match_scope", "fixture.esm", "expanded.esm"),
        (
            "coupling_transform_expression",
            "fixture.esm",
            "expanded.esm",
        ),
        ("fixpoint_nested_deriv", "fixture.esm", "expanded.esm"),
        ("godunov_beats_inner_deriv", "fixture.esm", "expanded.esm"),
        ("import_diamond", "fixture.esm", "expanded.esm"),
        (
            "import_order_determinism",
            "fixture_import_order.esm",
            "expanded_import_order.esm",
        ),
        (
            "import_order_determinism",
            "fixture_priority_override.esm",
            "expanded_priority_override.esm",
        ),
        ("import_rebind_keyed_factors", "fixture.esm", "expanded.esm"),
        ("import_rename_diamond", "fixture.esm", "expanded.esm"),
        ("import_rename_integral_axis", "fixture.esm", "expanded.esm"),
        ("import_rename_two_instances", "fixture.esm", "expanded.esm"),
        ("import_smoke", "fixture.esm", "expanded.esm"),
        (
            "import_where_rename_two_instances",
            "fixture.esm",
            "expanded.esm",
        ),
        (
            "metaparam_axis_name_collision",
            "fixture.esm",
            "expanded.esm",
        ),
        (
            "per_variable_scheme_literal_args",
            "fixture.esm",
            "expanded.esm",
        ),
        ("scalar_field_param", "fixture.esm", "expanded.esm"),
        ("ranges_param", "fixture.esm", "expanded.esm"),
        ("ranges_from_param", "fixture.esm", "expanded.esm"),
        ("shadowed_match_scope", "fixture.esm", "expanded.esm"),
        ("where_reads_variables", "fixture.esm", "expanded.esm"),
        ("two_div_two_meshes", "fixture.esm", "expanded.esm"),
    ];
    for (dir, fix, gold) in cases {
        let mut loaded = load_b(dir, fix).unwrap_or_else(|e| panic!("[{dir}] load: {e}"));
        oob::expand(&mut loaded).unwrap_or_else(|e| panic!("[{dir}] expand: {e}"));
        let golden: Value =
            serde_json::from_str(&std::fs::read_to_string(conf(dir).join(gold)).unwrap()).unwrap();
        for key in ["models", "reaction_systems", "coupling", "index_sets"] {
            assert_eq!(
                loaded.get(key).map(canon_models),
                golden.get(key).map(canon_models),
                "[{dir}] bridge key {key} mismatch"
            );
        }
    }
}

/// Expand determinism (§9.6.4 rule 2) + non-destructive load: two expansions of
/// the same load are structurally identical, and the loaded view still carries
/// the surviving reference.
#[test]
fn expand_is_deterministic_and_load_non_destructive() {
    let loaded = load_b("import_smoke", "fixture.esm").unwrap();
    let mut a = loaded.clone();
    let mut b = loaded.clone();
    oob::expand(&mut a).unwrap();
    oob::expand(&mut b).unwrap();
    assert_eq!(normj(&a), normj(&b));
    // The un-expanded load still carries a surviving reference: the rule's
    // firing wrote a reference to the rule (esm-spec §9.6.3 constraint 7).
    let mk = &loaded["models"]["Advection"]["equations"][0]["rhs"]["args"][1];
    assert!(is_apply(mk));
}

// ---------------------------------------------------------------------------
// emit_materialized_registry (§9.6.4 rule 5, §9.6.7)
// ---------------------------------------------------------------------------
#[test]
fn emit_materialized_registry_imports_gone_stencils_materialized() {
    let s = emit("emit_materialized_registry", "fixture.esm");
    assert_eq!(
        s,
        std::fs::read_to_string(conf("emit_materialized_registry").join("emitted.esm")).unwrap()
    );
    let doc: Value = serde_json::from_str(&s).unwrap();
    let adv = &doc["models"]["Advection"];
    // Rule 8's stamp is a MINIMUM ("a consumer needs at least this"), so it only
    // ever raises: a source already above the floor keeps its own version
    // rather than being restamped to whatever the library currently
    // implements. esm 2.4.0: an emitted document writes `operators` /
    // `apply_operator`, so the floor is 2.4.0 (esm-spec §9.6.5), above this
    // 1.1.0 fixture's own. The literal is also what the byte comparison
    // against `emitted.esm` two lines up already requires.
    assert_eq!(doc["esm"], "2.4.0");
    assert!(adv.get("operator_imports").is_none()); // imports consumed
    let reg = adv["operators"].as_object().unwrap();
    let keys: std::collections::HashSet<&str> = reg.keys().map(String::as_str).collect();
    // The firing wrote a reference to its rule, which materializes match-less
    // (esm-spec §9.6.3 constraint 7, §9.6.4 rule 5).
    assert_eq!(
        keys,
        [
            "central_D_lon_interior",
            "central_D_lon_zero_grad_bc",
            "dlon_deg"
        ]
        .into_iter()
        .collect()
    );
    assert!(reg["central_D_lon_zero_grad_bc"].get("match").is_none());
    let site = &adv["equations"][0]["rhs"]["args"][1];
    assert!(is_apply(site) && site["name"] == "central_D_lon_zero_grad_bc");
    let interior = &reg["central_D_lon_zero_grad_bc"]["body"]["values"][0];
    assert!(is_apply(interior) && interior["name"] == "central_D_lon_interior");
}

// ---------------------------------------------------------------------------
// emit_rename_dotted_keys (§9.6.4 rule 5, §7.5.6 dotted keys)
// ---------------------------------------------------------------------------
#[test]
fn emit_rename_dotted_keys_on_disk() {
    let s = emit("emit_rename_dotted_keys", "fixture.esm");
    assert_eq!(
        s,
        std::fs::read_to_string(conf("emit_rename_dotted_keys").join("emitted.esm")).unwrap()
    );
    let doc: Value = serde_json::from_str(&s).unwrap();
    let reg = doc["models"]["TwoGrids"]["operators"].as_object().unwrap();
    let keys: std::collections::HashSet<&str> = reg.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "fine.dx",
            "coarse.dx",
            "fine.central_D_x",
            "coarse.central_D_x"
        ]
        .into_iter()
        .collect()
    );
    let isets: std::collections::HashSet<&str> = doc["index_sets"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(isets, ["fine.x", "coarse.x"].into_iter().collect());
}

// ---------------------------------------------------------------------------
// rewrite_in_template_body (§9.6.4 rule 3, §9.6.7; formerly
// eager_target_bearing): both references survive; the `central` rule rewrites
// `deriv_c`'s body in place to a reference to itself.
// ---------------------------------------------------------------------------
#[test]
fn rewrite_in_template_body_rules_rewrite_the_body_both_references_survive() {
    let loaded = load_b("rewrite_in_template_body", "fixture.esm").unwrap();
    let model = &loaded["models"]["m"];
    let deager = normj(obs_def(model, "d_eager"));
    assert!(is_apply(&deager["args"][0]) && deager["args"][0]["name"] == "deriv_c");
    let body = normj(&model["operators"]["deriv_c"]["body"]);
    assert!(is_apply(&body) && body["name"] == "central");
    assert_eq!(body["bindings"], serde_json::json!({"f": "f"}));
    assert!(model["operators"]["central"].get("match").is_none());
    let dsurv = normj(obs_def(model, "d_survive"));
    assert!(is_apply(&dsurv["args"][0]) && dsurv["args"][0]["name"] == "scale_c");
    assert_eq!(
        emit("rewrite_in_template_body", "fixture.esm"),
        std::fs::read_to_string(conf("rewrite_in_template_body").join("emitted.esm")).unwrap()
    );
}

/// The parts of a document an expanded golden pins, numbers normalized.
fn core(d: &Value) -> BTreeMap<String, Value> {
    ["models", "reaction_systems", "coupling", "index_sets"]
        .into_iter()
        .filter_map(|k| d.get(k).map(|v| (k.to_string(), normj(v))))
        .collect()
}

// ---------------------------------------------------------------------------
// Rules write references (CONFORMANCE_SPEC §5.60; esm-spec §9.6.3 constraint
// 7, §9.6.4 rule 3): both goldens — the emitted form byte for byte, and
// Expand(load) against the expanded oracle — and the two rejected depth cases.
// ---------------------------------------------------------------------------
#[test]
fn rules_write_references_emitted_and_expanded_goldens() {
    for (dir, fix, emitted, expanded) in [
        (
            "rewrite_in_template_body",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
        (
            "rule_writes_reference",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
        (
            "template_instance_variants",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
        (
            "rewrite_shared_by_unreached_entry",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
        (
            "opacity_rule_replacement",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
        (
            "rewrite_depth_through_bodies",
            "chain_depth_64.esm",
            "emitted_chain_depth_64.esm",
            "expanded_chain_depth_64.esm",
        ),
        // Coupling transforms keep their references (esm-spec §10.4); the
        // receiving component's block materializes what they name.
        (
            "coupling_transform_expression",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
        (
            "coupling_transform_rule_and_import",
            "fixture.esm",
            "emitted.esm",
            "expanded.esm",
        ),
    ] {
        assert_eq!(
            emit(dir, fix),
            std::fs::read_to_string(conf(dir).join(emitted)).unwrap(),
            "[{dir}/{fix}] emitted golden"
        );
        // Emit then load is a fixed point: the emitted form reloads and re-emits
        // byte for byte. For the depth-64 chain this holds only because the
        // body-nesting bound equals MAX_REWRITE_PASSES (esm-spec §9.7.3): its
        // emitted form is a 64-template body-reference chain.
        assert_eq!(
            emit(dir, emitted),
            std::fs::read_to_string(conf(dir).join(emitted)).unwrap(),
            "[{dir}/{emitted}] emit then load is not a fixed point"
        );
        let mut loaded = load_b(dir, fix).unwrap_or_else(|e| panic!("[{dir}/{fix}] load: {e}"));
        oob::expand(&mut loaded).unwrap_or_else(|e| panic!("[{dir}/{fix}] expand: {e}"));
        let golden: Value =
            serde_json::from_str(&std::fs::read_to_string(conf(dir).join(expanded)).unwrap())
                .unwrap();
        assert_eq!(
            core(&loaded),
            core(&golden),
            "[{dir}/{fix}] expanded golden"
        );
    }
    // Variants are numbered by canonical bytes and each call site re-pointed.
    let loaded = load_b("template_instance_variants", "fixture.esm").unwrap();
    let m = &loaded["models"]["m"];
    assert_eq!(obs_def(m, "du")["name"], "ddx.variant1");
    assert_eq!(obs_def(m, "dv")["name"], "ddx.variant2");
    assert_eq!(m["operators"]["ddx.variant1"]["body"]["name"], "central_1d");
    // A leaf-bodied rule writes its leaf.
    let loaded = load_b("rule_writes_reference", "fixture.esm").unwrap();
    assert_eq!(
        normj(obs_def(&loaded["models"]["m"], "e")),
        serde_json::json!({"op": "*", "args": [0.25, "b"]})
    );
    // Nontermination detected through bodies, and the depth bound.
    for (dir, fix, errf) in [
        ("rewrite_depth_through_bodies", "fixture.esm", "error.json"),
        (
            "rewrite_depth_through_bodies",
            "chain_depth_65.esm",
            "error_chain_depth_65.json",
        ),
    ] {
        let want: Value =
            serde_json::from_str(&std::fs::read_to_string(conf(dir).join(errf)).unwrap()).unwrap();
        let got = load_b(dir, fix).map(|_| ()).map_err(|e| e.code.to_string());
        assert_eq!(
            got,
            Err(want["code"].as_str().unwrap().to_string()),
            "[{dir}/{fix}]"
        );
    }
}

/// Each level of a chain of references is lowered from inside the level above
/// it, so the stack a build takes grows with the depth, and the deepest chain
/// the format allows has to fit in a thread's default stack of 2 MiB. It is
/// built on 1 MiB as well, what a WebAssembly module has, so that a change that
/// makes a level dearer fails here while 2 MiB is still enough.
///
/// Each size runs in a process of its own: a thread can be given the larger
/// stack of a finished one, and the result would then depend on the tests that
/// ran before.
#[test]
#[cfg(all(not(target_arch = "wasm32"), feature = "solve"))]
fn depth_64_chain_lowers_on_a_two_mib_stack() {
    const STACK_KIB: &str = "EARTHSCI_TEST_CHAIN_STACK_KIB";
    if let Ok(kib) = std::env::var(STACK_KIB) {
        let bytes = 1024 * kib.parse::<usize>().expect("a number of KiB");
        return std::thread::Builder::new()
            .stack_size(bytes)
            .spawn(solve_the_depth_64_chain)
            .expect("start the worker")
            .join()
            .expect("the depth-64 worker succeeds");
    }
    for (kib, otherwise) in [
        (2048, "the deepest chain does not build on a default stack"),
        (
            1024,
            "the deepest chain still builds on a default stack (2048 KiB), but a level of it \
             takes more stack than before: see `TapeBuilder::lower_call_in`",
        ),
    ] {
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(module_path!(), "::depth_64_chain_lowers_on_a_two_mib_stack")
                    .split_once("::")
                    .unwrap()
                    .1,
            ])
            .env(STACK_KIB, kib.to_string())
            .output()
            .expect("run this test in a process of its own");
        let (out, err) = (
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr),
        );
        assert!(
            run.status.success() && out.contains("1 passed"),
            "on a stack of {kib} KiB: {otherwise}\n{out}\n{err}"
        );
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "solve"))]
fn solve_the_depth_64_chain() {
    use earthsci_ast::{
        Compiler, ProblemOptions, SolveOptions, esm_problem, observed_trajectory, solve,
    };

    let path = conf("rewrite_depth_through_bodies").join("chain_depth_64.esm");
    let file = earthsci_ast::load_path(path).expect("load the depth-64 model");
    let options = ProblemOptions {
        compiler: Some(Compiler::Native),
        ..Default::default()
    };
    let problem = esm_problem(&file, (0.0, 1.0), options).expect("compile the depth-64 model");
    let solution = solve(&problem, &SolveOptions::default()).expect("solve the depth-64 model");
    let y = observed_trajectory(&problem, &solution, "m.y").expect("read the nested observed m.y");
    assert_eq!(y[0], 1.0); // y = 2*u and u starts at 0.5.
}

/// unlowered_in_template_body (esm-spec §9.6.3 constraint 6, §9.6.4 rule 3):
/// the document loads with the reference to `ddy` surviving and its body
/// unrewritten (emitted.esm); building it is refused with `unlowered_operator`.
#[test]
fn unlowered_in_template_body_loads_and_is_refused_at_build() {
    assert_eq!(
        emit("unlowered_in_template_body", "fixture.esm"),
        std::fs::read_to_string(conf("unlowered_in_template_body").join("emitted.esm")).unwrap()
    );
    let want: Value = serde_json::from_str(
        &std::fs::read_to_string(conf("unlowered_in_template_body").join("error.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(want["code"], "unlowered_operator");
    let file = earthsci_ast::load_path(conf("unlowered_in_template_body").join("fixture.esm"))
        .expect("loading is permissive");
    let flat = earthsci_ast::flatten(&file).expect("flatten");
    let e = earthsci_ast::extension::flatten::reject_unlowered_operators(&flat)
        .expect_err("unlowered D refused");
    assert!(e.to_string().contains("unlowered_operator"), "{e}");
}

// ---------------------------------------------------------------------------
// opacity_negative (§9.6.4 rule 4): compound pattern MUST NOT fire across a
// surviving-reference boundary.
// ---------------------------------------------------------------------------
#[test]
fn opacity_negative_compound_does_not_see_through_reference() {
    let loaded = load_b("opacity_negative", "fixture.esm").unwrap();
    let flux = normj(
        earthsci_ast::observed_definition_json(&loaded["models"]["m"], "flux")
            .expect("flux defining equation"),
    );
    // A spatial `D` is read as `partial` (esm-spec §4.2).
    assert_eq!(flux["op"], "partial"); // compound did NOT fire (no marker 999)
    assert!(is_apply(&flux["args"][0])); // its arg is the surviving reference
    assert_eq!(flux["args"][0]["name"], "flux_prod");
    assert_eq!(
        emit("opacity_negative", "fixture.esm"),
        std::fs::read_to_string(conf("opacity_negative").join("emitted.esm")).unwrap()
    );
}

// ---------------------------------------------------------------------------
// opacity_priority_shadowing (§9.6.4 rule 4): the silent divergence — the
// high-priority compound rule does NOT fire; a lower-priority generic rule
// DOES, binding the surviving reference whole.
// ---------------------------------------------------------------------------
#[test]
fn opacity_priority_shadowing_generic_fires_compound_silently_does_not() {
    let loaded = load_b("opacity_priority_shadowing", "fixture.esm").unwrap();
    let flux = normj(
        earthsci_ast::observed_definition_json(&loaded["models"]["m"], "flux")
            .expect("flux defining equation"),
    );
    // The generic rule fired and wrote a reference to itself (esm-spec §9.6.3
    // constraint 7), binding the surviving reference WHOLE.
    assert!(is_apply(&flux) && flux["name"] == "generic");
    assert!(is_apply(&flux["bindings"]["f"]));
    assert_eq!(flux["bindings"]["f"]["name"], "flux_prod");
    // generic marker (NOT compound 999)
    assert_eq!(
        normj(&loaded["models"]["m"]["operators"]["generic"]["body"])["args"][0],
        1
    );
    assert_eq!(
        emit("opacity_priority_shadowing", "fixture.esm"),
        std::fs::read_to_string(conf("opacity_priority_shadowing").join("emitted.esm")).unwrap()
    );
}

// ---------------------------------------------------------------------------
// flatten_registry_merge (§9.6.4 rule 7, §10.7): dedup + owner-path rename.
// ---------------------------------------------------------------------------
#[test]
fn flatten_registry_merge_dedup_and_collision_rename() {
    let loaded = load_b("flatten_registry_merge", "fixture.esm").unwrap();
    let (root, merged) = oob::flatten_template_registries(&loaded);
    let keys: std::collections::HashSet<&str> = merged.keys().map(String::as_str).collect();
    assert_eq!(keys, ["sten", "A.s", "B.s"].into_iter().collect());
    assert_eq!(
        normj(&merged["sten"]["body"]),
        serde_json::json!({"op": "*", "args": [2, "f"]})
    );
    // references rewritten in lockstep
    assert_eq!(
        earthsci_ast::observed_definition_json(&root["models"]["A"], "za")
            .expect("za defining equation")["name"],
        "A.s"
    );
    assert_eq!(
        earthsci_ast::observed_definition_json(&root["models"]["B"], "zb")
            .expect("zb defining equation")["name"],
        "B.s"
    );
    assert_eq!(
        earthsci_ast::observed_definition_json(&root["models"]["A"], "ya")
            .expect("ya defining equation")["name"],
        "sten"
    );
    assert_eq!(
        earthsci_ast::observed_definition_json(&root["models"]["B"], "yb")
            .expect("yb defining equation")["name"],
        "sten"
    );
    // per-component blocks surrendered to the merged registry
    assert!(root["models"]["A"].get("operators").is_none());
    assert!(root["models"]["B"].get("operators").is_none());
}

/// The `name` of every `apply_expression_template` node in `v`, document order.
/// Local twin of the crate-private `collect_apply_names`.
fn apply_names(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => {
                if o.get("op").and_then(|x| x.as_str()) == Some("apply_operator")
                    && let Some(n) = o.get("name").and_then(|x| x.as_str())
                {
                    out.push(n.to_string());
                }
                o.values().for_each(|x| walk(x, out));
            }
            _ => {}
        }
    }
    walk(v, &mut out);
    out
}

// ---------------------------------------------------------------------------
// flatten_registry_merge_transitive (§9.6.4 rule 7, §10.7): TWO models in ONE
// document import the same rule library. `interior_stencil` folds differently
// per model (B rebinds its free `inv_dx`) and collides; the byte-identical
// `outer_stencil` that REFERENCES it must collide too — a single deduped
// `outer_stencil` would carry a reference the merged registry no longer holds,
// and expansion would fail with `operator_unknown_definition`
// naming a transitively imported stencil no model ever mentioned.
// ---------------------------------------------------------------------------
#[test]
fn flatten_registry_merge_transitive_collisions_propagate() {
    let loaded = load_b("flatten_registry_merge_transitive", "fixture.esm").unwrap();
    let (root, merged) = oob::flatten_template_registries(&loaded);
    let keys: std::collections::HashSet<&str> = merged.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "A.interior_stencil",
            "A.outer_stencil",
            "A.d_x_rule",
            "B.interior_stencil",
            "B.outer_stencil",
            "B.d_x_rule"
        ]
        .into_iter()
        .collect()
    );
    // The rule's firing wrote a reference to the rule (esm-spec §9.6.3
    // constraint 7), whose body references the wrapper: it renames with it.
    assert_eq!(
        apply_names(&merged["A.d_x_rule"]["body"]),
        ["A.outer_stencil"]
    );
    assert_eq!(
        apply_names(&merged["B.d_x_rule"]["body"]),
        ["B.outer_stencil"]
    );
    // Each owner's wrapper reaches its OWN leaf, never the other model's.
    assert_eq!(
        apply_names(&merged["A.outer_stencil"]["body"]),
        ["A.interior_stencil"]
    );
    assert_eq!(
        apply_names(&merged["B.outer_stencil"]["body"]),
        ["B.interior_stencil"]
    );
    // Component reference sites follow in lockstep.
    assert_eq!(
        apply_names(&root["models"]["A"]["equations"]),
        ["A.d_x_rule"]
    );
    assert_eq!(
        apply_names(&root["models"]["B"]["equations"]),
        ["B.d_x_rule"]
    );
    // Nothing dangles: every surviving reference resolves in the merged registry.
    for decl in merged.values() {
        for r in apply_names(decl) {
            assert!(merged.contains_key(&r), "dangling registry reference {r}");
        }
    }
    for m in ["A", "B"] {
        for r in apply_names(&root["models"][m]["equations"]) {
            assert!(merged.contains_key(&r), "dangling component reference {r}");
        }
    }
}

// ---------------------------------------------------------------------------
// flatten_registry_merge_transitive/fixture_twins.esm (§9.6.4 rule 7, §10.7):
// the CLOSING PRECONDITION, with both halves pinned side by side. Two
// byte-identical models import the same rule library; `interior_stencil`'s
// body references the free name `inv_dx`, which is a model-local parameter and
// so denotes a DIFFERENT variable in each.
//
// - `flatten_template_registries` is the UNION half only, over the
//   un-namespaced component view: identical bodies dedupe under their bare
//   names, and the bodies keep their free `inv_dx`.
// - the executing `flatten` composes the §10.7 CLOSING with that merge:
//   `inv_dx` becomes a parameter of `interior_stencil` (and, through the
//   nested references, of `outer_stencil` and `d_x_rule`), which each model's
//   references bind to its own `A.inv_dx` / `B.inv_dx`. The closed bodies are
//   identical and are kept once, correct for both models. (This binding
//   expands every reference at load, so its flattened equations carry no
//   reference whose bindings could be checked; the Julia twin of this test
//   checks them.)
// ---------------------------------------------------------------------------
#[test]
fn flatten_registry_merge_is_the_union_half_only() {
    let loaded = load_b("flatten_registry_merge_transitive", "fixture_twins.esm").unwrap();
    let (root, merged) = oob::flatten_template_registries(&loaded);
    // Step-4 answer on identical (unscoped) bodies: dedup under the bare names.
    let keys: std::collections::HashSet<&str> = merged.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["interior_stencil", "outer_stencil", "d_x_rule"]
            .into_iter()
            .collect()
    );
    assert_eq!(
        apply_names(&merged["outer_stencil"]["body"]),
        ["interior_stencil"]
    );
    assert_eq!(apply_names(&root["models"]["A"]["equations"]), ["d_x_rule"]);
    assert_eq!(apply_names(&root["models"]["B"]["equations"]), ["d_x_rule"]);
    // Nothing dangles at this layer.
    for decl in merged.values() {
        for r in apply_names(decl) {
            assert!(merged.contains_key(&r), "dangling registry reference {r}");
        }
    }
    // The carried body's free variable is NOT component-scoped by this surface:
    // `inv_dx`, not `A.inv_dx`. Scoping belongs to the caller that namespaces.
    let body = merged["interior_stencil"]["body"].to_string();
    assert!(body.contains("\"inv_dx\""), "{body}");
    assert!(
        !body.contains("A.inv_dx") && !body.contains("B.inv_dx"),
        "{body}"
    );

    // closing ∘ merge: one closed entry per template, `inv_dx` a parameter of
    // each.
    let flat = earthsci_ast::flatten(
        &earthsci_ast::load_path(
            conf("flatten_registry_merge_transitive").join("fixture_twins.esm"),
        )
        .expect("load"),
    )
    .expect("flatten");
    let keys: std::collections::HashSet<&str> =
        flat.template_registry.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["interior_stencil", "outer_stencil", "d_x_rule"]
            .into_iter()
            .collect()
    );
    for (name, decl) in &flat.template_registry {
        let params = decl["params"].as_array().expect("params");
        assert!(params.iter().any(|p| p == "inv_dx"), "{name}: {decl}");
    }
}

// ---------------------------------------------------------------------------
// Idempotency property (RFC §12 gate 2): emit ∘ load is a byte-wise fixed
// point. Runs over EVERY conformance `fixture*.esm` that emits successfully
// (error fixtures are skipped by construction — they never emit).
// ---------------------------------------------------------------------------
#[test]
fn emit_load_byte_wise_fixed_point_all_fixtures() {
    let base = common::repo_fixture("conformance/expression_templates");
    let mut failed = Vec::new();
    let mut checked = 0usize;
    for entry in std::fs::read_dir(&base).expect("read conformance dir") {
        let dir = entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let dname = dir.file_name().unwrap().to_string_lossy().to_string();
        for f in std::fs::read_dir(&dir).unwrap() {
            let fp = f.unwrap().path();
            let fname = fp.file_name().unwrap().to_string_lossy().to_string();
            if !(fname.starts_with("fixture") && fname.ends_with(".esm")) {
                continue;
            }
            let src = std::fs::read_to_string(&fp).unwrap();
            let raw: Value = match serde_json::from_str(&src) {
                Ok(v) => v,
                Err(_) => continue,
            };
            // First emit; if the fixture is an error/invalid fixture it will
            // fail to load — skip it (idempotency is a property of emittable
            // documents).
            let s1 = match oob::emit_document(&raw, &dir) {
                Ok(d) => oob::emit_esm_string(&d),
                Err(_) => continue,
            };
            let raw2: Value = serde_json::from_str(&s1).expect("re-parse emitted");
            let s2 = oob::emit_esm_string(
                &oob::emit_document(&raw2, &dir).expect("re-emit emitted document"),
            );
            let key = format!("{dname}/{fname}");
            if s1 != s2 {
                failed.push(key);
            }
            checked += 1;
        }
    }
    assert!(failed.is_empty(), "idempotency failed for {failed:?}");
    assert!(
        checked >= 15,
        "expected many emittable fixtures, got {checked}"
    );
}
