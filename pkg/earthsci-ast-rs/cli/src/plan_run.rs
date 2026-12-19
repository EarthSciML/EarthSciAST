//! `esm plan` and `esm run`: EarthSciIntegrator's two steps as separate
//! commands. `esm plan` plans a run configuration and writes the plan
//! directory; `esm run` loads that directory, reads the data the plan needs
//! and integrates it.
//!
//! Splitting the two matters for large models: planning one (deriving each
//! operator's right-hand-side and Jacobian documents) can take many minutes,
//! and a plan is reused for every run of the same configuration. `esm
//! simulate --backend integrator` does both in one go, for small documents.
//!
//! The plan directory is EarthSciIntegrator's own format, which every
//! EarthSciIntegrator runtime reads. `esm plan` adds one file to it,
//! `states.json`: each state's index sets, their sizes, the model's
//! absolute path, the run configuration's directory and a hash of the
//! `plan.json` they describe, which the plan itself does not record and
//! `esm run` uses to label its output and find the model.

use std::path::PathBuf;

use crate::args::RunFormat;

#[cfg(feature = "integrator")]
use crate::esm_impl::fail;

/// The file `esm plan` adds to a plan directory.
#[cfg(feature = "integrator")]
const STATES_FILE: &str = "states.json";

/// The refusal of `esm plan`, `esm run` and `esm analyze` in a build without
/// the integrator.
#[cfg(not(feature = "integrator"))]
pub(crate) fn needs_integrator(command: &str) -> Box<dyn std::error::Error> {
    crate::esm_impl::fail(format!(
        "{command} runs EarthSciIntegrator, which this build of `esm` does not \
         have: rebuild with `--features integrator`"
    ))
}

/// `esm plan`.
pub(crate) fn run_plan(
    run_config: PathBuf,
    out: PathBuf,
    start: Option<f64>,
    end: Option<f64>,
    duration: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(feature = "integrator"))]
    {
        let _ = (run_config, out, start, end, duration);
        Err(needs_integrator("esm plan"))
    }
    #[cfg(feature = "integrator")]
    {
        imp::plan(run_config, out, start, end, duration)
    }
}

/// `esm run`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_run(
    plan_dir: PathBuf,
    model: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    url: Vec<String>,
    state: Vec<String>,
    output: Option<PathBuf>,
    format: RunFormat,
    compiler: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(feature = "integrator"))]
    {
        let _ = (
            plan_dir, model, cache_dir, url, state, output, format, compiler,
        );
        Err(needs_integrator("esm run"))
    }
    #[cfg(feature = "integrator")]
    {
        imp::run(
            plan_dir, model, cache_dir, url, state, output, format, compiler,
        )
    }
}

/// The fixed macro step of a run configuration, in seconds: its `step.dt`, a
/// number of seconds or a duration such as `"15 min"` (EarthSciIntegrator
/// spec/run-config.md §2.2). `None` when it gives none; refused when it is
/// not a positive, finite duration, rather than read as no step (which
/// would drop every intermediate output).
#[cfg(feature = "integrator")]
fn fixed_step(rc: &earthsci_integrator::config::RunConfig) -> Result<Option<f64>, String> {
    let Some(dt) = rc.step.as_ref().and_then(|s| s.dt.as_ref()) else {
        return Ok(None);
    };
    earthsci_integrator::config::parse_duration(dt)
        .map(Some)
        .map_err(|_| format!("step.dt {dt} is not a positive, finite duration"))
}

/// CLI file outputs sample every fixed macro-step boundary, or the end for
/// variable macro steps. The runtime writes the initial state separately.
#[cfg(feature = "integrator")]
pub(crate) fn output_times(
    rc: &earthsci_integrator::config::RunConfig,
    tspan: (f64, f64),
) -> Result<Vec<f64>, String> {
    use earthsci_ast::extension::simulate::fixed_step_output_times;
    Ok(fixed_step_output_times(fixed_step(rc)?, tspan)?.unwrap_or_else(|| vec![tspan.1]))
}

