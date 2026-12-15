//! `esm analyze`: a document's inline analyses (esm-spec §6.7) run on
//! EarthSciIntegrator, their results the JSON of esm-spec Appendix A.
//!
//! Every document is written at run time. The models are exponential decay
//! and its relatives, with closed forms, so every plotted number is checked
//! against the answer rather than against a previous run.

#![cfg(feature = "integrator")]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// Tolerance of the models' solves; the checks allow a little more.
const RTOL: f64 = 1e-8;
const CHECK: f64 = 1e-5;

fn write(dir: &Path, name: &str, doc: &Value) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, serde_json::to_string_pretty(doc).unwrap()).unwrap();
    path
}

/// `esm analyze <args>`: whether it exited 0, its stdout, and its stderr.
fn esm_analyze(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_esm"))
        .arg("analyze")
        .args(args)
        .output()
        .expect("run esm");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The results of `esm analyze` on `doc`, which must succeed.
fn analyze(doc: &Value) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "model.esm", doc);
    let (ok, stdout, stderr) = esm_analyze(&[path.to_str().unwrap()]);
    assert!(ok, "esm analyze failed:\n{stderr}\n{stdout}");
    serde_json::from_str::<Vec<Value>>(&stdout).unwrap_or_else(|e| panic!("{e}:\n{stdout}"))
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

fn nums(v: &Value) -> Vec<f64> {
    v.as_array().unwrap().iter().map(num).collect()
}

fn close(got: f64, want: f64, what: &str) {
    assert!(
        (got - want).abs() <= CHECK * want.abs().max(1.0),
        "{what}: got {got}, want {want}"
    );
}

/// The keys of a JSON object, in order.
fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

/// A document of one model `D` with `analyses`.
fn doc(variables: Value, equations: Value, analyses: Value) -> Value {
    json!({
        "esm": earthsci_ast::SCHEMA_VERSION,
        "metadata": {"name": "analyses"},
        "solver": {"reltol": RTOL, "abstol": 1e-12},
        "models": {"D": {
            "variables": variables,
            "equations": equations,
            "analyses": analyses,
        }},
    })
}

/// `x' = -k x` with `x(0) = 1`, and the observed `w = a x`.
fn decay(analyses: Value) -> Value {
    doc(
        json!({
            "x": {"type": "unknown", "units": "1", "default": 1.0},
            "w": {"type": "unknown", "units": "1"},
            "k": {"type": "parameter", "units": "1", "default": 1.0},
            "a": {"type": "parameter", "units": "1", "default": 1.0},
        }),
        json!([
            {"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
             "rhs": {"op": "*", "args": [-1, "k", "x"]}},
            {"lhs": "w", "rhs": {"op": "*", "args": ["a", "x"]}},
        ]),
        analyses,
    )
}

