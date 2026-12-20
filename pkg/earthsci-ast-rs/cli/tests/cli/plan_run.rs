//! `esm plan` and `esm run`: EarthSciIntegrator's plan and run as two
//! commands.
//!
//! The document is a 3 × 2 grid, `c[i,j]' = i + 10 j`, `c(0) = 0`, so every
//! cell has its own trajectory `(i + 10 j) t`, and values written in the
//! wrong order or under the wrong cell show. The two index sets differ in
//! size, so a layout that ran the last index fastest would also show.

use std::path::Path;
use std::process::{Command, Output};

#[cfg(feature = "integrator")]
const GRID: &str = r#"{
  "esm": "1.3.0",
  "metadata": {"name": "grid_ramp"},
  "index_sets": {"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 2}},
  "coordinates": {"x": {"values": [100, 200, 300], "units": "m", "axis": "X"}},
  "models": {
    "Ramp": {
      "variables": {
        "c": {"type": "unknown", "units": "1", "default": 0.0, "shape": ["x", "y"]},
        "s": {"type": "unknown", "units": "1", "default": 1.0}
      },
      "equations": [
        {
          "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                  "ranges": {"i": [1, 3], "j": [1, 2]},
                  "expr": {"op": "D", "args": [{"op": "index", "args": ["c", "i", "j"]}], "wrt": "t"}},
          "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
                  "ranges": {"i": [1, 3], "j": [1, 2]},
                  "expr": {"op": "+", "args": ["i", {"op": "*", "args": [10, "j"]}]}}
        },
        {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 2}
      ]
    }
  }
}"#;

fn esm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_esm"))
        .args(args)
        .output()
        .expect("run esm")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The document and a run configuration for it, in `dir`.
fn inputs(dir: &Path) -> std::path::PathBuf {
    #[cfg(feature = "integrator")]
    std::fs::write(dir.join("grid.esm"), GRID).unwrap();
    let rc = dir.join("run.json");
    std::fs::write(
        &rc,
        r#"{"esm_integrator": "0.1.0", "model": "grid.esm",
            "time": {"start": 0, "end": 1},
            "schedule": "auto", "step": {"dt": 0.25}}"#,
    )
    .unwrap();
    rc
}

