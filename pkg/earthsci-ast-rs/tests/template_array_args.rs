//! esm-spec §9.6.11: an expression template applied with an array bound to a
//! scalar-role parameter is evaluated elementwise. The nine single-model cases
//! run as the `template_array_args` inline-test conformance tier; this pins the
//! coupled case — parameters the component declares scalar, fed grid arrays by
//! `variable_map` — native bit for bit against the interpreter, the refusals
//! (arrays over unrelated index sets, an anonymous array argument), and what is
//! not lifted: a shaped read written by hand.
#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{
    Compiler, ProblemOptions, esm_problem, initial_state, load_path, load_string, rhs_program,
};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common;

fn fixture(name: &str) -> PathBuf {
    common::repo_fixture("conformance/template_array_args/coupled").join(name)
}

fn rhs_at_u0(path: &PathBuf, compiler: Compiler) -> Vec<(String, f64)> {
    rhs_of(&load_path(path).expect("load"), compiler)
}

fn rhs_of(file: &earthsci_ast::EsmFile, compiler: Compiler) -> Vec<(String, f64)> {
    let opts = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    let prob = esm_problem(file, (0.0, 1.0), opts).expect("esm_problem");
    let prog = rhs_program(&prob).expect("rhs_program");
    let u = initial_state(&prob).expect("initial_state");
    let p = prog.parameter_vector(&HashMap::new()).expect("parameters");
    let fs = prog.default_forcing();
    let mut ws = prog.new_workspace();
    let mut du = vec![0.0; prog.n_states()];
    prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
        .expect("eval");
    let mut rows = Vec::new();
    for b in prog.state_layout() {
        let n: usize = b.shape.iter().product::<usize>().max(1);
        for k in 0..n {
            rows.push((format!("{}[{k}]", b.name), du[b.flat_offset + k]));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[test]
fn coupled_scalar_parameters_fed_grid_arrays_agree_across_compilers() {
    let reference = rhs_at_u0(&fixture("template.esm"), Compiler::Interpreter);
    let native = rhs_at_u0(&fixture("template.esm"), Compiler::Native);
    assert_eq!(reference.len(), 48);
    assert_eq!(reference.len(), native.len());
    for ((rn, rv), (tn, tv)) in reference.iter().zip(&native) {
        assert_eq!(rn, tn);
        assert!(rv.is_finite(), "{rn}: {rv}");
        assert_eq!(rv.to_bits(), tv.to_bits(), "{rn}: {rv} vs {tv}");
    }
}

/// The coupled case's flattened system keeps its meaning on the wire
/// (esm-spec §9.6.11, "A flattened system keeps its applications' meaning on
/// the wire"). This binding expands templates at load, and the mark that makes
/// an expansion an application is not serialized; unlifted, the flattened
/// `linear` and `bilinear` expansions read `Grid.levc` and the other coupled
/// grid fields by bare name inside their bracket counts, and the written-out
/// document is refused with `faq_bare_array_operand`. Flatten writes the lift,
/// so the read-back document builds, bit for bit the `fn` form.
#[test]
fn the_flattened_coupled_case_written_out_and_read_back_matches_the_template_form() {
    let file = load_path(fixture("template.esm")).expect("load");
    let flat = earthsci_ast::flatten(&file).expect("flatten");
    let text = crate::flatten_wire_conformance::flattened_document(&flat).to_string();
    assert!(
        !text.contains("apply_operator"),
        "the flattened system holds expansions"
    );
    let read_back = load_string(&text).expect("load the written-out flattened system");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let reference = rhs_at_u0(&fixture("template.esm"), compiler);
        let written = rhs_of(&read_back, compiler);
        assert_eq!(reference.len(), 48);
        assert_eq!(reference.len(), written.len());
        for ((rn, rv), (wn, wv)) in reference.iter().zip(&written) {
            assert_eq!(rn, wn);
            assert_eq!(
                rv.to_bits(),
                wv.to_bits(),
                "{rn} under {compiler:?}: {rv} vs {wv}"
            );
        }
    }
}

/// Array arguments over unrelated index sets (`px[a]`, `py[b]`) give the
/// outer product over their union (esm-spec §4.3.4, §9.6.11), under both
/// compilers.
#[test]
fn arrays_over_unrelated_index_sets_span_their_union() {
    let doc = r#"{"esm": "2.0.0", "metadata": {"name": "taa_mismatch"},
      "index_sets": {"a": {"kind": "interval", "size": 2}, "b": {"kind": "interval", "size": 3}},
      "models": {"M": {
        "operator_imports": [{"ref": "esm:std/interp.esm", "only": ["bilinear"]}],
        "variables": {
          "px": {"type": "parameter", "shape": ["a"], "default": [0.5, 1.5]},
          "py": {"type": "parameter", "shape": ["b"], "default": [10.0, 15.0, 20.0]},
          "B": {"type": "unknown"},
          "s": {"type": "unknown", "default": 0.0}},
        "equations": [
          {"lhs": "B", "rhs": {"op": "apply_operator", "args": [], "name": "bilinear",
            "bindings": {"table": {"op": "const", "args": [], "value": [[1.0, 2.0], [3.0, 4.0]]},
                         "axis_x": {"op": "const", "args": [], "value": [0.0, 2.0]},
                         "axis_y": {"op": "const", "args": [], "value": [10.0, 20.0]},
                         "x": "px", "y": "py", "nx": 2, "ny": 2}}},
          {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 1.0}]}}}"#;
    let file = load_string(doc).expect("load");
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let opts = ProblemOptions {
            compiler: Some(compiler),
            ..Default::default()
        };
        if let Err(err) = esm_problem(&file, (0.0, 1.0), opts) {
            panic!("{compiler:?}: {err}");
        }
    }
}