#[test]
fn a_one_dimensional_sweep_gives_one_series_per_run_on_the_grid() {
    let results = analyze(&decay(json!([{
        "id": "sweep_k",
        "parameters": {"k": 5.0, "a": 3.0},
        "initial_state": {"x": 2.0},
        "time_span": {"start": 0.0, "end": 2.0},
        "parameter_sweep": {"type": "cartesian", "dimensions": [
            {"parameter": "k", "values": [2.0, 0.5, 1.0]},
        ]},
        "plots": [{"id": "x_t", "type": "line", "x": {"variable": "t"},
                   "y": [{"variable": "x"}, {"variable": "w", "label": "a x"}]}],
    }])));
    assert_eq!(results.len(), 1);
    let r = &results[0];
    assert_eq!(
        keys(r),
        [
            "component",
            "analysis",
            "times",
            "sweep",
            "runs",
            "failures",
            "plots"
        ]
    );
    assert_eq!(r["component"], "D");
    assert_eq!(r["analysis"], "sweep_k");
    let times = nums(&r["times"]);
    assert_eq!(times.len(), 101);
    assert_eq!(times[0], 0.0);
    assert_eq!(times[100], 2.0);
    assert_eq!(times[37], 37.0 * 2.0 / 100.0);
    // Authored order, never sorted.
    assert_eq!(
        r["sweep"],
        json!({"dimensions": [{"parameter": "k", "values": [2.0, 0.5, 1.0]}]})
    );
    assert_eq!(r["failures"], json!([]));
    let runs = r["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    assert_eq!(keys(&runs[1]), ["index", "parameters", "status", "error"]);
    assert_eq!(
        runs[1],
        json!({"index": [1], "parameters": {"k": 0.5}, "status": "success", "error": null})
    );

    let plot = &r["plots"][0];
    assert_eq!(keys(plot), ["id", "type", "error", "series"]);
    let series = plot["series"].as_array().unwrap();
    // Declared series outermost, runs innermost.
    assert_eq!(series.len(), 6);
    for (n, s) in series.iter().enumerate() {
        assert_eq!(keys(s), ["name", "variable", "parameters", "x", "y"]);
        let k = [2.0, 0.5, 1.0][n % 3];
        assert_eq!(s["parameters"], json!({"k": k}));
        let (name, scale) = if n < 3 { ("x", 1.0) } else { ("a x", 3.0) };
        assert_eq!(s["name"], name);
        assert_eq!(nums(&s["x"]), times);
        for (t, y) in times.iter().zip(nums(&s["y"])) {
            close(
                y,
                scale * 2.0 * (-k * t).exp(),
                &format!("{name} at {t}, k = {k}"),
            );
        }
    }
}

/// `k` over a linear range and `a` over values: the runs are row-major, the
/// last dimension fastest; a heatmap's `z[j][i]` is row `a_j`, column `k_i`;
/// a line over a swept parameter gives one series per value of the other.
#[test]
fn a_two_dimensional_sweep_fills_a_heatmap_and_plots_over_a_swept_parameter() {
    let ks: [f64; 4] = [0.5, 1.0, 1.5, 2.0];
    let avs = [1.0, 10.0];
    let results = analyze(&decay(json!([{
        "id": "grid",
        "time_span": {"start": 0.0, "end": 1.0},
        "parameter_sweep": {"type": "cartesian", "dimensions": [
            {"parameter": "k", "range": {"start": 0.5, "stop": 2.0, "count": 4, "scale": "linear"}},
            {"parameter": "a", "values": avs},
        ]},
        "plots": [
            {"id": "final", "type": "heatmap", "x": {"variable": "k"}, "y": {"variable": "a"},
             "value": {"variable": "w"}},
            {"id": "mean", "type": "heatmap", "x": {"variable": "k"}, "y": {"variable": "a"},
             "value": {"variable": "x", "reduce": "mean"}},
            {"id": "half", "type": "heatmap", "x": {"variable": "k"}, "y": {"variable": "a"},
             "value": {"variable": "x", "at_time": 0.505}},
            {"id": "over_k", "type": "scatter", "x": {"variable": "k"}, "y": {"variable": "w"}},
        ],
    }])));
    let r = &results[0];
    let runs = r["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 8);
    assert_eq!(runs[0]["index"], json!([0, 0]));
    assert_eq!(runs[1]["index"], json!([0, 1]));
    assert_eq!(runs[2]["index"], json!([1, 0]));
    assert_eq!(runs[3]["parameters"], json!({"k": 1.0, "a": 10.0}));
    let times = nums(&r["times"]);

    let fin = &r["plots"][0];
    assert_eq!(keys(fin), ["id", "type", "error", "x", "y", "value", "z"]);
    assert_eq!(fin["x"], json!({"variable": "k", "values": ks}));
    assert_eq!(fin["y"], json!({"variable": "a", "values": avs}));
    assert_eq!(
        fin["value"],
        json!({"variable": "w", "reduce": "final", "at_time": null})
    );
    let z = fin["z"].as_array().unwrap();
    assert_eq!(z.len(), 2);
    for (j, row) in z.iter().enumerate() {
        for (i, v) in nums(row).into_iter().enumerate() {
            close(
                v,
                avs[j] * (-ks[i]).exp(),
                &format!("final w at ({i}, {j})"),
            );
        }
    }

    // `mean` is the trapezoid integral over the grid over the span length.
    let mean = &r["plots"][1];
    for (i, v) in nums(&mean["z"][1]).into_iter().enumerate() {
        let u: Vec<f64> = times.iter().map(|t| (-ks[i] * t).exp()).collect();
        let trap: f64 = (0..100)
            .map(|n| (times[n + 1] - times[n]) * (u[n] + u[n + 1]) / 2.0)
            .sum();
        close(v, trap, &format!("mean x at k = {}", ks[i]));
    }

    // `at_time` interpolates linearly between the bracketing grid samples.
    let half = &r["plots"][2];
    assert_eq!(
        half["value"],
        json!({"variable": "x", "reduce": null, "at_time": 0.505})
    );
    for (i, v) in nums(&half["z"][0]).into_iter().enumerate() {
        let (lo, hi) = ((-ks[i] * 0.5).exp(), (-ks[i] * 0.51).exp());
        close(
            v,
            lo + 0.5 * (hi - lo),
            &format!("x at 0.505, k = {}", ks[i]),
        );
    }

    let over = r["plots"][3]["series"].as_array().unwrap();
    assert_eq!(over.len(), 2);
    for (j, s) in over.iter().enumerate() {
        assert_eq!(s["parameters"], json!({"a": avs[j]}));
        assert_eq!(s["name"], "w");
        assert_eq!(nums(&s["x"]), ks);
        for (i, y) in nums(&s["y"]).into_iter().enumerate() {
            close(
                y,
                avs[j] * (-ks[i]).exp(),
                &format!("w at end, k = {}", ks[i]),
            );
        }
    }
}

/// A heatmap needs a sweep over exactly its two axes: refused, the plot has
/// an error and the analysis's other plots still run.
#[test]
fn a_heatmap_without_its_sweep_is_a_plot_error() {
    let results = analyze(&decay(json!([{
        "id": "one",
        "time_span": {"start": 0.0, "end": 1.0},
        "plots": [
            {"id": "h", "type": "heatmap", "x": {"variable": "k"}, "y": {"variable": "a"},
             "value": {"variable": "x"}},
            {"id": "line", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}},
        ],
    }])));
    let r = &results[0];
    assert_eq!(r["sweep"], Value::Null);
    assert_eq!(
        r["runs"],
        json!([{"index": [], "parameters": {}, "status": "success", "error": null}])
    );
    let h = &r["plots"][0];
    assert_eq!(keys(h), ["id", "type", "error"]);
    assert!(h["error"].as_str().unwrap().contains("sweep"), "{h}");
    let line = &r["plots"][1];
    assert_eq!(line["error"], Value::Null);
    close(num(&line["series"][0]["y"][100]), (-1.0f64).exp(), "x(1)");
}

/// `x' = k x²` from `x(0) = 1` reaches infinity at `t = 1/k`: over [0, 2],
/// `k = 1` cannot be integrated and `k = 0.1` can.
fn blowup(dimensions: Option<Value>) -> Value {
    let mut analysis = json!({
        "id": "blowup",
        "parameters": {"k": 1.0},
        "time_span": {"start": 0.0, "end": 2.0},
        "plots": [
            {"id": "line", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}},
            {"id": "over_k", "type": "line", "x": {"variable": "k"}, "y": {"variable": "x"}},
        ],
    });
    if let Some(d) = dimensions {
        analysis["parameter_sweep"] = json!({"type": "cartesian", "dimensions": d});
    }
    doc(
        json!({
            "x": {"type": "unknown", "units": "1", "default": 1.0},
            "k": {"type": "parameter", "units": "1", "default": 1.0},
        }),
        json!([{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                "rhs": {"op": "*", "args": ["k", "x", "x"]}}]),
        json!([analysis]),
    )
}