#[cfg(feature = "integrator")]
mod imp {
    use super::{RunFormat, STATES_FILE, fail};
    use crate::stream_output::{self, Layout};
    use earthsci_integrator::forcing::DataOptions;
    use earthsci_integrator::planned::load_plan_with;
    use earthsci_integrator_planner::astdiff::AstDiffBands;
    use earthsci_integrator_planner::settings::sha256_hex;
    use indexmap::IndexMap;
    use serde::Serialize;
    use serde::ser::{SerializeSeq, Serializer};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    type Res = Result<(), Box<dyn std::error::Error>>;

    fn read_json(path: &Path) -> Result<Value, Box<dyn std::error::Error>> {
        let text =
            std::fs::read_to_string(path).map_err(|e| fail(format!("{}: {e}", path.display())))?;
        serde_json::from_str(&text).map_err(|e| fail(format!("{}: {e}", path.display())))
    }

    /// The run interval the command line gives, in the run configuration's
    /// `time` form, or `None` to keep the run configuration's own. It starts
    /// from the run configuration's `time` object and replaces only what the
    /// command line gives: `--start` alone keeps its end (or duration), and
    /// `--end` or `--duration` alone keeps its start, a timestamp as well as
    /// a number of seconds.
    pub(super) fn interval(
        rc: &Path,
        start: Option<f64>,
        end: Option<f64>,
        duration: Option<String>,
    ) -> Result<Option<Value>, Box<dyn std::error::Error>> {
        if start.is_none() && end.is_none() && duration.is_none() {
            return Ok(None);
        }
        let config = read_json(rc)?;
        let mut time = match config.get("time") {
            Some(Value::Object(t)) => t.clone(),
            _ => serde_json::Map::new(),
        };
        if let Some(s) = start {
            time.insert("start".into(), json!(s));
        }
        match (end, duration) {
            (Some(e), _) => {
                time.remove("duration");
                time.insert("end".into(), json!(e));
            }
            (None, Some(d)) => {
                time.remove("end");
                let d = match d.trim().parse::<f64>() {
                    Ok(seconds) => json!(seconds),
                    Err(_) => json!(d),
                };
                time.insert("duration".into(), d);
            }
            (None, None) => {}
        }
        if !time.contains_key("start") {
            return Err(fail(format!(
                "{} gives no time.start to keep; pass --start",
                rc.display()
            )));
        }
        if !time.contains_key("end") && !time.contains_key("duration") {
            return Err(fail(format!(
                "{} gives no time.end or time.duration to keep; pass --end or --duration",
                rc.display()
            )));
        }
        Ok(Some(Value::Object(time)))
    }

