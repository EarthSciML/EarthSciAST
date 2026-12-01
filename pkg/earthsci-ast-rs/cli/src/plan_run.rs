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
//! `states.json`: each state's index sets, their sizes and the model's
//! absolute path, which the plan itself does not record and `esm run` uses
//! to label its output and find the model.

use std::path::PathBuf;

#[cfg(feature = "integrator")]
use crate::esm_impl::fail;

/// The file `esm plan` adds to a plan directory.
#[cfg(feature = "integrator")]
const STATES_FILE: &str = "states.json";

/// The refusal of `esm plan` and `esm run` in a build without the integrator.
#[cfg(not(feature = "integrator"))]
fn needs_integrator(command: &str) -> Box<dyn std::error::Error> {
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
pub(crate) fn run_run(
    plan_dir: PathBuf,
    model: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    url: Vec<String>,
    state: Vec<String>,
    output: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(feature = "integrator"))]
    {
        let _ = (plan_dir, model, cache_dir, url, state, output);
        Err(needs_integrator("esm run"))
    }
    #[cfg(feature = "integrator")]
    {
        imp::run(plan_dir, model, cache_dir, url, state, output)
    }
}

/// Output at every macro-step boundary under a fixed `step.dt`, and at the
/// end of the run otherwise. Under a fixed step an output time must fall on a
/// boundary (EarthSciIntegrator spec/run-config.md §8 rule 9), so these
/// always do.
#[cfg(feature = "integrator")]
pub(crate) fn output_times(dt: Option<f64>, tspan: (f64, f64)) -> Option<Vec<f64>> {
    let dt = dt?;
    let mut t = Vec::new();
    let mut k = 1u64;
    loop {
        let tk = tspan.0 + k as f64 * dt;
        if tk >= tspan.1 - 100.0 * f64::EPSILON * tspan.1.abs().max(1.0) {
            t.push(tspan.1);
            break;
        }
        t.push(tk);
        k += 1;
    }
    Some(t)
}

#[cfg(feature = "integrator")]
mod imp {
    use super::{STATES_FILE, fail, output_times};
    use earthsci_integrator::forcing::DataOptions;
    use earthsci_integrator::planned::load_plan_with;
    use earthsci_integrator::schedule::RunSpec;
    use earthsci_integrator_planner::astdiff::AstDiffBands;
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
    /// `time` form, or `None` to keep the run configuration's own.
    fn interval(
        rc: &Path,
        start: Option<f64>,
        end: Option<f64>,
        duration: Option<String>,
    ) -> Result<Option<Value>, Box<dyn std::error::Error>> {
        if start.is_none() && end.is_none() && duration.is_none() {
            return Ok(None);
        }
        let start = match start {
            Some(s) => s,
            // Only the end moves: keep the run configuration's start.
            None => read_json(rc)?
                .pointer("/time/start")
                .and_then(Value::as_f64)
                .ok_or_else(|| {
                    fail(format!(
                        "{} gives no numeric time.start; pass --start with --end or --duration",
                        rc.display()
                    ))
                })?,
        };
        let mut time = json!({ "start": start });
        match (end, duration) {
            (Some(e), _) => time["end"] = json!(e),
            (None, Some(d)) => {
                time["duration"] = match d.trim().parse::<f64>() {
                    Ok(seconds) => json!(seconds),
                    Err(_) => json!(d),
                }
            }
            (None, None) => {
                return Err(fail("--start needs --end or --duration"));
            }
        }
        Ok(Some(time))
    }