#[test]
fn a_failed_run_inside_a_sweep_is_a_hole() {
    let results = analyze(&blowup(Some(
        json!([{"parameter": "k", "values": [0.1, 1.0]}]),
    )));
    let r = &results[0];
    assert_eq!(r["failures"], json!([1]));
    assert_eq!(r["runs"][0]["status"], "success");
    assert_eq!(r["runs"][1]["status"], "failed");
    assert!(r["runs"][1]["error"].is_string(), "{}", r["runs"][1]);
    let line = r["plots"][0]["series"].as_array().unwrap();
    close(
        num(&line[0]["y"][100]),
        1.0 / (1.0 - 0.1 * 2.0),
        "x(2), k = 0.1",
    );
    assert!(line[1]["y"].as_array().unwrap().iter().all(Value::is_null));
    assert!(line[1]["x"].as_array().unwrap().iter().all(Value::is_null));
    let over = &r["plots"][1]["series"][0];
    assert_eq!(over["x"], json!([0.1, 1.0]));
    assert!(over["y"][1].is_null());
    close(num(&over["y"][0]), 1.25, "x(2), k = 0.1");
}

/// Without a sweep there is nothing to salvage: the analysis is an error,
/// and the command exits 1.
#[test]
fn a_failed_single_run_is_an_error_for_the_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "blowup.esm", &blowup(None));
    let (ok, stdout, stderr) = esm_analyze(&[path.to_str().unwrap()]);
    assert!(!ok, "{stdout}");
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    assert_eq!(keys(&results[0]), ["component", "analysis", "error"]);
    assert!(stderr.contains("D/blowup"), "{stderr}");
}