    pub(super) fn plan(
        run_config: PathBuf,
        out: PathBuf,
        start: Option<f64>,
        end: Option<f64>,
        duration: Option<String>,
    ) -> Res {
        #[allow(clippy::needless_update)]
        let options = earthsci_integrator_planner::Options {
            time: interval(&run_config, start, end, duration)?,
            // Every other planner option keeps its default (EarthSciIntegrator
            // 0.5.0 has none; main adds `validate`, D188).
            ..Default::default()
        };
        let t0 = Instant::now();
        println!("Planning {}", run_config.display());
        let planned = earthsci_integrator_planner::plan(&run_config, &options, &AstDiffBands)
            .map_err(|e| {
                fail(format!(
                    "{}: the planner refused the run: {e}",
                    run_config.display()
                ))
            })?;
        planned
            .write(&out)
            .map_err(|e| fail(format!("writing the plan to {}: {e}", out.display())))?;

        let model = &planned.model;
        let states: serde_json::Map<String, Value> = model
            .states
            .iter()
            .map(|s| (s.clone(), json!(model.shapes[s])))
            .collect();
        let used: std::collections::BTreeSet<&String> = model.shapes.values().flatten().collect();
        let index_sets: serde_json::Map<String, Value> = model
            .index_sets
            .iter()
            .filter(|(name, _)| used.contains(name))
            .map(|(name, n)| (name.clone(), json!(n)))
            .collect();
        let model_path = std::fs::canonicalize(&model.path).unwrap_or_else(|_| model.path.clone());
        // The planner writes `inputs.model.path` relative to the run
        // configuration's directory, which the plan does not record.
        let rc_dir = std::fs::canonicalize(&run_config)
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let plan_json = out.join("plan.json");
        let plan_bytes =
            std::fs::read(&plan_json).map_err(|e| fail(format!("{}: {e}", plan_json.display())))?;
        let sidecar = json!({
            "model": model_path.to_string_lossy(),
            "run_config_dir": rc_dir.map(|d| d.to_string_lossy().into_owned()),
            "plan_sha256": sha256_hex(&plan_bytes),
            "index_sets": index_sets,
            "states": states,
            "zarr": Layout::from_model(model),
        });
        let path = out.join(STATES_FILE);
        std::fs::write(&path, serde_json::to_vec_pretty(&sidecar).expect("JSON"))
            .map_err(|e| fail(format!("{}: {e}", path.display())))?;

        let n: usize = model
            .states
            .iter()
            .map(|s| {
                model.shapes[s]
                    .iter()
                    .map(|x| model.index_sets[x] as usize)
                    .product::<usize>()
            })
            .sum();
        println!(
            "Planned {} operators over {} states ({n} values), run {} → {} s, in {:.1} s",
            planned.operators.len(),
            model.states.len(),
            planned.interval.start,
            planned.interval.end,
            t0.elapsed().as_secs_f64()
        );
        println!("Wrote {}", out.display());
        Ok(())
    }

    /// What `esm plan` recorded beside the plan, when the plan directory
    /// has it.
    pub(super) struct Sidecar {
        /// The model's absolute path.
        pub(super) model: Option<PathBuf>,
        /// The run configuration's directory, which the plan's
        /// `inputs.model.path` is relative to.
        pub(super) run_config_dir: Option<PathBuf>,
        /// The hash of the `plan.json` this file describes.
        pub(super) plan_sha256: String,
        pub(super) index_sets: BTreeMap<String, u64>,
        /// Each state's index sets.
        pub(super) states: BTreeMap<String, Vec<String>>,
        /// Metadata for CLI Zarr output, when recorded by `esm plan`.
        pub(super) zarr: Option<Layout>,
    }

    fn sidecar(dir: &Path) -> Result<Option<Sidecar>, Box<dyn std::error::Error>> {
        let path = dir.join(STATES_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let v = read_json(&path)?;
        let bad = || {
            fail(format!(
                "{}: not the file `esm plan` writes",
                path.display()
            ))
        };
        let index_sets = v["index_sets"]
            .as_object()
            .ok_or_else(bad)?
            .iter()
            .map(|(k, n)| n.as_u64().map(|n| (k.clone(), n)).ok_or_else(bad))
            .collect::<Result<_, _>>()?;
        let states = v["states"]
            .as_object()
            .ok_or_else(bad)?
            .iter()
            .map(|(k, s)| {
                s.as_array()
                    .and_then(|a| a.iter().map(|x| x.as_str().map(String::from)).collect())
                    .map(|s| (k.clone(), s))
                    .ok_or_else(bad)
            })
            .collect::<Result<_, _>>()?;
        let plan_sha256 = v["plan_sha256"].as_str().ok_or_else(bad)?.to_string();
        Ok(Some(Sidecar {
            model: v["model"].as_str().map(PathBuf::from),
            run_config_dir: v["run_config_dir"].as_str().map(PathBuf::from),
            plan_sha256,
            index_sets,
            states,
            zarr: v
                .get("zarr")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?,
        }))
    }

    /// The model `esm run` hands the runtime: the command line's, else the
    /// one `esm plan` recorded, else the plan's `inputs.model.path`, which
    /// the planner writes relative to the run configuration's directory:
    /// the one `esm plan` recorded, else the current directory (where `esm
    /// plan RUN_CONFIG` finds a bare file name). Only a plan that reads data
    /// needs one, and when none of those exists the run is refused here,
    /// naming every path tried.
    pub(super) fn model_path(
        given: Option<PathBuf>,
        side: Option<&Sidecar>,
        plan: &Value,
    ) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
        if given.is_some() {
            return Ok(given);
        }
        if plan
            .get("forcing")
            .and_then(Value::as_object)
            .is_none_or(serde_json::Map::is_empty)
        {
            return Ok(None);
        }
        let mut tried = Vec::new();
        if let Some(m) = side.and_then(|s| s.model.clone()) {
            tried.push(m);
        }
        if let Some(p) = plan.pointer("/inputs/model/path").and_then(Value::as_str) {
            let p = Path::new(p);
            if p.is_absolute() {
                tried.push(p.to_path_buf());
            } else {
                if let Some(d) = side.and_then(|s| s.run_config_dir.as_ref()) {
                    tried.push(d.join(p));
                }
                if let Ok(cwd) = std::env::current_dir() {
                    tried.push(cwd.join(p));
                }
            }
        }
        if let Some(m) = tried.iter().find(|m| m.is_file()) {
            return Ok(Some(m.clone()));
        }
        let tried: Vec<String> = tried.iter().map(|m| m.display().to_string()).collect();
        Err(fail(format!(
            "the plan reads data, which needs its model, and no model was found{}; \
             pass it with --model",
            if tried.is_empty() {
                String::new()
            } else {
                format!(" (tried {})", tried.join(", "))
            }
        )))
    }

