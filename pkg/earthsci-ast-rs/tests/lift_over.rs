//! esm-spec §4.7 "Lifting a mounted component over index sets" (`lift_over`,
//! issue #865): a column component over `lev`, mounted with
//! `"lift_over": ["x", "y"]`, is evaluated independently in every `(x, y)`
//! column. The fixtures are `tests/conformance/lift_over/`; `host.esm`'s own
//! inline test pins every observed at every cell. This pins the states: the
//! lifted right-hand side, at every cell and under both compilers, is bit for
//! bit the column component's right-hand side evaluated alone on that
//! column's inputs. And the refusals.
#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, load_path, load_string, rhs_program};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common;

fn fixture(name: &str) -> PathBuf {
    common::repo_fixture("conformance/lift_over").join(name)
}

/// The right-hand side at the initial state, by state name, in layout order
/// (column-major over each state's shape, first index fastest).
fn rhs(file: &earthsci_ast::EsmFile, compiler: Compiler) -> HashMap<String, Vec<f64>> {
    rhs_with_inputs(file, compiler, &[])
}

fn rhs_with_inputs(
    file: &earthsci_ast::EsmFile,
    compiler: Compiler,
    inputs: &[(&str, &[f64])],
) -> HashMap<String, Vec<f64>> {
    let opts = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    let prob = esm_problem(file, (0.0, 1.0), opts).expect("esm_problem");
    let prog = rhs_program(&prob).expect("rhs_program");
    // The state in the program's own layout: `y` starts at its default 1.0
    // and `z` at 0.0 in every cell. (`initial_state` orders by the
    // Problem's `var_map`, which need not be the program's block order.)
    let mut u = vec![0.0; prog.n_states()];
    for b in prog.state_layout() {
        let n: usize = b.shape.iter().product::<usize>().max(1);
        let block = &mut u[b.flat_offset..b.flat_offset + n];
        if let Some((_, values)) = inputs.iter().find(|(name, _)| *name == b.name) {
            block.copy_from_slice(values);
        } else if b.name == "Col.y" {
            block.fill(1.0);
        }
    }
    let p = prog.parameter_vector(&HashMap::new()).expect("parameters");
    let fs = prog.default_forcing();
    let mut ws = prog.new_workspace();
    let mut du = vec![0.0; prog.n_states()];
    prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
        .expect("eval");
    let mut out = HashMap::new();
    for b in prog.state_layout() {
        let n: usize = b.shape.iter().product::<usize>().max(1);
        out.insert(
            b.name.clone(),
            du[b.flat_offset..b.flat_offset + n].to_vec(),
        );
    }
    out
}

fn host_inputs() -> (serde_json::Value, serde_json::Value) {
    let host: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("host.esm")).unwrap()).unwrap();
    let vars = &host["models"]["Host"]["variables"];
    (vars["F"]["default"].clone(), vars["T"]["default"].clone())
}

/// The column document alone, its inputs set to column `(i, j)` of the host.
fn column_alone(
    f: &serde_json::Value,
    t: &serde_json::Value,
    i: usize,
    j: usize,
) -> earthsci_ast::EsmFile {
    let mut col: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("column.esm")).unwrap()).unwrap();
    let vars = &mut col["models"]["Col"]["variables"];
    vars["a"]["default"] = f[i][j].clone();
    vars["T0"]["default"] = t[i][j].clone();
    load_string(&col.to_string()).expect("column loads alone")
}

#[test]
fn every_lifted_column_is_the_column_alone_bit_for_bit() {
    let (f, t) = host_inputs();
    let lifted_file = load_path(fixture("host.esm")).expect("host loads");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let lifted = rhs(&lifted_file, compiler);
        let y = &lifted["Col.y"];
        let z = &lifted["Col.z"];
        assert_eq!(y.len(), 12);
        assert_eq!(z.len(), 4);
        for i in 0..2 {
            for j in 0..2 {
                let alone = rhs(&column_alone(&f, &t, i, j), compiler);
                for k in 0..3 {
                    let got = y[i + 2 * j + 4 * k];
                    let want = alone["Col.y"][k];
                    assert_eq!(
                        got.to_bits(),
                        want.to_bits(),
                        "{compiler:?} y[{i},{j},{k}]: {got} vs {want}"
                    );
                }
                let got = z[i + 2 * j];
                let want = alone["Col.z"][0];
                assert_eq!(got.to_bits(), want.to_bits(), "{compiler:?} z[{i},{j}]");
            }
        }
    }
}