/// A sweep key that names nothing fails the analysis, never N identical runs.
#[test]
fn an_unknown_sweep_parameter_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let doc = decay(json!([{
        "id": "typo",
        "time_span": {"start": 0.0, "end": 1.0},
        "parameter_sweep": {"type": "cartesian", "dimensions": [
            {"parameter": "kk", "values": [1.0, 2.0]},
        ]},
        "plots": [],
    }]));
    let path = write(dir.path(), "typo.esm", &doc);
    let (ok, stdout, _) = esm_analyze(&[path.to_str().unwrap()]);
    assert!(!ok);
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    assert!(
        results[0]["error"].as_str().unwrap().contains("kk"),
        "{stdout}"
    );
}

/// `--analysis` picks one analysis and `-o` writes the JSON to a file.
#[test]
fn the_filters_and_the_output_file() {
    let dir = tempfile::tempdir().unwrap();
    let one = |id: &str| json!({"id": id, "time_span": {"start": 0.0, "end": 1.0}, "plots": []});
    let path = write(
        dir.path(),
        "two.esm",
        &decay(json!([one("first"), one("second")])),
    );
    let out = dir.path().join("out.json");
    let (ok, stdout, stderr) = esm_analyze(&[
        path.to_str().unwrap(),
        "--analysis",
        "second",
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    let results: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["analysis"], "second");
}

/// `run_year` feeds a join key, so the build bakes it and the integrator's
/// plan does not read it per run: each swept value is written into a copy of
/// the document and planned on its own. `acc' = wsum` over [0, 1], where
/// `wsum[1]` sums `val` over the table rows whose year is `run_year`.
#[test]
fn a_swept_parameter_the_plan_builds_in_is_planned_per_point() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/conformance/native_model_shapes/fixtures/join_on_parameter_key_dynamic.esm"
    );
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let model = &mut doc["models"]["JoinOnParameterKey"];
    model.as_object_mut().unwrap().remove("tests");
    model["analyses"] = json!([{
        "id": "years",
        "time_span": {"start": 0.0, "end": 1.0},
        "parameter_sweep": {"type": "cartesian", "dimensions": [
            {"parameter": "run_year", "values": [2019.0, 2020.0, 2021.0]},
        ]},
        "plots": [{"id": "acc", "type": "line", "x": {"variable": "run_year"},
                   "y": {"variable": "acc[1]"}}],
    }]);
    let results = analyze(&doc);
    let r = &results[0];
    assert_eq!(r["failures"], json!([]), "{r}");
    let plot = &r["plots"][0];
    assert_eq!(plot["error"], Value::Null, "{plot}");
    let y = nums(&plot["series"][0]["y"]);
    for (got, want) in y.into_iter().zip([1.0, 10.0, 4.0]) {
        close(got, want, "acc[1](1)");
    }
}