    /// Whether `states.json` describes the `plan.json` beside it: written
    /// for it (its hash), with every state's element count the loaded
    /// plan's.
    fn check_sidecar(
        dir: &Path,
        side: &Sidecar,
        plan_bytes: &[u8],
        state_dofs: &BTreeMap<String, Vec<usize>>,
    ) -> Res {
        let stale = |why: String| {
            fail(format!(
                "{}: {why}; re-run `esm plan`",
                dir.join(STATES_FILE).display()
            ))
        };
        if side.plan_sha256 != sha256_hex(plan_bytes) {
            return Err(stale("written for another plan.json".into()));
        }
        for (name, dofs) in state_dofs {
            let len = side.states.get(name).map(|sets| {
                sets.iter()
                    .map(|x| side.index_sets.get(x).copied().unwrap_or(0) as usize)
                    .product::<usize>()
            });
            if len != Some(dofs.len()) {
                return Err(stale(format!("state {name} does not match the plan")));
            }
        }
        Ok(())
    }

    /// One state's end-of-run summary line: its min, mean and max, NaN when
    /// any element is NaN, and the count of non-finite elements when there
    /// are any.
    pub(super) fn summary_line(name: &str, x: &[f64]) -> String {
        if x.is_empty() {
            return format!("  {name:<40} (no elements)");
        }
        let nan = x.iter().any(|v| v.is_nan());
        let (min, max) = if nan {
            (f64::NAN, f64::NAN)
        } else {
            x.iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                    (lo.min(v), hi.max(v))
                })
        };
        let mean = x.iter().sum::<f64>() / x.len() as f64;
        let mut line = format!("  {name:<40} {min:>12.5e} {mean:>12.5e} {max:>12.5e}");
        let nonfinite = x.iter().filter(|v| !v.is_finite()).count();
        if nonfinite > 0 {
            line.push_str(&format!("  ({nonfinite} of {} not finite)", x.len()));
        }
        line
    }

    #[derive(Serialize)]
    struct JsonRun<'a> {
        time: Vec<f64>,
        index_sets: Option<&'a BTreeMap<String, u64>>,
        states: IndexMap<&'a str, JsonState<'a>>,
    }

    #[derive(Serialize)]
    struct JsonState<'a> {
        shape: Option<&'a [String]>,
        values: JsonStateValues<'a>,
    }

    struct JsonStateValues<'a> {
        samples: &'a [(f64, Vec<f64>)],
        dofs: &'a [usize],
    }

    impl Serialize for JsonStateValues<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            // Reuse one row while writing the retained output samples.
            let mut sequence = serializer.serialize_seq(Some(self.samples.len()))?;
            let mut row = Vec::with_capacity(self.dofs.len());
            for (_, state) in self.samples {
                row.extend(self.dofs.iter().map(|&j| state[j]));
                sequence.serialize_element(&row)?;
                row.clear();
            }
            sequence.end()
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        dir: PathBuf,
        model: Option<PathBuf>,
        cache_dir: Option<PathBuf>,
        url: Vec<String>,
        wanted: Vec<String>,
        output: Option<PathBuf>,
        format: RunFormat,
        compiler: Option<String>,
    ) -> Res {
        // A value outside the closed vocabulary is `compiler_unknown`; one this
        // build or the integrator cannot serve is refused when the plan loads.
        let compiler = compiler
            .as_deref()
            .map(earthsci_ast::Compiler::parse_named)
            .transpose()
            .map_err(|e| fail(e.to_string()))?;
        let plan_json = dir.join("plan.json");
        let plan_bytes =
            std::fs::read(&plan_json).map_err(|e| fail(format!("{}: {e}", plan_json.display())))?;
        let plan: Value = serde_json::from_slice(&plan_bytes)
            .map_err(|e| fail(format!("{}: {e}", plan_json.display())))?;
        let side = sidecar(&dir)?;
        let mut data = DataOptions {
            model: model_path(model, side.as_ref(), &plan)?,
            cache_dir: crate::data_sources::integrator_cache_dir(cache_dir),
            compiler,
            ..Default::default()
        };
        for kv in &url {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| fail(format!("--url {kv:?}: expected SOURCE=TEMPLATE")))?;
            data.url_overrides.insert(k.to_string(), v.to_string());
        }

        let t0 = Instant::now();
        println!("Loading the plan in {}", dir.display());
        let mut lp = load_plan_with::<f64>(&dir, &data)
            .map_err(|e| fail(format!("{}: {e}", dir.display())))?;
        let names: Vec<String> = if wanted.is_empty() {
            lp.state_dofs.keys().cloned().collect()
        } else {
            for w in &wanted {
                if !lp.state_dofs.contains_key(w) {
                    let known: Vec<&str> = lp.state_dofs.keys().map(String::as_str).collect();
                    return Err(fail(format!(
                        "--state {w}: the plan has no such state (it has {})",
                        known.join(", ")
                    )));
                }
            }
            wanted
        };
        // The labels, checked against the loaded plan before integrating.
        if let Some(sd) = &side {
            check_sidecar(&dir, sd, &plan_bytes, &lp.state_dofs)?;
        }

        let tspan = lp.tspan;
        let state_dofs = lp.state_dofs;
        if let Some(path) = &output {
            let times = super::output_times(&lp.run_config, tspan).map_err(fail)?;
            if format == RunFormat::Zarr {
                let fallback;
                let layout = match side.as_ref().and_then(|s| s.zarr.as_ref()) {
                    Some(layout) => layout,
                    None => {
                        fallback = Layout::from_plan(&dir, &plan, &names).map_err(fail)?;
                        &fallback
                    }
                };
                layout
                    .add_sink(&mut lp.run_config, path, times, &names, &state_dofs)
                    .map_err(fail)?;
            } else {
                stream_output::check_buffered_path(&lp.run_config, path).map_err(fail)?;
            }
        }
        let spec = stream_output::forward_spec(
            lp.problem,
            &mut lp.run_config,
            tspan,
            lp.timeline.refresh_times(),
            output.is_some() && format == RunFormat::Json,
        )
        .map_err(fail)?;
        // esm run uses one executor thread. Keep groups in order to avoid
        // Integrator 0.9 sorting them by cost on every lock-step subcycle.
        spec.set_lanes(1);
        let loaded = t0.elapsed().as_secs_f64();
        println!(
            "Loaded in {loaded:.1} s; integrating {} → {} s",
            tspan.0, tspan.1
        );
        let fwd = match spec.forward(&spec.u0(), &spec.problem.p) {
            Ok(r) => r,
            Err(e) => {
                let mut msg = format!("integration failed: {e}");
                for op in &spec.problem.operators {
                    if let Some(f) = op.fault() {
                        msg.push_str(&format!("\n  operator {}: {f}", op.name()));
                    }
                }
                return Err(fail(msg));
            }
        };
        println!(
            "Integrated in {:.1} s: {} accepted and {} rejected steps, {} right-hand-side calls",
            t0.elapsed().as_secs_f64() - loaded,
            fwd.accepted,
            fwd.rejected,
            fwd.rhs_calls
        );

        match output {
            Some(path) if format == RunFormat::Zarr => {
                println!("Streamed {} states to {}", names.len(), path.display());
            }
            Some(path) => {
                let doc = JsonRun {
                    time: fwd.outputs.iter().map(|(t, _)| *t).collect(),
                    index_sets: side.as_ref().map(|s| &s.index_sets),
                    states: names
                        .iter()
                        .map(|name| {
                            let shape = side.as_ref().and_then(|s| s.states.get(name));
                            let values = JsonStateValues {
                                samples: &fwd.outputs,
                                dofs: &state_dofs[name],
                            };
                            let state = JsonState {
                                shape: shape.map(Vec::as_slice),
                                values,
                            };
                            (name.as_str(), state)
                        })
                        .collect(),
                };
                let file = std::fs::File::create(&path)
                    .map_err(|e| fail(format!("{}: {e}", path.display())))?;
                let mut w = std::io::BufWriter::new(file);
                serde_json::to_writer(&mut w, &doc)
                    .map_err(|e| fail(format!("{}: {e}", path.display())))?;
                w.flush()
                    .map_err(|e| fail(format!("{}: {e}", path.display())))?;
                println!(
                    "Wrote {} states at {} times to {}",
                    names.len(),
                    doc.time.len(),
                    path.display()
                );
            }
            None => {
                let u = fwd.final_state();
                println!("At t = {} s:", tspan.1);
                println!(
                    "  {:<40} {:>12} {:>12} {:>12}",
                    "state", "min", "mean", "max"
                );
                for name in &names {
                    let x: Vec<f64> = state_dofs[name].iter().map(|&j| u[j]).collect();
                    println!("{}", summary_line(name, &x));
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "integrator"))]
mod tests {
    use super::imp::{Sidecar, interval, model_path, summary_line};
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};

    fn run_config(dir: &Path, time: Value) -> PathBuf {
        let rc = dir.join("run.json");
        let doc = json!({"esm_integrator": "0.1.0", "model": "m.esm", "time": time});
        std::fs::write(&rc, doc.to_string()).unwrap();
        rc
    }

    #[test]
    fn start_alone_keeps_the_end_and_every_other_key() {
        let dir = tempfile::tempdir().unwrap();
        let rc = run_config(
            dir.path(),
            json!({"start": 0, "duration": "2 h", "note": "kept"}),
        );
        let t = interval(&rc, Some(600.0), None, None).unwrap().unwrap();
        assert_eq!(
            t,
            json!({"start": 600.0, "duration": "2 h", "note": "kept"})
        );
    }

    #[test]
    fn end_alone_keeps_a_timestamp_start() {
        let dir = tempfile::tempdir().unwrap();
        let rc = run_config(
            dir.path(),
            json!({"start": "2021-03-01T00:00:00Z", "duration": 60}),
        );
        let t = interval(&rc, None, Some(7200.0), None).unwrap().unwrap();
        assert_eq!(t, json!({"start": "2021-03-01T00:00:00Z", "end": 7200.0}));
        let t = interval(&rc, None, None, Some("30 min".into()))
            .unwrap()
            .unwrap();
        assert_eq!(
            t,
            json!({"start": "2021-03-01T00:00:00Z", "duration": "30 min"})
        );
    }

    #[test]
    fn an_interval_with_nothing_to_keep_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let rc = run_config(dir.path(), json!({"start": 0}));
        let e = interval(&rc, Some(1.0), None, None).unwrap_err();
        assert!(e.to_string().contains("--end or --duration"), "{e}");
        let rc = run_config(dir.path(), Value::Null);
        let e = interval(&rc, None, Some(1.0), None).unwrap_err();
        assert!(e.to_string().contains("pass --start"), "{e}");
        assert!(interval(&rc, None, None, None).unwrap().is_none());
    }

    fn sidecar(model: Option<PathBuf>, rc_dir: Option<PathBuf>) -> Sidecar {
        Sidecar {
            model,
            run_config_dir: rc_dir,
            plan_sha256: String::new(),
            index_sets: Default::default(),
            states: Default::default(),
            zarr: None,
        }
    }

    /// `inputs.model.path` is relative to the run configuration's
    /// directory, not to the plan directory.
    #[test]
    fn the_plans_model_path_is_relative_to_the_run_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let rc_dir = dir.path().join("config");
        std::fs::create_dir_all(rc_dir.join("models")).unwrap();
        let model = rc_dir.join("models/m.esm");
        std::fs::write(&model, "{}").unwrap();
        let plan = json!({"forcing": {"f": {}}, "inputs": {"model": {"path": "models/m.esm"}}});
        // The recorded model moved: the run configuration's directory.
        let side = sidecar(Some(dir.path().join("gone.esm")), Some(rc_dir.clone()));
        assert_eq!(model_path(None, Some(&side), &plan).unwrap(), Some(model));
        // The command line's wins, and a plan without data needs none.
        let given = PathBuf::from("/given.esm");
        assert_eq!(
            model_path(Some(given.clone()), Some(&side), &plan).unwrap(),
            Some(given)
        );
        assert_eq!(model_path(None, Some(&side), &json!({})).unwrap(), None);
    }

    #[test]
    fn a_plan_with_data_and_no_model_is_refused_naming_the_paths_tried() {
        let dir = tempfile::tempdir().unwrap();
        let plan = json!({"forcing": {"f": {}}, "inputs": {"model": {"path": "nowhere/m.esm"}}});
        let side = sidecar(None, Some(dir.path().to_path_buf()));
        let e = model_path(None, Some(&side), &plan)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--model"), "{e}");
        assert!(
            e.contains(&dir.path().join("nowhere/m.esm").display().to_string()),
            "{e}"
        );
    }

    #[test]
    fn the_summary_reports_non_finite_values_and_empty_states() {
        let line = summary_line("x", &[1.0, f64::NAN, 3.0]);
        assert_eq!(line.matches("NaN").count(), 3, "{line}");
        assert!(line.contains("(1 of 3 not finite)"), "{line}");
        let line = summary_line("x", &[1.0, f64::INFINITY]);
        assert!(line.contains("(1 of 2 not finite)"), "{line}");
        assert!(summary_line("x", &[]).contains("no elements"));
        let line = summary_line("x", &[1.0, 3.0]);
        assert!(
            line.contains("1.00000e0") && line.contains("3.00000e0"),
            "{line}"
        );
        assert!(!line.contains("finite"), "{line}");
    }

    #[test]
    fn a_duration_step_is_read_in_seconds() {
        let rc = |dt: Value| {
            earthsci_integrator::config::RunConfig::from_value(&json!({
                "esm_integrator": earthsci_integrator::SPEC_VERSION,
                "model": "m.esm",
                "schedule": "auto",
                "step": {"dt": dt},
            }))
            .unwrap()
        };
        assert_eq!(super::fixed_step(&rc(json!("15 min"))), Ok(Some(900.0)));
        assert_eq!(super::fixed_step(&rc(json!(60))), Ok(Some(60.0)));
        assert!(super::fixed_step(&rc(json!(0))).is_err());
        assert!(super::fixed_step(&rc(json!("fast"))).is_err());
    }

    #[test]
    fn the_integrator_cache_is_the_one_given_first() {
        let given = PathBuf::from("/cache");
        assert_eq!(
            crate::data_sources::integrator_cache_dir(Some(given.clone())),
            Some(given)
        );
    }
}
