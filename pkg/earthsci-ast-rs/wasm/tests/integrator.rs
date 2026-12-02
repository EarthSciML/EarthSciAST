//! EarthSciIntegrator in the browser build: plan and run under wasm32
//! (`wasm-pack test --node pkg/earthsci-ast-rs/wasm`).
#![cfg(target_arch = "wasm32")]

use earthsci_ast_wasm::IntegratorPlan;
use serde_json::Value;
use wasm_bindgen_test::*;

/// `u' = -k u + sin(ω t)`, `u(0) = 1`, which has a closed form.
const FORCED_DECAY: &str = r#"{
  "esm": "2.6.0",
  "metadata": {"name": "forced_decay"},
  "models": {
    "Decay": {
      "variables": {
        "u": {"type": "unknown", "default": 1},
        "k": {"type": "parameter", "default": 2},
        "omega": {"type": "parameter", "default": 3}
      },
      "equations": [
        {
          "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
          "rhs": {"op": "+", "args": [
            {"op": "*", "args": [-1, "k", "u"]},
            {"op": "sin", "args": [{"op": "*", "args": ["omega", "t"]}]}
          ]}
        }
      ]
    }
  }
}"#;

/// A 3 × 2 grid, `c[i,j]' = i + 10 j`, `c(0) = 0`: every cell its own line.
const GRID: &str = r#"{
  "esm": "2.6.0",
  "metadata": {"name": "grid_ramp"},
  "index_sets": {"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 2}},
  "models": {
    "Ramp": {
      "variables": {
        "c": {"type": "unknown", "units": "1", "default": 0.0, "shape": ["x", "y"]}
      },
      "equations": [
        {
          "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                  "ranges": {"i": [1, 3], "j": [1, 2]},
                  "expr": {"op": "D", "args": [{"op": "index", "args": ["c", "i", "j"]}], "wrt": "t"}},
          "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                  "ranges": {"i": [1, 3], "j": [1, 2]},
                  "expr": {"op": "+", "args": ["i", {"op": "*", "args": [10, "j"]}]}}
        }
      ]
    }
  }
}"#;

fn run_config(model: &str, end: f64, dt: f64) -> String {
    format!(
        r#"{{"esm_integrator": "0.1.0", "model": "{model}",
             "time": {{"start": 0, "end": {end}}},
             "schedule": "auto", "step": {{"dt": {dt}}}}}"#
    )
}

fn to_json(v: wasm_bindgen::JsValue) -> Value {
    serde_wasm_bindgen::from_value(v).unwrap()
}

fn exact(t: f64) -> f64 {
    let (k, w) = (2.0_f64, 3.0_f64);
    let d = k * k + w * w;
    (1.0 + w / d) * (-k * t).exp() + (k * (w * t).sin() - w * (w * t).cos()) / d
}