/// `u[i, j]' = -k u[i, j]` on a 4 × 2 grid whose cell centers are given by
/// `coordinates`: a slice along `x` at the pinned `z = 0.3` (nearest center
/// 0.25, the second row) reads `u0[i, 2] exp(-k t)`.
#[test]
fn a_field_slice_reads_the_pinned_row_at_cell_centers() {
    let u0 = json!([[1.0, 2.0], [3.0, 4.0], [5.0, 6.0], [7.0, 8.0]]);
    let mut d = doc(
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "z"], "default": u0},
            "k": {"type": "parameter", "units": "1", "default": 1.0},
        }),
        json!([{"lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                "rhs": {"op": "*", "args": [-1, "k", "u"]}}]),
        json!([{
            "id": "slice",
            "time_span": {"start": 0.0, "end": 1.0},
            "parameter_sweep": {"type": "cartesian", "dimensions": [
                {"parameter": "k", "values": [1.0, 2.0]},
            ]},
            "plots": [
                {"id": "s", "type": "field_slice", "x": {"variable": "x"}, "y": {"variable": "u"},
                 "at_time": 0.25, "pinned_coords": {"z": 0.3}},
                {"id": "out", "type": "field_slice", "x": {"variable": "x"}, "y": {"variable": "u"},
                 "at_time": 0.25, "pinned_coords": {"z": 0.6}},
            ],
        }]),
    );
    d["index_sets"] = json!({
        "x": {"kind": "interval", "size": 4},
        "z": {"kind": "interval", "size": 2},
    });
    d["coordinates"] = json!({
        "x": {"values": [0.5, 1.5, 2.5, 3.5]},
        "z": {"values": [0.05, 0.25]},
    });
    let results = analyze(&d);
    let plot = &results[0]["plots"][0];
    assert_eq!(
        keys(plot),
        ["id", "type", "error", "at_time", "pinned_coords", "slices"]
    );
    assert_eq!(plot["pinned_coords"], json!({"z": 0.25}));
    let slices = plot["slices"].as_array().unwrap();
    assert_eq!(slices.len(), 2);
    for (n, s) in slices.iter().enumerate() {
        let k: f64 = [1.0, 2.0][n];
        assert_eq!(s["parameters"], json!({"k": k}));
        assert_eq!(nums(&s["x"]), [0.5, 1.5, 2.5, 3.5]);
        for (i, v) in nums(&s["y"]).into_iter().enumerate() {
            close(
                v,
                (2.0 * i as f64 + 2.0) * (-k * 0.25).exp(),
                &format!("u[{i}, 2]"),
            );
        }
    }
    // Past the extent of z (half a cell beyond its last center, 0.35): refused.
    let out = &results[0]["plots"][1];
    assert_eq!(keys(out), ["id", "type", "error"]);
}

/// A model with no states still runs through the integrator; a plot over the
/// swept parameter reads the observed at the end of each run.
#[test]
fn a_model_with_no_states_is_evaluated() {
    let results = analyze(&doc(
        json!({
            "w": {"type": "unknown", "units": "1"},
            "k": {"type": "parameter", "units": "1", "default": 1.0},
        }),
        json!([{"lhs": "w", "rhs": {"op": "*", "args": [2, "k"]}}]),
        json!([{
            "id": "eval",
            "time_span": {"start": 0.0, "end": 1.0},
            "parameter_sweep": {"type": "cartesian", "dimensions": [
                {"parameter": "k", "values": [1.0, 3.0]},
            ]},
            "plots": [{"id": "w", "type": "line", "x": {"variable": "k"}, "y": {"variable": "w"}}],
        }]),
    ));
    let r = &results[0];
    assert_eq!(r["failures"], json!([]), "{r}");
    assert_eq!(nums(&r["plots"][0]["series"][0]["y"]), [2.0, 6.0]);
}

#[test]
fn exact_parameter_keys_win_over_local_aliases() {
    let results = analyze(&decay(json!([{
        "id": "exact",
        "parameters": {"k": 1.0, "D.k": 2.0},
        "time_span": {"start": 0.0, "end": 1.0},
        "plots": [{"id": "state", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}}]
    }])));
    close(
        num(&results[0]["plots"][0]["series"][0]["y"][100]),
        (-2.0f64).exp(),
        "x(1)",
    );
}

#[test]
fn a_field_profile_and_an_exact_cell_override_are_separate_targets() {
    let mut model = doc(
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 0.0},
        }),
        json!([{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "u"}]),
        json!([{
            "id": "cell",
            "initial_state": {"type": "per_variable", "values": {
                "u": [1, 2, 3], "u[2]": 4, "D.u[2]": 5
            }},
            "time_span": {"start": 0.0, "end": 1.0},
            "plots": [{"id": "u", "type": "field_slice", "at_time": 0,
                "x": {"variable": "x"}, "y": {"variable": "u"}}]
        }]),
    );
    model["index_sets"] = json!({"x": {"kind": "interval", "size": 3}});
    let results = analyze(&model);
    assert_eq!(
        nums(&results[0]["plots"][0]["slices"][0]["y"]),
        [1.0, 5.0, 3.0]
    );
}

#[test]
fn an_unknown_plot_name_is_an_error_even_when_every_run_fails() {
    let mut model = blowup(Some(json!([{"parameter": "k", "values": [1.0, 2.0]}])));
    model["models"]["D"]["analyses"][0]["plots"][1]["y"]["variable"] = json!("typo");
    let results = analyze(&model);
    assert_eq!(results[0]["failures"], json!([0, 1]));
    assert!(results[0]["plots"][0]["error"].is_null());
    assert!(
        results[0]["plots"][1]["error"]
            .as_str()
            .unwrap()
            .contains("typo")
    );
}