/// The edge is consumed at load: the emitted document carries the lifted
/// component with its shapes, and no `lift_over`.
#[test]
fn the_lift_does_not_survive_emit() {
    let file = load_path(fixture("host.esm")).expect("host loads");
    let text = earthsci_ast::to_json(&file).expect("emit");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(v["models"]["Col"].get("lift_over").is_none());
    assert!(v["models"]["Col"].get("ref").is_none());
    assert_eq!(
        v["models"]["Col"]["variables"]["y"]["shape"],
        serde_json::json!(["x", "y", "lev"])
    );
    assert_eq!(
        v["models"]["Col"]["subsystems"]["par"]["variables"]["kfac"]["shape"],
        serde_json::json!(["x", "y"])
    );
}

#[test]
fn computed_faq_operand_matches_its_index_base_in_each_column() {
    for singleton in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().join("computed-host.esm");
        std::fs::copy(fixture("computed-host.esm"), &host).unwrap();
        let mut column: Value =
            serde_json::from_slice(&std::fs::read(fixture("computed-column.esm")).unwrap())
                .unwrap();
        if singleton {
            let outer = &mut column["models"]["Col"]["equations"][0]["rhs"];
            outer["args"][0]["output_idx"]
                .as_array_mut()
                .unwrap()
                .push(json!(1));
            let gather = outer["expr"]["args"].as_array_mut().unwrap();
            gather[0]["output_idx"]
                .as_array_mut()
                .unwrap()
                .push(json!(1));
            gather.push(json!(1));
        }
        std::fs::write(dir.path().join("computed-column.esm"), column.to_string()).unwrap();
        assert_computed_column(&load_path(host).expect("lift computed operand"));
    }
}

fn assert_computed_column(file: &earthsci_ast::EsmFile) {
    let emitted: Value = serde_json::from_str(&earthsci_ast::to_json(file).unwrap()).unwrap();
    let outer = &emitted["models"]["Col"]["equations"][0]["rhs"];
    assert_eq!(outer["args"][0], outer["expr"]["args"][0]);
    assert_eq!(outer["args"][0]["args"], json!(["u", "scale"]));

    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let options = ProblemOptions {
            compiler: Some(compiler),
            ..Default::default()
        };
        let prob = esm_problem(file, (0.0, 1.0), options).unwrap();
        let prog = rhs_program(&prob).unwrap();
        let u = earthsci_ast::initial_state(&prob).unwrap();
        let p = prog.parameter_vector(&HashMap::new()).unwrap();
        let mut du = vec![0.0; u.len()];
        prog.eval_into(
            &u,
            &[],
            &p,
            0.0,
            &prog.default_forcing(),
            &mut du,
            &mut prog.new_workspace(),
        )
        .unwrap();
        assert_eq!(du, [2.0, 3.0, 4.0, 6.0, 6.0, 9.0], "{compiler:?}");
    }
}

fn host_with_lift(lift: serde_json::Value) -> String {
    let mut host: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("host.esm")).unwrap()).unwrap();
    host["models"]["Col"]["lift_over"] = lift;
    host["models"]["Col"]["ref"] =
        serde_json::Value::String(fixture("column.esm").to_string_lossy().into_owned());
    host.to_string()
}

#[test]
fn lifting_over_the_components_own_axis_is_refused() {
    let err = load_string(&host_with_lift(serde_json::json!(["x", "lev"]))).unwrap_err();
    assert!(err.to_string().contains("lift_over_invalid"), "{err}");
}

#[test]
fn a_repeated_lift_axis_is_refused() {
    let err = load_string(&host_with_lift(serde_json::json!(["x", "x"]))).unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("lift_over_invalid")
            || text.contains("uniqueItems")
            || text.contains("unique"),
        "{text}"
    );
}

fn mount_column(index_sets: Value, variables: Value, equations: Value) -> earthsci_ast::EsmFile {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("column.esm"),
        column_doc(index_sets, variables, equations).to_string(),
    )
    .unwrap();
    let host = json!({
        "esm": "2.4.0", "metadata": {"name": "Host"},
        "metaparameters": {"N": {"type": "integer", "default": 1}},
        "index_sets": {"x": {"kind": "interval", "size": {"op": "+", "args": ["N", 1]}}},
        "models": {"Col": {"ref": "column.esm", "lift_over": ["x"]}}
    });
    let path = dir.path().join("host.esm");
    std::fs::write(&path, host.to_string()).unwrap();
    load_path(path).expect("lifted column loads")
}

/// The column document [`mount_column`] mounts, on its own.
fn column_doc(index_sets: Value, variables: Value, equations: Value) -> Value {
    json!({
        "esm": "2.4.0", "metadata": {"name": "Column"},
        "index_sets": index_sets,
        "models": {"Col": {"variables": variables, "equations": equations}}
    })
}