/// A one-model document over index sets `c`, `verts` and `coord`; `extra`
/// is spliced into the model object.
fn model_doc(variables: &str, equations: &str, extra: &str) -> String {
    format!(
        r#"{{"esm": "2.0.0", "metadata": {{"name": "taa_probe"}},
          "index_sets": {{"c": {{"kind": "interval", "size": 3}},
                         "verts": {{"kind": "interval", "size": 4}},
                         "coord": {{"kind": "interval", "size": 2}}}},
          "models": {{"M": {{"variables": {variables}, "equations": {equations}{extra}}}}}}}"#
    )
}

fn problem(doc: &str, compiler: Compiler) -> Result<earthsci_ast::EsmProblem, String> {
    let file = load_string(doc).expect("load");
    let opts = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    esm_problem(&file, (0.0, 1.0), opts).map_err(|e| e.to_string())
}

#[test]
fn an_anonymous_array_argument_is_refused() {
    let doc = model_doc(
        r#"{"y": {"type": "unknown"}, "s": {"type": "unknown", "default": 0.0}}"#,
        r#"[{"lhs": "y", "rhs": {"op": "apply_operator", "args": [], "name": "linear",
              "bindings": {"table": {"op": "const", "args": [], "value": [1.0, 2.0, 4.0]},
                           "axis": {"op": "const", "args": [], "value": [0.0, 1.0, 2.0]},
                           "x": {"op": "const", "args": [], "value": [0.5, 1.5]}, "n": 3}}},
            {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 1.0}]"#,
        r#", "operator_imports": [{"ref": "esm:std/interp.esm", "only": ["linear"]}]"#,
    );
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let err = problem(&doc, compiler).expect_err("refused");
        assert!(err.contains("array_shape_mismatch: '"), "{err}");
        assert!(err.contains("anonymous array"), "{err}");
    }
}

/// The refusal of a `faq` over an inline interval says what to write instead.
#[test]
fn an_anonymous_faq_argument_is_refused_with_the_remedy() {
    let dir = common::repo_fixture("conformance/template_array_args/refused");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).expect("the refused fixtures") {
        let path = entry.expect("an entry").path();
        let name = path.file_name().expect("a name").to_string_lossy();
        if !name.starts_with("interval_faq_") && name != "singleton_faq.esm" {
            continue;
        }
        seen += 1;
        let doc = std::fs::read_to_string(&path).expect("read");
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let err = problem(&doc, compiler).expect_err("refused");
            for part in [
                "array_shape_mismatch: '",
                "over an inline interval",
                "over a declared index set",
            ] {
                assert!(err.contains(part), "{name}: {err}");
            }
        }
    }
    assert_eq!(seen, 11);
}

/// Issue #844: `double_b(a, b) = 2 b` never reads `a`. Bound to an array, `a`
/// is read at the cell by the lift like any scalar-role binding, so the build
/// takes the lifted equation under both compilers, at one cell and at three,
/// and `D(x) = 2 x` element by element.
#[test]
fn an_array_bound_to_an_unread_parameter_builds_under_both_compilers() {
    for n in [1usize, 3] {
        let x0: Vec<f64> = (0..n).map(|k| 1.0 + 1.5 * k as f64).collect();
        let y0: Vec<f64> = (0..n).map(|k| 10.0 + k as f64).collect();
        let doc = serde_json::json!({
            "esm": "2.6.0", "metadata": {"name": "unread_param"},
            "index_sets": {"lev": {"kind": "interval", "size": n}},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "shape": ["lev"], "default": x0},
                    "y": {"type": "parameter", "shape": ["lev"], "default": y0},
                    "z": {"type": "unknown", "shape": ["lev"]}},
                "equations": [
                    {"lhs": "z", "rhs": {"op": "apply_operator", "args": [],
                        "name": "double_b", "bindings": {"a": "y", "b": "x"}}},
                    {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "z"}],
                "operators": {"double_b": {"params": ["a", "b"],
                    "body": {"op": "*", "args": [2, "b"]}}}}}
        });
        let file = load_string(&doc.to_string()).expect("load");
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let rows = rhs_of(&file, compiler);
            assert_eq!(rows.len(), n, "size {n} under {compiler:?}: {rows:?}");
            for (k, (name, du)) in rows.iter().enumerate() {
                assert_eq!(name, &format!("M.x[{k}]"), "{rows:?}");
                assert_eq!(
                    du.to_bits(),
                    (2.0 * x0[k]).to_bits(),
                    "size {n} under {compiler:?}: {name}"
                );
            }
        }
    }
}

#[test]
fn template_argument_remains_optional_and_off_wire() {
    let mut node = earthsci_ast::ExpressionNode {
        template_argument: None,
        ..Default::default()
    };
    let unmarked = serde_json::to_value(&node).unwrap();
    node.template_argument = Some(1usize);
    assert_eq!(serde_json::to_value(&node).unwrap(), unmarked);
}