#[cfg(not(feature = "integrator"))]
#[test]
fn plan_and_run_are_refused_by_a_build_without_the_integrator() {
    let dir = tempfile::tempdir().unwrap();
    let rc = inputs(dir.path());
    let out = esm(&["plan", rc.to_str().unwrap(), "-o", "plan"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("unavailable in this release"),
        "{}",
        stderr(&out)
    );
    let out = esm(&["run", "plan"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("unavailable in this release"),
        "{}",
        stderr(&out)
    );
}

#[cfg(feature = "integrator")]
mod integrator {
    use super::*;
    use serde_json::Value;

    fn plan(dir: &Path, extra: &[&str]) -> std::path::PathBuf {
        let rc = inputs(dir);
        let plan = dir.join("plan");
        let mut args = vec!["plan", rc.to_str().unwrap(), "-o", plan.to_str().unwrap()];
        args.extend_from_slice(extra);
        let out = esm(&args);
        assert!(out.status.success(), "{}", stderr(&out));
        plan
    }

    fn read(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn plan_with_config(dir: &Path, rc: &Path) -> std::path::PathBuf {
        let plan = dir.join("plan");
        let out = esm(&["plan", rc.to_str().unwrap(), "-o", plan.to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        plan
    }

    #[test]
    fn native_commands_keep_cell_groups_serial_as_the_grid_grows() {
        use serde_json::json;

        for cells in [16, 128] {
            let dir = tempfile::tempdir().unwrap();
            let model = json!({
                "esm": "1.3.0",
                "metadata": {"name": "cell_decay"},
                "index_sets": {"cell": {"kind": "interval", "size": cells}},
                "models": {"Decay": {
                    "variables": {
                        "u": {"type": "unknown", "shape": ["cell"], "default": 1.0}
                    },
                    "equations": [{
                        "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                        "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                                "ranges": {"i": {"from": "cell"}},
                                "expr": {"op": "*", "args": [-1, "i",
                                    {"op": "index", "args": ["u", "i"]}]}}
                    }]
                }}
            });
            let config = json!({
                "esm_integrator": "0.1.0", "model": "cells.esm",
                "time": {"start": 0, "end": 1}, "step": {"dt": 0.25},
                "operators": {"decay": {"select": {"components": "Decay"}}},
                "schedule": {"sequence": [{
                    "id": "cells",
                    "subcycle": {
                        "leaf": "decay", "alg": "Rodas4", "jacobian": "symbolic",
                        "linsolve": {"dense_lu": {}},
                        "control": {"reltol": 1e-4, "abstol": 1e-8, "dt_scope": "global"}
                    },
                    "group": ["cell"], "limits": [{"max": 0.125}], "resolution": "none"
                }]}
            });
            let model_path = dir.path().join("cells.esm");
            std::fs::write(&model_path, model.to_string()).unwrap();
            let config_path = dir.path().join("run.json");
            std::fs::write(&config_path, config.to_string()).unwrap();
            let plan = plan_with_config(dir.path(), &config_path);
            let run = ["run", plan.to_str().unwrap()];
            let simulate = [
                "simulate",
                model_path.to_str().unwrap(),
                "--backend",
                "integrator",
                "--run-config",
                config_path.to_str().unwrap(),
                "--time",
                "1",
            ];
            for args in [run.as_slice(), simulate.as_slice()] {
                let command = args[0];
                let profile_path = dir.path().join(format!("{command}-profile.json"));
                let out = Command::new(env!("CARGO_BIN_EXE_esm"))
                    .args(args)
                    .env("ESI_PROFILE", "1")
                    .env("ESI_PROFILE_JSON", &profile_path)
                    .output()
                    .expect("run esm");
                assert!(out.status.success(), "esm {command}: {}", stderr(&out));

                // A lock-step round means the cost-sorting scheduler ran.
                // Check its counter at both sizes without relying on wall time.
                let profile = read(&profile_path);
                let subcycle = &profile["subcycles"][0];
                assert_eq!(subcycle["groups"], cells, "esm {command}, {cells} cells");
                assert_eq!(subcycle["invocations"], 4, "esm {command}, {cells} cells");
                assert_eq!(subcycle["rounds"], 0, "esm {command}, {cells} cells");
            }
        }
    }

    #[test]
    fn plan_writes_the_plan_and_its_states() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        assert!(plan.join("plan.json").is_file());
        let states = read(&plan.join("states.json"));
        assert_eq!(states["states"]["Ramp.c"], serde_json::json!(["x", "y"]));
        assert_eq!(states["states"]["Ramp.s"], serde_json::json!([]));
        assert_eq!(states["index_sets"], serde_json::json!({"x": 3, "y": 2}));
        let model = Path::new(states["model"].as_str().unwrap());
        assert!(
            model.is_absolute() && model.ends_with("grid.esm"),
            "{model:?}"
        );
    }

    #[test]
    fn gridded_fixture_config_is_reusable_and_runs_with_the_inline_test_override() {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/conformance/pde_inline_ic_param_override/fixtures");
        let config_text =
            std::fs::read(fixture_dir.join("ic_param_override_rank3.run.json")).unwrap();
        let config: Value = serde_json::from_slice(&config_text).unwrap();
        let model_name = config["model"].as_str().unwrap();
        let model_text = std::fs::read(fixture_dir.join(model_name)).unwrap();

        // The browser planner uses this logical filename for all config bytes.
        earthsci_integrator_planner::plan_in_memory(
            "run.json",
            &config_text,
            &model_text,
            &Default::default(),
            &earthsci_integrator_planner::astdiff::AstDiffBands,
        )
        .expect("the fixture config plans under the browser's filename");

        let mut model: Value = serde_json::from_slice(&model_text).unwrap();
        let component = &mut model["models"]["M"];
        let test = component["tests"][0].clone();
        let amp = &test["parameter_overrides"]["amp"];
        let default = &mut component["variables"]["amp"]["default"];
        assert_ne!(*default, *amp);
        // `esm plan` builds the input document. Apply the inline test's
        // parameter override to this copy before the planner builds its IC.
        *default = amp.clone();

        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("alternate.run.json");
        std::fs::write(&config_path, config_text).unwrap();
        std::fs::write(dir.path().join(model_name), model.to_string()).unwrap();
        let plan = plan_with_config(dir.path(), &config_path);
        let out_json = dir.path().join("out.json");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--format",
            "json",
            "-o",
            out_json.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let result = read(&out_json);
        assert_eq!(result["time"], serde_json::json!([0.0, 1.0]));
        let field: Vec<f64> = result["states"]["M.w"]["values"][0]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect();
        let actual = [
            field[0],
            *field.last().unwrap(),
            field.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            field.iter().copied().fold(f64::INFINITY, f64::min),
            result["states"]["M.s"]["values"][1][0].as_f64().unwrap(),
        ];
        let assertions = test["assertions"].as_array().unwrap();
        assert_eq!(actual.len(), assertions.len());
        let tolerance = &model["models"]["M"]["tolerance"];
        let reltol = tolerance["rel"].as_f64().unwrap();
        let abstol = tolerance["abs"].as_f64().unwrap();
        for (got, assertion) in actual.into_iter().zip(assertions) {
            let expected = assertion["expected"].as_f64().unwrap();
            assert!(
                earthsci_ast::check_assertion(got, expected, reltol, abstol),
                "assertion {assertion}: got {got}, expected {expected}"
            );
        }
    }

    /// Every cell at every output time, in the documented layout: one array
    /// per time, column-major over the shape.
    #[test]
    fn run_writes_every_state_at_every_macro_step() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        let out_json = dir.path().join("out.json");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--format",
            "json",
            "-o",
            out_json.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let v = read(&out_json);
        assert_eq!(v["index_sets"], serde_json::json!({"x": 3, "y": 2}));
        let t: Vec<f64> = v["time"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect();
        assert_eq!(t, [0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(
            v["states"]["Ramp.c"]["shape"],
            serde_json::json!(["x", "y"])
        );
        let c = v["states"]["Ramp.c"]["values"].as_array().unwrap();
        assert_eq!(c.len(), t.len());
        for (ti, row) in t.iter().zip(c) {
            let row: Vec<f64> = row
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect();
            assert_eq!(row.len(), 6);
            for j in 1..=2 {
                for i in 1..=3 {
                    let got = row[(i - 1) + 3 * (j - 1)];
                    let want = (i as f64 + 10.0 * j as f64) * ti;
                    assert!(
                        (got - want).abs() < 1e-9,
                        "c[{i},{j}]({ti}) = {got}, want {want}"
                    );
                }
            }
        }
        assert_eq!(v["states"]["Ramp.s"]["shape"], serde_json::json!([]));
        let s = v["states"]["Ramp.s"]["values"].as_array().unwrap();
        assert_eq!(s.len(), t.len());
        for (ti, row) in t.iter().zip(s) {
            let row = row.as_array().unwrap();
            assert_eq!(row.len(), 1);
            let got = row[0].as_f64().unwrap();
            let want = 1.0 + 2.0 * ti;
            assert!((got - want).abs() < 1e-9, "s({ti}) = {got}, want {want}");
        }
    }

    #[test]
    fn run_writes_only_the_states_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        let out_json = dir.path().join("out.json");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--state",
            "Ramp.s",
            "--format",
            "json",
            "-o",
            out_json.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let v = read(&out_json);
        let keys: Vec<&String> = v["states"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["Ramp.s"]);

        let out = esm(&["run", plan.to_str().unwrap(), "--state", "Ramp.q"]);
        assert!(!out.status.success());
        assert!(stderr(&out).contains("no such state"), "{}", stderr(&out));
    }

    #[test]
    fn run_streams_zarr_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        let store = dir.path().join("out.zarr");
        let args = ["run", plan.to_str().unwrap(), "-o", store.to_str().unwrap()];
        let out = esm(&args);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(read(&store.join("zarr.json"))["zarr_format"], 3);
        assert_eq!(read(&store.join("output_manifest.json"))["n_records"], 5);
        let c = read(&store.join("Ramp.c/zarr.json"));
        assert_eq!(c["dimension_names"], serde_json::json!(["time", "x", "y"]));
        assert_eq!(c["shape"], serde_json::json!([5, 3, 2]));
        assert_eq!(c["attributes"]["units"], "1");
        assert_eq!(read(&store.join("x/zarr.json"))["attributes"]["units"], "m");
        assert_eq!(
            read(&store.join("Ramp.s/zarr.json"))["shape"],
            serde_json::json!([5])
        );

        let out = esm(&args);
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("existing output stream"),
            "{}",
            stderr(&out)
        );
        assert_eq!(read(&store.join("output_manifest.json"))["n_records"], 5);
    }

    #[test]
    fn run_streams_only_selected_states_without_a_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        std::fs::remove_file(plan.join("states.json")).unwrap();
        let store = dir.path().join("out.zarr");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--state",
            "Ramp.c",
            "--format",
            "zarr",
            "-o",
            store.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let c = read(&store.join("Ramp.c/zarr.json"));
        assert_eq!(c["shape"], serde_json::json!([5, 3, 2]));
        assert!(!store.join("Ramp.s").exists());
    }

    #[test]
    fn run_reuses_planned_coordinates_without_a_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let config = inputs(dir.path());
        let mut doc = read(&config);
        doc["output"] = serde_json::json!({
            "sinks": [{"path": "planned.zarr", "variables": ["Ramp.c"]}]
        });
        std::fs::write(&config, doc.to_string()).unwrap();
        let plan = plan_with_config(dir.path(), &config);
        std::fs::remove_file(plan.join("states.json")).unwrap();
        let store = dir.path().join("out.zarr");
        let out = esm(&["run", plan.to_str().unwrap(), "-o", store.to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        let x = read(&store.join("x/zarr.json"));
        assert_eq!(x["attributes"]["units"], "m");
        assert_eq!(x["attributes"]["axis"], "X");
        assert_eq!(x["shape"], serde_json::json!([3]));
    }

    #[test]
    fn run_refuses_an_existing_zarr_group_without_overwriting_it() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        let store = dir.path().join("existing.zarr");
        std::fs::create_dir(&store).unwrap();
        let metadata = store.join("zarr.json");
        let original =
            br#"{"zarr_format":3,"node_type":"group","attributes":{"title":"Existing"}}"#;
        std::fs::write(&metadata, original).unwrap();

        let out = esm(&["run", plan.to_str().unwrap(), "-o", store.to_str().unwrap()]);
        assert!(!out.status.success());
        assert!(stderr(&out).contains("existing output stream or Zarr group"));
        assert_eq!(std::fs::read(&metadata).unwrap(), original);
        assert!(!store.join("time").exists());
    }

    #[test]
    fn run_refuses_json_destinations_that_overlap_a_configured_sink() {
        let dir = tempfile::tempdir().unwrap();
        let config = inputs(dir.path());
        let mut doc = read(&config);
        doc["output"] = serde_json::json!({
            "sinks": [{"path": "planned.zarr", "group": "ramp", "variables": ["Ramp.s"]}]
        });
        std::fs::write(&config, doc.to_string()).unwrap();
        let plan = plan_with_config(dir.path(), &config);
        let store = dir.path().join("planned.zarr");
        for target in [
            store.join("zarr.json"),
            store.join("ramp/output_manifest.json"),
        ] {
            let out = esm(&[
                "run",
                plan.to_str().unwrap(),
                "--format",
                "json",
                "-o",
                target.to_str().unwrap(),
            ]);
            assert!(!out.status.success());
            assert!(stderr(&out).contains("overlaps configured Zarr sink"));
            assert!(!store.exists());
        }
    }

    #[test]
    fn run_json_preserves_planned_stops_for_variable_steps() {
        let dir = tempfile::tempdir().unwrap();
        let config = inputs(dir.path());
        let model = dir.path().join("grid.esm");
        let mut doc = read(&model);
        doc["models"]["Ramp"]["equations"][1]["rhs"] =
            serde_json::json!({"op": "*", "args": [-1, "s"]});
        std::fs::write(&model, doc.to_string()).unwrap();

        let mut doc = read(&config);
        doc["operators"] = serde_json::json!({"trend": {"select": {"components": ["Ramp"]}}});
        doc["schedule"] = serde_json::json!({"leaf": "trend", "alg": "ForwardEuler", "dt": "step"});
        doc["step"] = serde_json::json!({"limits": [{"max": 1}], "hit": ["output"]});
        doc["output"] = serde_json::json!({
            "saveat": 0.25,
            "stream_only": true,
            "sinks": [{"path": "planned.zarr", "variables": ["Ramp.s"], "saveat": 1}]
        });
        std::fs::write(&config, doc.to_string()).unwrap();
        let plan = plan_with_config(dir.path(), &config);
        let file = dir.path().join("out.json");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--format",
            "json",
            "-o",
            file.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let json = read(&file);
        assert_eq!(json["time"], serde_json::json!([0.0, 1.0]));
        assert_eq!(
            json["states"]["Ramp.s"]["values"],
            serde_json::json!([[1.0], [0.31640625]])
        );
    }

    #[test]
    fn run_honors_configured_sinks_without_a_cli_output_path() {
        let dir = tempfile::tempdir().unwrap();
        let config = inputs(dir.path());
        let mut doc = read(&config);
        doc["step"]["hit"] = serde_json::json!(["output"]);
        doc["output"] = serde_json::json!({
            "stream_only": true,
            "sinks": [{"path": "planned.zarr", "group": "ramp", "variables": ["Ramp.s"], "saveat": 0.5}]
        });
        std::fs::write(&config, doc.to_string()).unwrap();
        let plan = dir.path().join("plan");
        let out = esm(&[
            "plan",
            config.to_str().unwrap(),
            "-o",
            plan.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let out = esm(&["run", plan.to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains("At t = 1 s"));
        let store = dir.path().join("planned.zarr/ramp");
        assert_eq!(read(&store.join("output_manifest.json"))["n_records"], 3);
        assert!(store.join("Ramp.s/zarr.json").is_file());
        assert!(!store.join("Ramp.c").exists());
    }

    /// Without --output, the end-of-run summary.
    #[test]
    fn run_without_output_prints_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        let out = esm(&["run", plan.to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("At t = 1 s"), "{stdout}");
        // c[3,2] = 23 t is the largest cell at t = 1.
        assert!(stdout.contains("2.30000e1"), "{stdout}");
    }

    /// --start and --end replace the run configuration's interval.
    #[test]
    fn plan_takes_the_interval_from_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &["--start", "0", "--duration", "0.5"]);
        let out_json = dir.path().join("out.json");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--format",
            "json",
            "-o",
            out_json.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let v = read(&out_json);
        assert_eq!(v["time"], serde_json::json!([0.0, 0.25, 0.5]));
    }

    /// --start alone keeps the run configuration's end.
    #[test]
    fn plan_start_alone_keeps_the_configured_end() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &["--start", "0.5"]);
        let out_json = dir.path().join("out.json");
        let out = esm(&[
            "run",
            plan.to_str().unwrap(),
            "--format",
            "json",
            "-o",
            out_json.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", stderr(&out));
        let v = read(&out_json);
        assert_eq!(v["time"], serde_json::json!([0.5, 0.75, 1.0]));
    }

    /// A `states.json` written for another plan is refused, not used to
    /// label this one.
    #[test]
    fn run_refuses_a_states_file_of_another_plan() {
        let dir = tempfile::tempdir().unwrap();
        let a = plan(dir.path(), &[]);
        let other = tempfile::tempdir().unwrap();
        let b = plan(other.path(), &["--end", "0.5"]);
        std::fs::copy(b.join("states.json"), a.join("states.json")).unwrap();
        let out = esm(&["run", a.to_str().unwrap()]);
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("written for another plan.json"),
            "{}",
            stderr(&out)
        );
    }

    #[test]
    fn a_malformed_url_override_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan(dir.path(), &[]);
        let out = esm(&["run", plan.to_str().unwrap(), "--url", "nei"]);
        assert!(!out.status.success());
        assert!(stderr(&out).contains("SOURCE=TEMPLATE"), "{}", stderr(&out));
    }
}