/// Lifting keeps each nested array's cell semantics: the `faq` over `[2, 4]`
/// is read from its origin 2, the makearray at its absolute 1-based
/// positions (esm-spec §4.3.2), an inner range symbol shadows an outer one,
/// and a whole-array derivative is broadcast over the lifted axis. Each
/// column of the lifted result is the unlifted column's.
#[test]
fn preserves_nested_origins_shadowing_and_whole_array_derivatives() {
    let parts = || {
        (
            json!({"lev": {"kind": "interval", "size": 3}}),
            json!({
                "shifted": {"type": "unknown", "shape": ["lev"], "default": 0},
                "shadowed": {"type": "unknown", "shape": ["lev"], "default": 0},
                "whole": {"type": "unknown", "shape": ["lev"], "default": 0}
            }),
            json!([
                {
                    "lhs": {"op": "D", "args": ["shifted"], "wrt": "t"},
                    "rhs": {"op": "+", "args": [
                        {"op": "makearray", "args": [], "regions": [[[1, 3]]], "values": [7]},
                        {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [2, 4]}, "expr": "k"}
                    ]}
                },
                {
                    "lhs": {"op": "D", "args": ["shadowed"], "wrt": "t"},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "lev"}},
                        "expr": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
                            "expr": {"op": "faq", "args": [], "output_idx": [], "ranges": {"j": [1, 2]},
                                "expr": {"op": "+", "args": ["k", "j"]}}}}
                },
                {
                    "lhs": {"op": "D", "args": ["whole"], "wrt": "t"},
                    "rhs": {"op": "makearray", "args": [], "regions": [[[1, 3]]], "values": [8]}
                }
            ]),
        )
    };
    let (sets, vars, eqs) = parts();
    let lifted = mount_column(sets, vars, eqs);
    // Unlifted, the column's arrays combine whole: the makearray and the
    // `faq` are both three elements long. (The shadowing equation is a
    // nested `faq` read elementwise, which only has a meaning per cell.)
    let (sets, mut vars, eqs) = parts();
    vars.as_object_mut().unwrap().remove("shadowed");
    let eqs = json!([eqs[0], eqs[2]]);
    let column = earthsci_ast::load_string(&column_doc(sets, vars, eqs).to_string())
        .expect("the column loads on its own");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let du = rhs(&column, compiler);
        assert_eq!(du["Col.shifted"], [9.0, 10.0, 11.0]);
        assert_eq!(du["Col.whole"], [8.0; 3]);
        let du = rhs(&lifted, compiler);
        assert_eq!(du["Col.shifted"], [9.0, 9.0, 10.0, 10.0, 11.0, 11.0]);
        assert_eq!(du["Col.shadowed"], [5.0, 5.0, 7.0, 7.0, 9.0, 9.0]);
        assert_eq!(du["Col.whole"], [8.0; 6]);
    }
}

#[test]
fn infers_shapes_with_scalar_inputs_and_canonicalizes_indexed_definitions() {
    let file = mount_column(
        json!({"lev": {"kind": "interval", "size": 3}}),
        json!({
            "profile": {"type": "parameter", "shape": ["lev"], "default": [1, 2, 3]},
            "gain": {"type": "parameter", "default": 2},
            "scaled": {"type": "unknown"},
            "indexed": {"type": "unknown"}
        }),
        json!([
            {"lhs": "scaled", "rhs": {"op": "*", "args": ["gain", "profile"]}},
            {"lhs": {"op": "index", "args": ["indexed", "k"]},
             "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
                     "expr": {"op": "index", "args": ["scaled", "k"]}}}
        ]),
    );
    let emitted: Value = serde_json::from_str(&earthsci_ast::to_json(&file).unwrap()).unwrap();
    let component = &emitted["models"]["Col"];
    assert_eq!(
        component["variables"]["profile"]["default"],
        json!([[1.0, 2.0, 3.0], [1.0, 2.0, 3.0]])
    );
    assert_eq!(
        component["variables"]["scaled"]["shape"],
        json!(["x", "lev"])
    );
    assert_eq!(
        component["variables"]["indexed"]["shape"],
        json!(["x", "lev"])
    );
    assert_eq!(component["equations"][1]["lhs"], "indexed");
}