#[test]
fn an_analysis_reads_differential_and_algebraic_states() {
    let results = analyze(&doc(
        json!({
            "x": {"type": "unknown", "units": "1", "default": 0},
            "z": {"type": "unknown", "units": "1"},
            "sum": {"type": "unknown", "units": "1"}
        }),
        json!([
            {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "z"},
            {"lhs": {"op": "+", "args": ["x", "z"]}, "rhs": 1},
            {"lhs": "sum", "rhs": {"op": "+", "args": ["x", "z"]}}
        ]),
        json!([{
            "id": "coupled", "time_span": {"start": 0.0, "end": 1.0},
            "plots": [{"id": "trajectory", "type": "line", "x": {"variable": "t"},
                "y": [{"variable": "x"}, {"variable": "z"}, {"variable": "sum"}]}]
        }]),
    ));
    let series = &results[0]["plots"][0]["series"];
    close(num(&series[1]["y"][0]), 1.0, "z(0)");
    close(num(&series[2]["y"][0]), 1.0, "sum(0)");
    close(num(&series[0]["y"][100]), 1.0 - (-1.0f64).exp(), "x(1)");
    close(num(&series[1]["y"][100]), (-1.0f64).exp(), "z(1)");
    close(num(&series[2]["y"][100]), 1.0, "sum(1)");
}

fn adaptive_macro_step_analysis(dir: &Path, end: f64, mut config: Value) -> (bool, String, String) {
    let mut model = doc(
        json!({
            "x": {"type": "unknown", "units": "s^2", "default": 0},
            "h": {"type": "parameter", "units": "s", "default": 1}
        }),
        json!([{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "h"}]),
        json!([{
            "id": "adaptive", "time_span": {"start": 0.0, "end": end},
            "plots": [{"id": "x", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}}]
        }]),
    );
    model["solver"]["external"] = json!("adaptive.run.json");
    let path = write(dir, "adaptive.esm", &model);
    config["esm_integrator"] = json!("0.1.0");
    config["model"] = json!("adaptive.esm");
    config["operators"] = json!({"advance": {"select": {"components": "D"}}});
    config["schedule"] = json!({"leaf": "advance", "alg": "Tsit5", "bind_dt": {"D.h": "macro"}});
    write(dir, "adaptive.run.json", &config);
    esm_analyze(&[path.to_str().unwrap()])
}