    pub(super) fn plan(
        run_config: PathBuf,
        out: PathBuf,
        start: Option<f64>,
        end: Option<f64>,
        duration: Option<String>,
    ) -> Res {
        let options = earthsci_integrator_planner::Options {
            time: interval(&run_config, start, end, duration)?,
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
        let sidecar = json!({
            "model": model_path.to_string_lossy(),
            "index_sets": index_sets,
            "states": states,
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

    /// The states `esm plan` recorded: (model path, index-set sizes, each
    /// state's index sets), when the plan directory has them.
    struct Sidecar {
        model: Option<PathBuf>,
        index_sets: BTreeMap<String, u64>,
        states: BTreeMap<String, Vec<String>>,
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
        Ok(Some(Sidecar {
            model: v["model"].as_str().map(PathBuf::from),
            index_sets,
            states,
        }))
    }

    /// The model `esm run` hands the runtime: the command line's, else the
    /// one `esm plan` recorded, else the plan's `inputs.model.path` relative
    /// to the plan directory. Only a plan that reads data needs one.
    fn model_path(
        dir: &Path,
        given: Option<PathBuf>,
        side: Option<&Sidecar>,
        plan: &Value,
    ) -> Option<PathBuf> {
        if given.is_some() {
            return given;
        }
        plan.get("forcing")?;
        if let Some(m) = side.and_then(|s| s.model.clone()).filter(|m| m.exists()) {
            return Some(m);
        }
        plan.pointer("/inputs/model/path")
            .and_then(Value::as_str)
            .map(|p| dir.join(p))
            .filter(|m| m.exists())
    }

    pub(super) fn run(
        dir: PathBuf,
        model: Option<PathBuf>,
        cache_dir: Option<PathBuf>,
        url: Vec<String>,
        wanted: Vec<String>,
        output: Option<PathBuf>,
    ) -> Res {
        let plan = read_json(&dir.join("plan.json"))?;
        let side = sidecar(&dir)?;
        let mut data = DataOptions {
            model: model_path(&dir, model, side.as_ref(), &plan),
            cache_dir: cache_dir.or_else(|| std::env::var_os("ESM_CACHE_DIR").map(PathBuf::from)),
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
        let lp = load_plan_with::<f64>(&dir, &data)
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
        if let Some(s) = &side {
            for name in &names {
                let len = s.states.get(name).map(|sets| {
                    sets.iter()
                        .map(|x| s.index_sets.get(x).copied().unwrap_or(0) as usize)
                        .product::<usize>()
                });
                if len != Some(lp.state_dofs[name].len()) {
                    return Err(fail(format!(
                        "{}: state {name} does not match the plan; re-run `esm plan`",
                        dir.join(STATES_FILE).display()
                    )));
                }
            }
        }

        let step_dt = lp
            .run_config
            .step
            .as_ref()
            .and_then(|s| s.dt.as_ref()?.as_f64());
        let saveat = output_times(step_dt, lp.tspan);
        let tspan = lp.tspan;
        let state_dofs = lp.state_dofs.clone();
        let spec = RunSpec::<f64>::with_problem_and_tstops(
            lp.problem,
            &lp.run_config,
            lp.tspan,
            saveat.as_deref(),
            lp.timeline.refresh_times(),
        )
        .map_err(|e| fail(e.to_string()))?;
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
            Some(path) => {
                let mut states = serde_json::Map::new();
                for name in &names {
                    let dofs = &state_dofs[name];
                    let values: Vec<Vec<f64>> = fwd
                        .outputs
                        .iter()
                        .map(|(_, u)| dofs.iter().map(|&j| u[j]).collect())
                        .collect();
                    let shape = side
                        .as_ref()
                        .and_then(|s| s.states.get(name))
                        .map_or(Value::Null, |s| json!(s));
                    states.insert(name.clone(), json!({ "shape": shape, "values": values }));
                }
                let doc = json!({
                    "time": fwd.outputs.iter().map(|o| o.0).collect::<Vec<_>>(),
                    "index_sets": side.as_ref().map_or(Value::Null, |s| json!(s.index_sets)),
                    "states": states,
                });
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
                    fwd.outputs.len(),
                    path.display()
                );
            }
            None => {
                let (t, u) = fwd.outputs.last().expect("a run has an output");
                println!("At t = {t} s:");
                println!(
                    "  {:<40} {:>12} {:>12} {:>12}",
                    "state", "min", "mean", "max"
                );
                for name in &names {
                    let x: Vec<f64> = state_dofs[name].iter().map(|&j| u[j]).collect();
                    let min = x.iter().copied().fold(f64::INFINITY, f64::min);
                    let max = x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    let mean = x.iter().sum::<f64>() / x.len().max(1) as f64;
                    println!("  {name:<40} {min:>12.5e} {mean:>12.5e} {max:>12.5e}");
                }
            }
        }
        Ok(())
    }
}