#[test]
fn gathered_faq_retains_the_ragged_range_parent_in_scope() {
    let file = mount_column(
        json!({
            "lev": {"kind": "interval", "size": 3},
            "neighbors": {
                "kind": "ragged", "of": ["lev"], "offsets": "counts", "values": "neighbors"
            }
        }),
        json!({
            "y": {"type": "unknown", "shape": ["lev"]},
            "counts": {"type": "parameter", "shape": ["lev"]},
            "neighbors": {"type": "parameter", "shape": ["lev", "neighbors"]}
        }),
        json!([{
            "lhs": "y",
            "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "lev"}},
                "expr": {"op": "faq", "args": [], "output_idx": ["lev"],
                    "ranges": {"lev": {"from": "lev"}, "n": {"from": "neighbors"}},
                    "expr": {"op": "index", "args": ["neighbors", "lev", "n"]}}}
        }]),
    );
    let emitted: Value = serde_json::from_str(&earthsci_ast::to_json(&file).unwrap()).unwrap();
    let body = &emitted["models"]["Col"]["equations"][0]["rhs"]["expr"];
    assert_eq!(
        body["ranges"]["n"],
        json!({"from": "neighbors", "of": ["j"]})
    );
}

/// `index(faq, s)` where the array-valued faq reads the component: a
/// definition returning a column array, indexed at one element (the shape of
/// EarthSciDiscretizations' finite-step JH2010 rules, which index their
/// fall-distance array). The second equation uses the same loop name for the
/// subscript and a reduction. The third gathers at a computed position in an
/// offset range.
#[test]
fn index_into_an_array_valued_faq_reading_the_component_is_read_per_column() {
    let suffix = |out: &str, sub: Value, range: Value| {
        json!({"op": "index", "args": [
            {"op": "faq", "args": [], "output_idx": [out],
             "ranges": {out: range, "i": [1, 3]},
             "expr": {"op": "ifelse", "args": [
                 {"op": ">=", "args": ["i", out]},
                 {"op": "index", "args": ["w", "i"]}, 0]}},
            sub]})
    };
    let file = mount_column(
        json!({"lev": {"kind": "interval", "size": 3}}),
        json!({
            "w": {"type": "parameter", "shape": ["lev"], "default": [1, 10, 100]},
            "a": {"type": "unknown", "shape": ["lev"], "default": 0},
            "b": {"type": "unknown", "shape": ["lev"], "default": 0},
            "c": {"type": "unknown", "shape": ["lev"], "default": 0}
        }),
        json!([
            {"lhs": {"op": "D", "args": ["a"], "wrt": "t"},
             "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
                     "expr": suffix("j", json!("k"), json!([1, 3]))}},
            {"lhs": {"op": "D", "args": ["b"], "wrt": "t"},
             "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "lev"}},
                     "expr": suffix("j", json!("i"), json!([1, 3]))}},
            {"lhs": {"op": "D", "args": ["c"], "wrt": "t"},
             "rhs": {"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
                     "expr": suffix("j",
                        json!({"op": "min", "args": [{"op": "+", "args": ["k", 1]}, 3]}),
                        json!([0, 2]))}}
        ]),
    );
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let du = rhs(&file, compiler);
        // suffix sums of w = [111, 110, 100], in both columns (x fastest).
        assert_eq!(
            du["Col.a"],
            [111.0, 111.0, 110.0, 110.0, 100.0, 100.0],
            "{compiler:?}"
        );
        assert_eq!(
            du["Col.b"],
            [111.0, 111.0, 110.0, 110.0, 100.0, 100.0],
            "{compiler:?}"
        );
        assert_eq!(
            du["Col.c"],
            [111.0, 111.0, 110.0, 110.0, 110.0, 110.0],
            "{compiler:?}"
        );
    }
}

#[test]
fn indexed_faq_subscripts_keep_their_scope() {
    let term = json!({"op": "*", "args": ["j", {"op": "index", "args": ["w", "i"]}]});
    let file = mount_column(
        json!({"lev": {"kind": "interval", "size": 3}}),
        json!({
            "i": {"type": "parameter", "default": 1},
            "w": {"type": "parameter", "shape": ["lev"], "default": [1, 10, 100]},
            "direct": {"type": "unknown", "default": 0},
            "nested": {"type": "unknown", "default": 0},
            "outer": {"type": "unknown", "shape": ["lev"], "default": 0}
        }),
        json!([
            {"lhs": {"op": "D", "args": ["direct"], "wrt": "t"},
             "rhs": {"op": "index", "args": [
                 {"op": "faq", "args": [], "output_idx": ["j"],
                  "ranges": {"j": [1, 3], "i": [1, 3]}, "expr": term}, "i"]}},
            {"lhs": {"op": "D", "args": ["nested"], "wrt": "t"},
             "rhs": {"op": "index", "args": [
                 {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": [1, 3]},
                  "expr": {"op": "faq", "args": [], "output_idx": [],
                           "ranges": {"i": [1, 3]}, "expr": term}}, "i"]}},
            {"lhs": {"op": "D", "args": ["outer"], "wrt": "t"},
             "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                      "ranges": {"k": {"from": "lev"}}, "expr": {"op": "index", "args": [
                 {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": [1, 3]},
                  "expr": {"op": "*", "args": ["k", {"op": "index", "args": ["w", "j"]}]}},
                 2]}}}
        ]),
    );
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let du = rhs(&file, compiler);
        assert_eq!(du["Col.direct"], [111.0; 2], "{compiler:?}");
        assert_eq!(du["Col.nested"], [111.0; 2], "{compiler:?}");
        assert_eq!(
            du["Col.outer"],
            [10.0, 10.0, 20.0, 20.0, 30.0, 30.0],
            "{compiler:?}"
        );
    }
}