#[test]
fn adaptive_macro_steps_refuse_samples_that_add_stops() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, stdout, stderr) = adaptive_macro_step_analysis(
        dir.path(),
        1.0,
        json!({"step": {"limits": [{"max": 0.25}]}}),
    );
    assert!(!ok, "{stdout}\n{stderr}");
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    assert!(
        results[0]["error"]
            .as_str()
            .unwrap()
            .contains("adaptive macro steps"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn adaptive_macro_steps_sample_existing_stops() {
    for config in [
        json!({"step": {"limits": [{"max": 2}], "hit_multiples": 1}}),
        json!({
            "step": {"limits": [{"max": 2}], "hit_multiples": 1, "hit": ["restart"]},
            "restart": {"path": "checkpoints", "every": 200}
        }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (ok, stdout, stderr) = adaptive_macro_step_analysis(dir.path(), 100.0, config.clone());
        assert!(ok, "{config}\n{stdout}\n{stderr}");
        let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
        let series = &results[0]["plots"][0]["series"][0];
        let grid: Vec<f64> = (0..=100).map(f64::from).collect();
        assert_eq!(nums(&series["x"]), grid);
        let values = nums(&series["y"]);
        assert_eq!(values.len(), grid.len());
        for (value, time) in values.into_iter().zip(grid) {
            close(value, time, "x(t)");
        }
    }
}

#[test]
fn adaptive_macro_steps_keep_output_and_restart_stops_without_file_io() {
    for config in [
        json!({
            "step": {"limits": [{"max": 2}], "hit_multiples": 1, "hit": ["restart"]},
            "restart": {"path": "checkpoints", "every": 0.5, "from": "missing.msgpack"}
        }),
        json!({
            "step": {"limits": [{"max": 2}], "hit": ["output"]},
            "output": {"stream_only": true, "saveat": 0.5, "sinks": [
                {"path": "out.zarr", "variables": ["D.x"], "saveat": 1}
            ]}
        }),
        json!({
            "step": {"limits": [{"max": 2}], "hit": ["output"]},
            "output": {"stream_only": true, "sinks": [
                {"path": "out.zarr", "variables": ["D.x"], "saveat": 0.5}
            ]}
        }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (ok, stdout, stderr) = adaptive_macro_step_analysis(dir.path(), 100.0, config.clone());
        assert!(ok, "{config}\n{stdout}\n{stderr}");
        let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
        let series = &results[0]["plots"][0]["series"][0];
        let grid: Vec<f64> = (0..=100).map(f64::from).collect();
        assert_eq!(nums(&series["x"]), grid, "{config}");
        let values = nums(&series["y"]);
        assert_eq!(values.len(), grid.len(), "{config}");
        for (value, time) in values.into_iter().zip(grid) {
            // The half-second macro step is also the slope of x.
            close(value, 0.5 * time, &format!("x({time}) with {config}"));
        }
        assert!(!dir.path().join("out.zarr").exists());
        assert!(!dir.path().join("checkpoints").exists());
    }
}

#[test]
fn a_sample_grid_does_not_insert_state_map_invocations() {
    let dir = tempfile::tempdir().unwrap();
    let mut model = decay(json!([{
        "id": "state_map", "time_span": {"start": 0.0, "end": 1.0},
        "plots": [{"id": "x", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}}]
    }]));
    model["models"]["D"]["equations"][1]["rhs"] = json!({"op": "+", "args": ["x", 1]});
    model["solver"]["external"] = json!("map.run.json");
    let path = write(dir.path(), "map.esm", &model);
    write(
        dir.path(),
        "map.run.json",
        &json!({
            "esm_integrator": "0.1.0", "model": "map.esm",
            "operators": {
                "decay": {"select": {"components": "D"}},
                "increment": {"map": {"D.x": "D.w"}}
            },
            "step": {"dt": 0.25},
            "schedule": {"sequence": [
                {"leaf": "decay", "alg": "ForwardEuler", "dt": "step"},
                {"map": "increment"}
            ]}
        }),
    );
    let (ok, stdout, stderr) = esm_analyze(&[path.to_str().unwrap()]);
    assert!(
        !ok && stdout.contains("invocation boundaries"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn state_only_plots_can_read_a_run_with_parameter_maps() {
    let dir = tempfile::tempdir().unwrap();
    let mut model = decay(json!([{
        "id": "state", "time_span": {"start": 0.0, "end": 1.0},
        "plots": [{"id": "x", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}}]
    }, {
        "id": "parameter", "time_span": {"start": 0.0, "end": 1.0},
        "plots": [{"id": "k", "type": "line", "x": {"variable": "t"}, "y": {"variable": "k"}}]
    }]));
    model["solver"]["external"] = json!("map.run.json");
    let path = write(dir.path(), "map.esm", &model);
    write(
        dir.path(),
        "map.run.json",
        &json!({
            "esm_integrator": "0.1.0", "model": "map.esm",
            "operators": {
                "decay": {"select": {"components": "D"}},
                "change": {"map": {"D.k": "D.w"}}
            },
            "step": {"dt": 0.01},
            "schedule": {"sequence": [
                {"leaf": "decay", "alg": "ForwardEuler", "dt": "step"},
                {"map": "change"}
            ]}
        }),
    );
    let (ok, stdout, stderr) = esm_analyze(&[path.to_str().unwrap()]);
    assert!(!ok, "{stdout}\n{stderr}");
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    assert!(
        results[0]["plots"][0]["error"].is_null(),
        "{stdout}\n{stderr}"
    );
    close(
        num(&results[0]["plots"][0]["series"][0]["y"][2]),
        0.99 * (1.0 - 0.01 * 0.99),
        "mapped x(0.02)",
    );
    assert!(
        results[1]["error"]
            .as_str()
            .unwrap()
            .contains("lacks parameter samples")
    );
}

#[test]
fn analyses_with_the_same_id_keep_their_own_injected_plan() {
    let dir = tempfile::tempdir().unwrap();
    let mut model = doc(
        json!({"x": {"type": "unknown", "units": "1", "default": 1.0}}),
        json!([{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                "rhs": {"op": "/", "args": ["x", 7]}}]),
        json!([{
            "id": "compare", "time_span": {"start": 0.0, "end": 1.0},
            "plots": [{"id": "x", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}}]
        }]),
    );
    model["models"]["B"] = model["models"]["D"].clone();
    for (component, rate) in [("D", 2), ("B", 3)] {
        let library = format!("rate_{rate}.esm");
        write(
            dir.path(),
            &library,
            &json!({
                "esm": earthsci_ast::SCHEMA_VERSION, "metadata": {"name": "rate"},
                "operators": {"change_rate": {
                    "params": ["v"],
                    "match": {"op": "/", "args": ["v", 7]},
                    "body": {"op": "*", "args": [rate, "v"]}
                }}
            }),
        );
        model["models"][component]["analyses"][0]["operator_imports"] = json!([{"ref": library}]);
    }
    let path = write(dir.path(), "model.esm", &model);
    let (ok, stdout, stderr) = esm_analyze(&[path.to_str().unwrap()]);
    assert!(ok, "{stdout}\n{stderr}");
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    assert_eq!(results.len(), 2);
    for (result, component, rate) in [(&results[0], "D", 2.0_f64), (&results[1], "B", 3.0)] {
        assert_eq!(result["component"], component);
        close(
            num(&result["plots"][0]["series"][0]["y"][100]),
            rate.exp(),
            component,
        );
    }
}

#[test]
fn external_leaf_controls_use_document_analysis_tolerances() {
    let dir = tempfile::tempdir().unwrap();
    let mut model = decay(json!([{
        "id": "external", "time_span": {"start": 0.0, "end": 100.0},
        "plots": [{"id": "x", "type": "line", "x": {"variable": "t"}, "y": {"variable": "x"}}]
    }]));
    model["models"]["D"]["variables"]["k"]["default"] = json!(0.5);
    // The staged model must still resolve the referenced component from its
    // authored location.
    let component = model["models"].take();
    write(
        dir.path(),
        "component.esm",
        &json!({"esm": earthsci_ast::SCHEMA_VERSION, "metadata": {"name": "decay"},
            "models": component}),
    );
    model["models"] = json!({"D": {"ref": "../component.esm"}});
    let inputs = dir.path().join("inputs");
    let configs = dir.path().join("configs");
    std::fs::create_dir(&inputs).unwrap();
    std::fs::create_dir(&configs).unwrap();
    model["solver"]["external"] = json!("../configs/external.run.json");
    let path = write(&inputs, "model.esm", &model);
    write(
        &configs,
        "external.run.json",
        &json!({
            "esm_integrator": "0.1.0", "model": "../inputs/model.esm",
            "operators": {"decay": {"select": {"components": "D"}}},
            "step": {"dt": 100},
            "schedule": {"leaf": "decay", "alg": "Tsit5", "control": {"reltol": 0.5, "abstol": 0.5}}
        }),
    );
    #[cfg(unix)]
    for folder in [&inputs, &configs] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    let (ok, stdout, stderr) = esm_analyze(&[path.to_str().unwrap()]);
    #[cfg(unix)]
    for folder in [&inputs, &configs] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(ok, "{stdout}\n{stderr}");
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    let actual = num(&results[0]["plots"][0]["series"][0]["y"][12]);
    assert!((actual - (-6.0f64).exp()).abs() < 1e-8, "{actual}");
}

#[test]
fn malformed_leaf_control_is_reported_alongside_other_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let good = decay(json!([{
        "id": "good", "time_span": {"start": 0.0, "end": 1.0}
    }]));
    let good_path = write(dir.path(), "good.esm", &good);
    let mut bad = good;
    bad["models"]["D"]["analyses"][0]["id"] = json!("bad");
    bad["solver"]["external"] = json!("bad.run.json");
    let bad_path = write(dir.path(), "bad.esm", &bad);
    write(
        dir.path(),
        "bad.run.json",
        &json!({
            "esm_integrator": "0.1.0", "model": "bad.esm",
            "operators": {"decay": {"select": {"components": "D"}}},
            "step": {"dt": 1},
            "schedule": {"leaf": "decay", "alg": "Tsit5", "control": true}
        }),
    );
    let (ok, stdout, stderr) =
        esm_analyze(&[bad_path.to_str().unwrap(), good_path.to_str().unwrap()]);
    assert!(!ok && !stderr.contains("panicked"), "{stdout}\n{stderr}");
    let results: Vec<Value> = serde_json::from_str(&stdout).unwrap();
    assert!(
        results[0]["error"]
            .as_str()
            .unwrap()
            .contains("control must be an object")
    );
    assert!(results[1]["error"].is_null(), "{stdout}\n{stderr}");
}
