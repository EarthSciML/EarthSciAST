//! EarthSciAST in the browser: the `earthsci-ast` WebAssembly API (its `wasm`
//! feature, every export linked into this module) plus EarthSciIntegrator's
//! plan and run.
//!
//! ```js
//! import init, * as esm from "/ast/wasm/earthsci_ast.js";
//! await init();
//! // Plan a run configuration against a model (both JSON text).
//! const plan = esm.IntegratorPlan.plan(runConfigText, modelText);
//! // Run it: the states at the start and at every macro-step boundary.
//! const { time, index_sets, states } = plan.run();
//! const o3 = states["Chem.O3"];   // { shape: ["x"], values: [[...], ...] }
//! plan.free();                     // wasm handles are not garbage collected
//! ```
//!
//! A plan is EarthSciIntegrator's plan directory held in memory: its files
//! by their paths relative to the directory (`plan.json`, `derived/*.esm`,
//! `plan.report.json`). [`IntegratorPlan::files`] gives them, and
//! [`IntegratorPlan::from_files`] takes a plan made elsewhere (by `esm plan`,
//! say), so a large model can be planned once, natively, and run here.
//!
//! Without a filesystem, threads or EarthSciIO, the model must be one
//! document (no references to other files) with no data-fed parameters.

use earthsci_ast::extension::simulate::fixed_step_output_times;
use earthsci_integrator::config::parse_duration;
use earthsci_integrator::planned::load_plan_files;
use earthsci_integrator::schedule::RunSpec;
use earthsci_integrator_planner::astdiff::AstDiffBands;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

/// The file `esm plan` adds to a plan directory, and a plan made here
/// carries too: each state's index sets and their sizes.
const STATES_FILE: &str = "states.json";

/// The file name a run configuration given as text is planned under: the
/// plan's `inputs` name it, and its `model` is read as a file beside it.
const RUN_CONFIG_NAME: &str = "run.json";

// EarthSciIntegrator 0.8.0 links atexit for its optional ESI_PROFILE report.
// Browser WebAssembly has no process exit, so report that registration failed.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
#[unsafe(no_mangle)]
extern "C" fn atexit(_callback: extern "C" fn()) -> std::ffi::c_int {
    1
}

fn js_err<E: std::fmt::Display>(context: &str) -> impl Fn(E) -> JsValue + '_ {
    move |e| JsValue::from_str(&format!("{context}: {e}"))
}

fn to_js<T: serde::Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true);
    value
        .serialize(&serializer)
        .map_err(js_err("Serialization error"))
}

/// An EarthSciIntegrator plan, held in memory.
#[wasm_bindgen]
pub struct IntegratorPlan {
    files: BTreeMap<String, Vec<u8>>,
}

#[wasm_bindgen]
impl IntegratorPlan {
    /// Plan the run configuration `run_config` (JSON text, EarthSciIntegrator
    /// spec/run-config.md) against the model `model` (the `.esm` document its
    /// `model` names, JSON text). `time`, when given, is a JSON `time` object
    /// (`{"start": 0, "end": 3600}`, or `"duration"`) that replaces the run
    /// configuration's. Throws the planner's refusal, which names its code.
    pub fn plan(
        run_config: &str,
        model: &str,
        time: Option<String>,
    ) -> Result<IntegratorPlan, JsValue> {
        let time = match time {
            Some(t) => Some(serde_json::from_str::<Value>(&t).map_err(js_err("time"))?),
            None => None,
        };
        let options = earthsci_integrator_planner::Options {
            time,
            ..Default::default()
        };
        let planned = earthsci_integrator_planner::plan_in_memory(
            RUN_CONFIG_NAME,
            run_config.as_bytes(),
            model.as_bytes(),
            &options,
            &AstDiffBands,
        )
        .map_err(js_err("Plan refused"))?;
        let mut files = planned.files().map_err(js_err("Plan"))?;
        let m = &planned.model;
        let states = m
            .states
            .iter()
            .map(|s| match m.shapes.get(s) {
                Some(shape) => Ok((s, shape)),
                None => Err(JsValue::from_str(&format!(
                    "Plan: the planner gave no shape for state {s}"
                ))),
            })
            .collect::<Result<BTreeMap<&String, &Vec<String>>, JsValue>>()?;
        let sizes: BTreeMap<&String, i64> = m
            .index_sets
            .iter()
            .filter(|(name, _)| states.values().any(|sets| sets.contains(name)))
            .map(|(name, n)| (name, *n))
            .collect();
        let sidecar = json!({ "index_sets": sizes, "states": states });
        files.insert(
            STATES_FILE.to_string(),
            serde_json::to_vec_pretty(&sidecar).expect("JSON"),
        );
        Ok(IntegratorPlan { files })
    }