#[test]
fn indexed_faq_keeps_reverse_scan_order_and_zero_ghosts() {
    let file = mount_column(
        json!({"lev": {"kind": "interval", "size": 3}}),
        json!({
            "w": {"type": "parameter", "shape": ["lev"], "default": [1e16, -1e16, 1]},
            "outside": {"type": "parameter", "default": 0},
            "scan": {"type": "unknown", "default": 0},
            "ghost": {"type": "unknown", "default": 0}
        }),
        json!([
            {"lhs": {"op": "D", "args": ["scan"], "wrt": "t"},
             "rhs": {"op": "index", "args": [
                 {"op": "faq", "args": [], "output_idx": ["j"],
                  "ranges": {"j": [1, 3], "i": [1, 3]},
                  "filter": {"op": ">=", "args": ["i", "j"]},
                  "expr": {"op": "index", "args": ["w", "i"]}}, 1]}},
            {"lhs": {"op": "D", "args": ["ghost"], "wrt": "t"},
             "rhs": {"op": "index", "args": [
                 {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": [1, 3]},
                  "expr": {"op": "+", "args": [5, {"op": "index", "args": ["w", "j"]}]}},
                 "outside"]}}
        ]),
    );
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let du = rhs(&file, compiler);
        // High-to-low cancellation gives 0. The ascending fold gives 1.
        assert_eq!(du["Col.scan"], [0.0; 2], "{compiler:?}");
        assert_eq!(du["Col.ghost"], [0.0; 2], "{compiler:?}");
    }
}

/// esm-spec §4.3.2 lets a `makearray` region value be a `faq` of lower rank
/// than its region (it covers the region's non-singleton axes) or one with a
/// literal output index; `region-forms-column.esm` has both, and both in one
/// variable. Lifted over 1 and over 3 columns, each column fed its own
/// `a[lev, sp]`, every column's right-hand side (`D(yX) = X` for each such
/// observed `X`) is bit for bit the column's alone on that input, under both
/// compilers.
#[test]
fn region_values_of_both_forms_are_read_per_column() {
    for n in [1usize, 3] {
        let name = format!("region-forms-host-{n}.esm");
        let host: Value =
            serde_json::from_str(&std::fs::read_to_string(fixture(&name)).unwrap()).unwrap();
        let a = &host["models"]["Host"]["variables"]["A"]["default"];
        let lifted_file = load_path(fixture(&name)).expect("lifted region forms load");
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let lifted = rhs(&lifted_file, compiler);
            for x in 0..n {
                let mut col: Value = serde_json::from_str(
                    &std::fs::read_to_string(fixture("region-forms-column.esm")).unwrap(),
                )
                .unwrap();
                col["models"]["Col"]["variables"]["a"]["default"] = a[x].clone();
                let alone = rhs(
                    &load_string(&col.to_string()).expect("column loads alone"),
                    compiler,
                );
                for v in ["ym", "yf", "yc", "yg"] {
                    let key = format!("Col.{v}");
                    let (got, want) = (&lifted[&key], &alone[&key]);
                    assert_eq!(got.len(), 6 * n, "{name} {key}");
                    for k in 0..3 {
                        for s in 0..2 {
                            let g = got[x + n * (k + 3 * s)];
                            let w = want[k + 3 * s];
                            assert_eq!(
                                g.to_bits(),
                                w.to_bits(),
                                "{name} {compiler:?} {key}[{x},{k},{s}]: {g} vs {w}"
                            );
                        }
                    }
                }
            }
        }
        let results = earthsci_ast::run_inline_tests(
            &lifted_file,
            Some("Host"),
            &earthsci_ast::SolveOptions::default(),
        );
        assert_eq!(results.len(), 4 * 6 * n, "{name}");
        for r in &results {
            assert!(r.passed, "{name}: {r:?}");
        }
    }
}