#[wasm_bindgen_test]
fn a_scalar_model_matches_its_closed_form() {
    let plan = IntegratorPlan::plan(&run_config("decay.esm", 2.0, 0.1), FORCED_DECAY, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let out = to_json(plan.run(None).unwrap_or_else(|e| panic!("{e:?}")));
    let t = out["time"].as_array().unwrap();
    assert_eq!(t.len(), 21);
    let u = out["states"]["Decay.u"]["values"].as_array().unwrap();
    for (ti, ui) in t.iter().zip(u) {
        let (ti, ui) = (ti.as_f64().unwrap(), ui[0].as_f64().unwrap());
        assert!(
            (ui - exact(ti)).abs() < 1e-6,
            "u({ti}) = {ui}, exact {}",
            exact(ti)
        );
    }
    assert_eq!(out["states"]["Decay.u"]["shape"], serde_json::json!([]));
}

#[wasm_bindgen_test]
fn an_array_model_runs_cell_by_cell() {
    let plan = IntegratorPlan::plan(&run_config("grid.esm", 1.0, 0.25), GRID, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let out = to_json(plan.run(None).unwrap_or_else(|e| panic!("{e:?}")));
    assert_eq!(out["index_sets"], serde_json::json!({"x": 3, "y": 2}));
    assert_eq!(
        out["states"]["Ramp.c"]["shape"],
        serde_json::json!(["x", "y"])
    );
    let t = out["time"].as_array().unwrap();
    let c = out["states"]["Ramp.c"]["values"].as_array().unwrap();
    for (ti, row) in t.iter().zip(c) {
        let ti = ti.as_f64().unwrap();
        for j in 1..=2 {
            for i in 1..=3 {
                let got = row[(i - 1) + 3 * (j - 1)].as_f64().unwrap();
                let want = (i as f64 + 10.0 * j as f64) * ti;
                assert!((got - want).abs() < 1e-9, "c[{i},{j}]({ti}) = {got}");
            }
        }
    }
}

/// A plan's files, taken back, run the same.
#[wasm_bindgen_test]
fn a_plan_round_trips_through_its_files() {
    let plan = IntegratorPlan::plan(&run_config("grid.esm", 1.0, 0.25), GRID, None).unwrap();
    let again = IntegratorPlan::from_files(plan.files().unwrap()).unwrap();
    assert_eq!(
        to_json(plan.run(None).unwrap()),
        to_json(again.run(None).unwrap())
    );
    assert_eq!(
        to_json(plan.plan_json().unwrap())["inputs"]["model"]["path"],
        "grid.esm"
    );
}

#[wasm_bindgen_test]
fn a_time_replaces_the_run_configs() {
    let plan = IntegratorPlan::plan(
        &run_config("grid.esm", 1.0, 0.25),
        GRID,
        Some(r#"{"start": 0, "end": 0.5}"#.into()),
    )
    .unwrap();
    let out = to_json(plan.run(Some(vec!["Ramp.c".into()])).unwrap());
    let t: Vec<f64> = out["time"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    assert_eq!(t, [0.0, 0.25, 0.5]);
}

#[wasm_bindgen_test]
fn refusals_name_their_cause() {
    let err = IntegratorPlan::plan(r#"{"esm_integrator": "9"}"#, GRID, None)
        .err()
        .and_then(|e| e.as_string())
        .unwrap();
    assert!(err.starts_with("Plan refused"), "{err}");
    let plan = IntegratorPlan::plan(&run_config("grid.esm", 1.0, 0.25), GRID, None).unwrap();
    let err = plan
        .run(Some(vec!["Ramp.q".into()]))
        .err()
        .and_then(|e| e.as_string())
        .unwrap();
    assert!(err.contains("no state Ramp.q"), "{err}");
}

/// The grid plan's files with `plan.json`'s `step.dt` replaced by `dt`.
fn with_step_dt(dt: Value) -> IntegratorPlan {
    let plan = IntegratorPlan::plan(&run_config("grid.esm", 3600.0, 900.0), GRID, None).unwrap();
    let mut files: serde_json::Map<String, Value> =
        to_json(plan.files().unwrap()).as_object().unwrap().clone();
    let mut pj: Value = serde_json::from_str(files["plan.json"].as_str().unwrap()).unwrap();
    let step = find_step(&mut pj).expect("plan.json has a step.dt");
    *step = dt;
    files.insert("plan.json".into(), Value::String(pj.to_string()));
    let js = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true);
    IntegratorPlan::from_files(serde::Serialize::serialize(&Value::Object(files), &js).unwrap())
        .unwrap()
}

/// The `step.dt` of the run configuration a plan carries, wherever it is.
fn find_step(v: &mut Value) -> Option<&mut Value> {
    match v {
        Value::Object(m) => {
            if m.get("step").and_then(|s| s.get("dt")).is_some() {
                return m.get_mut("step").and_then(|s| s.get_mut("dt"));
            }
            m.values_mut().find_map(find_step)
        }
        Value::Array(a) => a.iter_mut().find_map(find_step),
        _ => None,
    }
}

fn times(out: &Value) -> Vec<f64> {
    out["time"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect()
}

/// A `step.dt` written as a duration reports every macro-step boundary, as
/// the same step in seconds does.
#[wasm_bindgen_test]
fn a_duration_step_reports_every_boundary() {
    let out = to_json(with_step_dt("15 min".into()).run(None).unwrap());
    assert_eq!(times(&out), [0.0, 900.0, 1800.0, 2700.0, 3600.0]);
}

/// A plan taken from files is not checked by the planner: a step that is not
/// positive, or one too small to list its boundaries, is refused, not looped
/// on.
#[wasm_bindgen_test]
fn a_bad_step_is_refused() {
    for dt in [Value::from(0.0), Value::from(-1.0), Value::from("0 s")] {
        let err = with_step_dt(dt.clone())
            .run(None)
            .err()
            .and_then(|e| e.as_string())
            .unwrap_or_else(|| panic!("dt = {dt} ran"));
        assert!(err.contains("step.dt"), "{dt}: {err}");
    }
    let err = with_step_dt(Value::from(1e-9))
        .run(None)
        .err()
        .and_then(|e| e.as_string())
        .unwrap();
    assert!(err.contains("more than"), "{err}");
}