    /// A plan made elsewhere: an object of its files' text by their paths
    /// relative to the plan directory, as [`Self::files`] gives them.
    #[wasm_bindgen(js_name = fromFiles)]
    pub fn from_files(files: JsValue) -> Result<IntegratorPlan, JsValue> {
        let text: BTreeMap<String, String> =
            serde_wasm_bindgen::from_value(files).map_err(js_err("files"))?;
        if !text.contains_key("plan.json") {
            return Err(JsValue::from_str("files: no plan.json"));
        }
        Ok(IntegratorPlan {
            files: text.into_iter().map(|(k, v)| (k, v.into_bytes())).collect(),
        })
    }

    /// The plan's files: an object of their text by their paths relative to
    /// the plan directory.
    pub fn files(&self) -> Result<JsValue, JsValue> {
        let text: BTreeMap<&String, String> = self
            .files
            .iter()
            .map(|(k, v)| (k, String::from_utf8_lossy(v).into_owned()))
            .collect();
        to_js(&text)
    }

    /// `plan.json`, parsed.
    #[wasm_bindgen(js_name = planJson)]
    pub fn plan_json(&self) -> Result<JsValue, JsValue> {
        to_js(&self.json("plan.json")?)
    }

    /// `plan.report.json`, parsed (`null` when the plan has none).
    pub fn report(&self) -> Result<JsValue, JsValue> {
        match self.files.contains_key("plan.report.json") {
            true => to_js(&self.json("plan.report.json")?),
            false => Ok(JsValue::NULL),
        }
    }

    /// Run the plan. `states`, when given, names the states to return
    /// (default every one). Returns `{ time, index_sets, states }`: for each
    /// state its `shape` (index-set names; `null` for a plan made elsewhere
    /// without them) and `values`, one array per output time (the start and
    /// every macro-step boundary), column-major over the shape (first index
    /// fastest), and `stats` (`accepted`, `rejected`, `rhs_calls`).
    pub fn run(&self, states: Option<Vec<String>>) -> Result<JsValue, JsValue> {
        let lp = load_plan_files::<f64>(&self.files).map_err(js_err("Load"))?;
        let names: Vec<String> = match states {
            None => lp.state_dofs.keys().cloned().collect(),
            Some(names) => {
                if let Some(n) = names.iter().find(|n| !lp.state_dofs.contains_key(*n)) {
                    return Err(JsValue::from_str(&format!("the plan has no state {n}")));
                }
                names
            }
        };
        let sidecar = self.json(STATES_FILE).ok();
        // A fixed step, in seconds or as a duration (`"15 min"`).
        let step_dt = lp
            .run_config
            .step
            .as_ref()
            .and_then(|s| s.dt.as_ref())
            .map(parse_duration)
            .transpose()
            .map_err(js_err("step.dt"))?;
        let saveat = fixed_step_output_times(step_dt, lp.tspan).map_err(js_err("Run"))?;
        let state_dofs = lp.state_dofs.clone();
        let spec = RunSpec::<f64>::with_problem_and_tstops(
            lp.problem,
            &lp.run_config,
            lp.tspan,
            saveat.as_deref(),
            lp.timeline.refresh_times(),
        )
        .map_err(js_err("Run"))?;
        let fwd = spec
            .forward(&spec.u0(), &spec.problem.p)
            .map_err(js_err("Integration failed"))?;
        let mut out_states = serde_json::Map::new();
        for name in &names {
            let dofs = &state_dofs[name];
            let values: Vec<Vec<f64>> = fwd
                .outputs
                .iter()
                .map(|(_, u)| dofs.iter().map(|&j| u[j]).collect())
                .collect();
            let shape = sidecar
                .as_ref()
                .and_then(|s| s["states"].get(name).cloned())
                .unwrap_or(Value::Null);
            out_states.insert(name.clone(), json!({ "shape": shape, "values": values }));
        }
        to_js(&json!({
            "time": fwd.outputs.iter().map(|o| o.0).collect::<Vec<_>>(),
            "index_sets": sidecar.as_ref().map_or(Value::Null, |s| s["index_sets"].clone()),
            "states": out_states,
            "stats": {
                "accepted": fwd.accepted,
                "rejected": fwd.rejected,
                "rhs_calls": fwd.rhs_calls,
            },
        }))
    }
}

impl IntegratorPlan {
    fn json(&self, path: &str) -> Result<Value, JsValue> {
        let bytes = self
            .files
            .get(path)
            .ok_or_else(|| JsValue::from_str(&format!("the plan has no {path}")))?;
        serde_json::from_slice(bytes).map_err(js_err(path))
    }
}

/// `earthsci-ast`'s exports are in this module only if something here
/// reaches its library; this does, and states the versions linked.
#[wasm_bindgen(js_name = integratorVersion)]
pub fn integrator_version() -> JsValue {
    let v = json!({
        "earthsci_ast": earthsci_ast::SCHEMA_VERSION,
        "esm_integrator": earthsci_integrator::SPEC_VERSION,
    });
    to_js(&v).unwrap_or(JsValue::NULL)
}