#[test]
fn single_species_region_values() {
    let lifted = load_path(fixture("region-forms-single-species-host.esm")).unwrap();
    let results = earthsci_ast::run_inline_tests(
        &lifted,
        Some("Host"),
        &earthsci_ast::SolveOptions::default(),
    );
    assert_eq!(results.len(), 12);
    for result in &results {
        assert!(result.passed, "{result:?}");
    }
}

/// A region value of higher rank than its region, and one of lower rank whose
/// dimension count is not the region's count of non-singleton axes, do not
/// fit (§4.3.2); the lift refuses both, with the evaluator's reason.
#[test]
fn region_values_that_do_not_fit_are_refused() {
    for (name, reason) in [
        ("higher-rank", "rank 3 fills a region of rank 2"),
        ("count-mismatch", "2 non-singleton axes"),
    ] {
        let err = load_path(fixture(&format!("region-forms-refused-{name}-host.esm")))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("lift_over_unsupported") && err.contains(reason),
            "{name}: {err}"
        );
    }
}

const INDEX_FORMS: [&str; 4] = ["yp", "ye", "yw", "yq"];

/// `index-forms-column.esm` alone, its inputs set to column `x` of `host`.
fn index_forms_alone(host: &Value, x: usize) -> earthsci_ast::EsmFile {
    let vars = &host["models"]["Host"]["variables"];
    let mut col: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("index-forms-column.esm")).unwrap())
            .unwrap();
    col["models"]["Col"]["variables"]["a"]["default"] = vars["A"]["default"][x].clone();
    col["models"]["Col"]["variables"]["b"]["default"] = vars["B"]["default"][x].clone();
    load_string(&col.to_string()).expect("column loads alone")
}

/// esm-spec §4.7 item 2: `index(E, s…)` at a lifted cell is `E` with that
/// cell's inputs, indexed on `E`'s own axes. `index-forms-column.esm` indexes
/// a `makearray` of scalar values, elementwise operations and `ifelse` over
/// whole arrays, and a `makearray` whose region values are arrays of lower
/// rank than their regions. Lifted over 1 and over 3 columns that each read
/// their own `a` and `b`, every column's right-hand side is bit for bit the
/// column's alone on that input, under both compilers, and the shared
/// assertions hold.
#[test]
fn an_index_into_an_expression_reads_the_expression_at_the_cell() {
    for n in [1usize, 3] {
        let name = format!("index-forms-host-{n}.esm");
        let host: Value =
            serde_json::from_str(&std::fs::read_to_string(fixture(&name)).unwrap()).unwrap();
        let lifted_file = load_path(fixture(&name)).expect("lifted index forms load");
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let lifted = rhs(&lifted_file, compiler);
            for x in 0..n {
                let alone = rhs(&index_forms_alone(&host, x), compiler);
                for v in INDEX_FORMS {
                    let key = format!("Col.{v}");
                    let (got, want) = (&lifted[&key], &alone[&key]);
                    assert_eq!(got.len(), 6 * n, "{name} {key}");
                    for k in 0..3 {
                        for s in 0..2 {
                            let g = got[x + n * (k + 3 * s)];
                            let w = want[k + 3 * s];
                            assert_eq!(
                                g.to_bits(),
                                w.to_bits(),
                                "{name} {compiler:?} {key}[{x},{k},{s}]: {g} vs {w}"
                            );
                        }
                    }
                }
            }
        }
        let results = earthsci_ast::run_inline_tests(
            &lifted_file,
            Some("Host"),
            &earthsci_ast::SolveOptions::default(),
        );
        assert_eq!(results.len(), 4 * 6 * n, "{name}");
        for r in &results {
            assert!(r.passed, "{name}: {r:?}");
        }
    }
}

/// The cost condition of §4.7 item 2: at one column the lifted program is
/// the column's own. `a` and `b` are made states (each held by `D = 0`) so
/// that every form is evaluated at run time rather than folded at build, and
/// the native program of the column lifted over one column has the same
/// operations, arithmetic and selects as the column's alone.
#[test]
fn an_index_into_an_expression_costs_what_the_column_costs() {
    let census = |file: &earthsci_ast::EsmFile| {
        let opts = ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        };
        let prob = esm_problem(file, (0.0, 1.0), opts).expect("esm_problem");
        rhs_program(&prob)
            .expect("rhs_program")
            .tape_census()
            .expect("a native census")
    };
    let mut col: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("index-forms-column.esm")).unwrap())
            .unwrap();
    let model = &mut col["models"]["Col"];
    for v in ["a", "b"] {
        model["variables"][v]["type"] = json!("unknown");
        model["equations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"lhs": {"op": "D", "args": [v], "wrt": "t"}, "rhs": 0.0}));
    }
    let gather = json!({"op": "index", "args": ["b", "s", "k"]});
    model["equations"][1]["rhs"]["expr"]["args"][0]["args"][1] = gather.clone();
    // The scalar gather is unconditional even though its sibling is an ifelse.
    let conditional = &mut model["equations"][2]["rhs"]["expr"]["args"][0];
    *conditional = json!({"op": "+", "args": [conditional.take(), gather]});
    let dir = tempfile::tempdir().expect("tempdir");
    let leaf = dir.path().join("index-forms-states.esm");
    std::fs::write(&leaf, col.to_string()).unwrap();
    let host = json!({
        "esm": col["esm"],
        "metadata": {"name": "index_forms_states_host"},
        "index_sets": {
            "x": {"kind": "interval", "size": 1},
            "lev": {"kind": "interval", "size": 3},
            "sp": {"kind": "interval", "size": 2}
        },
        "models": {"Col": {"ref": leaf.to_string_lossy(), "lift_over": ["x"]}}
    });
    let lifted_file = load_string(&host.to_string()).expect("lifted column loads");
    let lifted_json: Value =
        serde_json::from_str(&earthsci_ast::to_json(&lifted_file).unwrap()).unwrap();
    for equation in [1, 2] {
        assert_eq!(
            lifted_json["models"]["Col"]["equations"][equation]["rhs"]["expr"]["op"],
            "+"
        );
    }
    let lifted = census(&lifted_file);
    let alone = census(&load_string(&col.to_string()).expect("column loads alone"));
    eprintln!(
        "lifted: dispatches {} arithmetic {} moves {} selects {} operations {:?} instructions {:?}",
        lifted.dispatches,
        lifted.arithmetic,
        lifted.moves,
        lifted.selects,
        lifted.operations,
        lifted.instructions
    );
    eprintln!(
        "alone:  dispatches {} arithmetic {} moves {} selects {} operations {:?} instructions {:?}",
        alone.dispatches,
        alone.arithmetic,
        alone.moves,
        alone.selects,
        alone.operations,
        alone.instructions
    );
    assert!(alone.arithmetic > 0, "the forms are evaluated at run time");
    assert_eq!(lifted.operations, alone.operations);
    assert_eq!(lifted.arithmetic, alone.arithmetic);
    assert_eq!(lifted.selects, alone.selects);
}

/// A nested `makearray` whose rank is not the result's has no per-column
/// reading (§4.7, pipeline and checks), and stays refused.
#[test]
fn a_nested_makearray_of_another_rank_is_still_refused() {
    let err = load_path(fixture("index-forms-refused-nested-rank-host.esm"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("lift_over_unsupported") && err.contains("nested `makearray`"),
        "{err}"
    );
}

#[test]
fn lifted_shifted_computed_gather_keeps_its_zero_ghost() {
    let alone = load_path(fixture("index-shift-column.esm")).unwrap();
    let lifted = load_path(fixture("index-shift-host.esm")).unwrap();
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        assert_eq!(rhs(&alone, compiler)["Col.y"], [0.0, 3.0, 5.0]);
        assert_eq!(rhs(&lifted, compiler)["Col.y"], [0.0, 3.0, 5.0]);
    }
}

#[test]
fn lifted_shifted_computed_gather_with_scalar_gather_does_linear_work() {
    assert_lifted_shifted_gather_does_linear_work("b");
}

#[test]
fn lifted_shifted_computed_gather_with_self_state_read_does_linear_work() {
    assert_lifted_shifted_gather_does_linear_work("y");
}

fn assert_lifted_shifted_gather_does_linear_work(gather: &str) {
    let mut column: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("index-shift-column.esm")).unwrap())
            .unwrap();
    let mut host: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("index-shift-host.esm")).unwrap())
            .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("index-shift-column.esm");
    host["models"]["Col"]["ref"] = json!(leaf.to_string_lossy());
    let model = &mut column["models"]["Col"];
    for name in ["a", gather].into_iter().filter(|name| *name != "y") {
        model["variables"][name] = json!({"type": "unknown", "shape": ["lev"], "default": 0});
        model["equations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"lhs": {"op": "D", "args": [name], "wrt": "t"}, "rhs": 0}));
    }
    model["equations"][0]["rhs"]["expr"]["args"][0]["args"][1] =
        json!({"op": "index", "args": [gather, "k"]});

    let state = format!("Col.{gather}");
    for size in [8, 16] {
        column["index_sets"]["lev"]["size"] = json!(size);
        std::fs::write(&leaf, column.to_string()).unwrap();
        let lifted = load_string(&host.to_string()).unwrap();
        let lifted_json: Value =
            serde_json::from_str(&earthsci_ast::to_json(&lifted).unwrap()).unwrap();
        let body = &lifted_json["models"]["Col"]["equations"][0]["rhs"]["expr"];
        // The interpreter sees two direct scalar reads and a fixed-size mask per level.
        assert_eq!(body["op"], "ifelse");
        let mask = &body["args"][0]["args"][0];
        assert_eq!(mask["op"], "makearray");
        assert_eq!(mask["regions"].as_array().unwrap().len(), 1);
        let sum = &body["args"][1];
        assert_eq!(sum["op"], "+");
        for (operand, name) in ["a", gather].iter().enumerate() {
            assert_eq!(sum["args"][operand]["op"], "index");
            assert_eq!(sum["args"][operand]["args"][0], *name);
        }
        let a: Vec<_> = (1..=size).map(f64::from).collect();
        let gathered: Vec<_> = a.iter().map(|k| 2.0 * k).collect();
        let expected: Vec<_> = std::iter::once(0.0)
            .chain(a.iter().zip(&gathered[1..]).map(|(a, b)| a + b))
            .collect();
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let got = rhs_with_inputs(&lifted, compiler, &[("Col.a", &a), (&state, &gathered)]);
            assert_eq!(got["Col.y"], expected);
        }
        let opts = ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        };
        let prob = esm_problem(&lifted, (0.0, 1.0), opts).unwrap();
        let census = rhs_program(&prob).unwrap().tape_census().unwrap();
        assert!(
            ((size - 1) as u64..=size as u64).contains(&census.operations["Add"]),
            "{size} levels: {census:?}"
        );
    }
}

#[test]
fn indexed_makearray_keeps_region_coordinates_and_scopes() {
    let column: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("index-shift-column.esm")).unwrap())
            .unwrap();
    let mut host: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("index-shift-host.esm")).unwrap())
            .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("index-shift-column.esm");
    host["models"]["Col"]["ref"] = json!(leaf.to_string_lossy());

    let fill = json!({
        "op": "faq", "args": ["a"], "output_idx": ["j"], "ranges": {"j": [1, 3]},
        "expr": {"op": "index", "args": ["a", "j"]}
    });
    let mut reduced = fill.clone();
    reduced["expr"] = json!({
        "op": "faq", "args": ["a"], "output_idx": [], "ranges": {"i": [1, 2]},
        "expr": {"op": "*", "args": [{"op": "index", "args": ["a", "j"]}, "i"]}
    });
    for (base, subs, expected, shadows) in [
        (
            json!({"op": "makearray", "args": [], "regions": [[[1, 3], [1, 1]], [[2, 1], [1, 3]]],
                   "values": [fill, fill]}),
            vec![json!("k"), json!(1)],
            vec![2.0, 4.0, 8.0],
            false,
        ),
        (
            json!({"op": "makearray", "args": [], "regions": [[[1, 3]], [[4, 6]]],
                   "values": [fill, "a"]}),
            vec![json!("k")],
            vec![2.0, 4.0, 8.0, 2.0, 4.0, 8.0],
            false,
        ),
        (
            json!({"op": "makearray", "args": [], "regions": [[[1, 3]]], "values": [reduced]}),
            vec![json!("i")],
            vec![42.0, 42.0, 42.0],
            true,
        ),
    ] {
        let mut column = column.clone();
        column["index_sets"]["out"] = json!({"kind": "interval", "size": expected.len()});
        let model = &mut column["models"]["Col"];
        model["variables"]["y"]["shape"] = json!(["out"]);
        let rhs_expr = &mut model["equations"][0]["rhs"];
        rhs_expr["ranges"]["k"]["from"] = json!("out");
        if shadows {
            rhs_expr["ranges"]["i"] = json!([1, 3]);
        }
        let args: Vec<_> = std::iter::once(base).chain(subs).collect();
        rhs_expr["expr"] = json!({"op": "index", "args": args});

        std::fs::write(&leaf, column.to_string()).unwrap();
        let alone = load_string(&column.to_string()).unwrap();
        let lifted = load_string(&host.to_string()).unwrap();
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            assert_eq!(rhs(&alone, compiler)["Col.y"], expected);
            assert_eq!(rhs(&lifted, compiler)["Col.y"], expected);
        }
    }
}
