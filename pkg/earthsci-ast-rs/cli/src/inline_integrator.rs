//! The runs of `esm test --backend integrator` (inline tests, esm-spec §6.6)
//! and of `esm analyze` (inline analyses, esm-spec §6.7), integrated by
//! EarthSciIntegrator through the [`earthsci_ast::ExternalSolve`] hook that
//! [`earthsci_ast::InlineTestOptions::external_solve`] and
//! [`earthsci_ast::run_inline_analyses`] take.
//!
//! **Run configuration.** A document that names its own run configuration
//! (`solver.external`) is planned with it, the run's interval in place of
//! the configuration's (the caller's interval wins, EarthSciIntegrator
//! spec/run-config.md §1.1); its operators, schedule, methods and tolerances
//! are the author's, with analysis tolerances overriding leaf controls when
//! specified. An analysis refuses sampling that would change the
//! schedule's macro-step boundaries. A document
//! with none is planned with one adaptive leaf over every term (a `coupled`
//! node when there are algebraic equations) at the run's tolerances, so the
//! run reads the model rather than an operator splitting.
//!
//! **Overrides.** A run's parameter and initial values normally reach the
//! loaded plan through EarthSciIntegrator's support for running a plan with
//! other defaults (D218): the initial state is the integrator's own with the
//! overrides as the variables' defaults (`ic` equations evaluated with them),
//! scalar parameters go in the parameter vector the run is given, and array
//! parameters in the documents' run-time slots. So one plan serves every run
//! of a document over the same interval. A test may not change a parameter
//! the plan builds in (one the AST build baked, such as one a join key reads,
//! or one with no slot in the plan's parameter vector): that is the test's
//! error. An analysis writes such a value into a derived copy of the document
//! instead (esm-spec §6.7.3), so each value of it gets a plan of its own.
//!
//! **Variables the document leaves without a value.** The planner builds
//! the model from the document, so it cannot plan one whose shaped parameter
//! has no `default` (it has no data then), nor build the initial state of an
//! array state that has none. So when a run gives a variable the document
//! leaves without a `default` its value (an override of a shaped parameter,
//! or a whole-variable initial condition of any state, as the Julia
//! extension `EarthSciASTEarthSciIntegratorExt` decides), the run is
//! planned from a temporary copy of the document with those values written
//! in as the variables' defaults, and that plan is shared only by runs that
//! give them the same values. The Julia extension writes the same values
//! into its copy, so the two runs start from the same document.
//!
//! **Observeds** are evaluated from the integrator's states by the shared
//! `earthsci-ast` readout over the run's Problem
//! ([`earthsci_ast::solution_from_states`]).

use crate::backend::integrator::{
    Scratch, absolute, check_model, columns, plan, same_index_sets, trajectory,
};
use earthsci_ast::{ExternalRun, ExternalSolveError, ExternalSolveRequest, InlineValue, Solution};
use earthsci_integrator::algebraic::{Residual, run_solve};
use earthsci_integrator::config::{RunConfig, parse_duration};
use earthsci_integrator::forcing::DataOptions;
use earthsci_integrator::planned::{LoadedPlan, load_plan_with, load_plan_with_array_inputs};
use earthsci_integrator::schedule::{RunSpec, SNode};
use earthsci_integrator_planner::model::ModelInfo;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// The [`earthsci_ast::ExternalSolve`] that integrates each run of the
/// document at `path` with EarthSciIntegrator: the tests of
/// `esm test --backend integrator` and the analyses of `esm analyze`. A panic
/// inside the integrator is the run's failure, not the end of the command.
pub(crate) fn external_solve(path: &Path) -> Result<Arc<earthsci_ast::ExternalSolve>, String> {
    let runs = InlineRuns::new(path)?;
    Ok(Arc::new(move |req: &ExternalSolveRequest<'_>| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runs.solve(req))).unwrap_or_else(
            |p| {
                let what = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                Err(ExternalSolveError::Failed(format!(
                    "the integrator panicked: {what}"
                )))
            },
        )
    }))
}

/// The runs of one document: the plans they share, by [`PlanKey`].
pub(crate) struct InlineRuns {
    /// The document, as found on disk.
    source: PathBuf,
    /// The document as written (JSON), read once, when a run first needs
    /// to know which of its variables have a `default`.
    raw: OnceLock<Result<serde_json::Value, String>>,
    plans: Mutex<HashMap<PlanKey, RunPlan>>,
    /// The default run configuration of each document planned without one
    /// of its own, by the document's path.
    defaults: Mutex<HashMap<PathBuf, serde_json::Value>>,
}

/// What one plan is made for: the document (the source, or a copy derived
/// for an injected run or with run values written in), the run
/// configuration and the interval.
#[derive(Clone, PartialEq, Eq, Hash)]
struct PlanKey {
    /// The test or analysis whose discretization the document injects: its
    /// document is its own.
    injected: Option<(String, String, String)>,
    /// The values written into the document, as JSON (empty when none).
    written: String,
    run_config: RunConfigKey,
    tspan: (u64, u64),
    tolerances: (Option<u64>, Option<u64>),
}

/// The run configuration of a [`PlanKey`].
#[derive(Clone, PartialEq, Eq, Hash)]
enum RunConfigKey {
    /// The document's own, at this path.
    Own(PathBuf),
    /// The default schedule (its macro step is the span).
    Default,
}

/// One plan and the loaded form the runs run.
struct RunPlan {
    /// The plan directory (and the default run configuration's file).
    dir: Scratch,
    model_path: PathBuf,
    /// The model as the planner read it.
    model: ModelInfo,
    /// The parameters the plan reads from the run's parameter vector.
    param_names: Vec<String>,
    /// The loaded plan: taken while a run holds its problem, and `None`
    /// after a run that could not give it back (then it is loaded again).
    loaded: Option<LoadedPlan<f64>>,
    /// A derived document written beside the source when there is no
    /// external configuration, removed with the plan.
    _copy: Option<ScratchFile>,
}

/// A run's value written into the document as the variable's `default`,
/// because the document gives it none and the planner needs one, or because
/// the plan builds it in.
struct Written {
    /// The key, as the run gives it.
    key: String,
    /// The JSON pointer of the variable in the document.
    pointer: String,
    /// The value, as the run gives it.
    value: serde_json::Value,
}

impl InlineRuns {
    pub(crate) fn new(source: &Path) -> Result<InlineRuns, String> {
        Ok(InlineRuns {
            source: absolute(source)?,
            raw: OnceLock::new(),
            plans: Mutex::default(),
            defaults: Mutex::default(),
        })
    }

    /// The source document as JSON.
    fn raw(&self) -> Result<&serde_json::Value, String> {
        self.raw
            .get_or_init(|| {
                let text = crate::input::read_input(&self.source).map_err(|e| e.to_string())?;
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", self.source.display()))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Integrates one run: the [`earthsci_ast::ExternalSolve`] of
    /// `esm test --backend integrator` and `esm analyze`.
    pub(crate) fn solve(
        &self,
        req: &ExternalSolveRequest<'_>,
    ) -> Result<Solution, ExternalSolveError> {
        let refused = ExternalSolveError::Refused;
        let (t0, tf) = req.prob.tspan();
        // A run over a zero-length span reads the initial state: it is
        // planned over a unit span and nothing is integrated.
        let zero_span = tf.partial_cmp(&t0) != Some(std::cmp::Ordering::Greater);
        let tspan = if zero_span { (t0, t0 + 1.0) } else { (t0, tf) };
        let id = req.run.id();
        let analysis = matches!(req.run, ExternalRun::Analysis { .. });

        let external = req.file.solver.as_ref().and_then(|s| s.external.clone());
        let own_rc = match &external {
            Some(name) => {
                if name.contains("://") {
                    return Err(refused(format!(
                        "the document's run configuration {name} is a URL; the integrator \
                         backend reads a run configuration from a file"
                    )));
                }
                let dir = self.source.parent().unwrap_or(Path::new("."));
                let rc = dir.join(name);
                if !rc.is_file() {
                    return Err(refused(format!(
                        "the document names its run configuration {name} (solver.external), \
                         and {} does not exist",
                        rc.display()
                    )));
                }
                Some(check_model(&absolute(&rc).map_err(refused)?, &self.source).map_err(refused)?)
            }
            None => None,
        };

        // A run that injects a discretization reads the document the runner
        // derived for it; any other, the source.
        let injected = !req.run.operator_imports().is_empty();
        let derived = if injected {
            // The document serializer includes the definitions invoked by
            // the lowered AST, including those brought in by the injection.
            let json =
                earthsci_ast::to_json_compact(req.file).map_err(|e| refused(e.to_string()))?;
            Some(serde_json::from_str(&json).map_err(|e| refused(e.to_string()))?)
        } else {
            None
        };
        let doc = match &derived {
            Some(doc) => doc,
            None => self.raw().map_err(refused)?,
        };
        let mut written = undefaulted(req, doc);
        // An analysis writes in the parameters the AST build baked (esm-spec
        // §6.7.3, `remake` refuses them); a test may not change them.
        if analysis {
            for (key, value) in req.parameter_overrides {
                let Some(x) = value.as_scalar() else { continue };
                if baked(req, key, x).is_some() && !written.iter().any(|w| &w.key == key) {
                    written.push(write_in(doc, req.model_name, key, value).map_err(refused)?);
                }
            }
        }
        let mut plans = self.plans.lock().unwrap_or_else(|e| {
            // A panic inside a run left the cache in an unknown state.
            let mut g = e.into_inner();
            g.clear();
            g
        });
        // At most twice: an analysis whose override the plan has no slot for
        // writes it in and plans again.
        loop {
            written.sort_by(|a, b| a.key.cmp(&b.key));
            let key = PlanKey {
                injected: injected.then(|| {
                    (
                        req.model_name.to_string(),
                        id.to_string(),
                        serde_json::Value::from(req.run.operator_imports()).to_string(),
                    )
                }),
                written: if written.is_empty() {
                    String::new()
                } else {
                    serde_json::Value::from_iter(
                        written.iter().map(|w| (w.pointer.clone(), w.value.clone())),
                    )
                    .to_string()
                },
                run_config: match &own_rc {
                    Some(rc) => RunConfigKey::Own(rc.clone()),
                    None => RunConfigKey::Default,
                },
                tspan: (tspan.0.to_bits(), tspan.1.to_bits()),
                tolerances: (
                    req.opts.reltol.map(f64::to_bits),
                    req.opts.abstol.map(f64::to_bits),
                ),
            };
            if !plans.contains_key(&key) {
                // The document planned: the source as written, unless the run
                // injects a discretization or a value has to be written in.
                let document = match &derived {
                    Some(doc) => Some(doc.clone()),
                    None if !written.is_empty() => Some(doc.clone()),
                    None => None,
                };
                let document = document.map(|mut doc| {
                    for w in &written {
                        doc.pointer_mut(&w.pointer).expect("found by `write_in`")["default"] =
                            w.value.clone();
                    }
                    doc
                });
                let entry = self
                    .make(own_rc.as_deref(), document, tspan, req)
                    .map_err(refused)?;
                plans.insert(key.clone(), entry);
            }
            let entry = plans.get_mut(&key).expect("inserted above");
            let overrides = Overrides::of(req, &entry.model, &written).map_err(refused)?;
            let slotless: Vec<String> = overrides
                .scalars
                .keys()
                .filter(|name| !entry.param_names.contains(name))
                .cloned()
                .collect();
            if analysis && !slotless.is_empty() {
                for name in slotless {
                    let (key, value) = &overrides.given[&name];
                    written.push(write_in(doc, req.model_name, key, value).map_err(refused)?);
                }
                continue;
            }
            return entry.run(req, &overrides, tspan, zero_span);
        }
    }

    /// Plans the source or a derived document with its own run configuration
    /// or the default one, then writes and loads the plan.
    fn make(
        &self,
        own_rc: Option<&Path>,
        document: Option<serde_json::Value>,
        tspan: (f64, f64),
        req: &ExternalSolveRequest<'_>,
    ) -> Result<RunPlan, String> {
        let dir = Scratch::new("esm-run-plan")?;
        let mut sibling = None;
        let mut rc = own_rc.map(Path::to_path_buf);
        let override_tolerances = own_rc.is_some()
            && matches!(req.run, ExternalRun::Analysis { .. })
            && (req.opts.reltol.is_some() || req.opts.abstol.is_some());
        let document = match document {
            None if override_tolerances => Some(self.raw()?.clone()),
            other => other,
        };
        // A derived document with an external run configuration is staged
        // with that configuration in scratch space.
        let model_path = match (document, own_rc) {
            (None, _) => self.source.clone(),
            (Some(doc), None) => {
                // Keep relative references anchored at the source.
                let model = scratch_path(&self.source, req.run.id(), "esm");
                sibling = Some(ScratchFile::write(model.clone(), &doc)?);
                model
            }
            (Some(doc), Some(own)) => {
                let copy = dir.path().join("external.run.json");
                let model = dir.path().join("model.esm");
                let text =
                    std::fs::read_to_string(own).map_err(|e| format!("{}: {e}", own.display()))?;
                let mut cfg: serde_json::Value =
                    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", own.display()))?;
                if override_tolerances && let Some(schedule) = cfg.get_mut("schedule") {
                    schedule_tolerances(schedule, req.opts)?;
                }
                anchor_run_config_paths(&mut cfg, own.parent().unwrap_or(Path::new(".")));
                cfg["model"] = model.to_string_lossy().into();
                // Resolve imports and data locations at the source before
                // serializing the AST under its temporary name.
                let opts = earthsci_ast::LoadOptions {
                    base_path: self.source.parent().map(Path::to_path_buf),
                    ..Default::default()
                };
                let mut resolved = earthsci_ast::load_document_with_options(&doc, &opts)
                    .map_err(|e| e.to_string())?;
                if earthsci_ast::has_coupling_import(&resolved) {
                    resolved.coupling =
                        earthsci_ast::expand_coupling_imports(&resolved, &Default::default())
                            .map_err(|e| e.to_string())?;
                }
                if let Some(solver) = &mut resolved.solver {
                    solver.external = Some(copy.to_string_lossy().into_owned());
                }
                let json = earthsci_ast::to_json_compact(&resolved).map_err(|e| e.to_string())?;
                std::fs::write(&model, json).map_err(|e| format!("{}: {e}", model.display()))?;
                std::fs::write(&copy, cfg.to_string())
                    .map_err(|e| format!("{}: {e}", copy.display()))?;
                rc = Some(copy);
                model
            }
        };
        let rc = match rc {
            Some(rc) => rc,
            None => {
                let default = self.default_run_config(&model_path, req, tspan.1 - tspan.0)?;
                let path = dir.path().join("run.json");
                std::fs::write(&path, default.to_string())
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                path
            }
        };
        let mut planned = plan(&rc, tspan)?;
        if override_tolerances && planned.schedule.generated {
            // Apply tolerances to the generated, unresolved schedule so the
            // planner can also use them when choosing a method.
            let mut cfg: serde_json::Value = serde_json::from_slice(
                &std::fs::read(&rc).map_err(|e| format!("{}: {e}", rc.display()))?,
            )
            .map_err(|e| format!("{}: {e}", rc.display()))?;
            cfg["schedule"] = planned.schedule.value.into();
            schedule_tolerances(&mut cfg["schedule"], req.opts)?;
            std::fs::write(&rc, cfg.to_string()).map_err(|e| format!("{}: {e}", rc.display()))?;
            planned = plan(&rc, tspan)?;
        }
        same_index_sets(req.file, &planned.model)?;
        let plan_dir = dir.path().join("plan");
        planned
            .write(&plan_dir)
            .map_err(|e| format!("writing the plan to {}: {e}", plan_dir.display()))?;
        let mut entry = RunPlan {
            dir,
            model_path,
            model: planned.model,
            param_names: Vec::new(),
            loaded: None,
            _copy: sibling,
        };
        let loaded = entry.load(req, std::iter::empty())?;
        entry.param_names = loaded.problem.param_names.clone();
        entry.loaded = Some(loaded);
        Ok(entry)
    }

    /// The default run configuration of the document at `model`: one
    /// adaptive leaf over every term, or a `coupled` node with the algebraic
    /// equations, at the test tolerances, with one macro step over the
    /// test's span (the root lands on every assertion time inside it).
    fn default_run_config(
        &self,
        model: &Path,
        req: &ExternalSolveRequest<'_>,
        span: f64,
    ) -> Result<serde_json::Value, String> {
        let mut defaults = self.defaults.lock().unwrap_or_else(|e| e.into_inner());
        if !defaults.contains_key(model) {
            let (terms, algebraic) = term_kinds(model)?;
            let mut operators = serde_json::Map::new();
            let mut nodes: Vec<&str> = Vec::new();
            if terms {
                // Every term, whatever its locality; algebraic equations no
                // selector matches fall into `default_algebraic`.
                operators.insert(
                    "terms".into(),
                    serde_json::json!({"select": {"locality": ["pointwise", "column", "stencil", "global"]}}),
                );
                nodes.push("terms");
            }
            if algebraic {
                nodes.push("default_algebraic");
            }
            let mut rc = serde_json::json!({
                "esm_integrator": earthsci_integrator::SPEC_VERSION,
                "model": model.to_string_lossy(),
            });
            if !operators.is_empty() {
                rc["operators"] = operators.into();
            }
            rc["schedule"] = if nodes.is_empty() {
                // Nothing to advance: the integrator's own (empty) schedule.
                "auto".into()
            } else {
                let kind = if algebraic { "coupled" } else { "leaf" };
                serde_json::json!({kind: nodes, "alg": "auto"})
            };
            defaults.insert(model.to_path_buf(), rc);
        }
        let mut rc = defaults[model].clone();
        if rc["schedule"].is_object() {
            let mut control = serde_json::Map::new();
            if let Some(r) = req.opts.reltol {
                control.insert("reltol".into(), r.into());
            }
            if let Some(a) = req.opts.abstol {
                control.insert("abstol".into(), a.into());
            }
            rc["schedule"]["control"] = control.into();
        }
        rc["step"] = serde_json::json!({"dt": span});
        Ok(rc)
    }
}

/// The planner resolves diagnostics and restart paths against the run
/// configuration when checking it, even though inline runs sample in memory.
fn anchor_run_config_paths(cfg: &mut serde_json::Value, base: &Path) {
    let anchor = |value: &mut serde_json::Value| {
        if let Some(path) = value.as_str()
            && !path.is_empty()
            && Path::new(path).is_relative()
        {
            *value = base.join(path).to_string_lossy().into_owned().into();
        }
    };
    if let Some(sinks) = cfg
        .pointer_mut("/output/sinks")
        .and_then(|v| v.as_array_mut())
    {
        for sink in sinks {
            if let Some(path) = sink.get_mut("path") {
                anchor(path);
            }
        }
    }
    if let Some(path) = cfg.pointer_mut("/restart/path") {
        anchor(path);
    }
    if let Some(from) = cfg.pointer_mut("/restart/from")
        && from.as_str() != Some("latest")
    {
        anchor(from);
    }
}

fn schedule_tolerances(
    node: &mut serde_json::Value,
    opts: &earthsci_ast::SolveOptions,
) -> Result<(), String> {
    if node.get("leaf").is_some() || node.get("coupled").is_some() {
        let control = node
            .as_object_mut()
            .expect("a leaf or coupled node is an object")
            .entry("control")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .ok_or("run configuration: a leaf or coupled node's control must be an object")?;
        for (key, value) in [("reltol", opts.reltol), ("abstol", opts.abstol)] {
            if let Some(value) = value {
                control.insert(key.into(), value.into());
            }
        }
    }
    for kind in ["sequence", "strang"] {
        if let Some(children) = node.get_mut(kind).and_then(serde_json::Value::as_array_mut) {
            for child in children {
                schedule_tolerances(child, opts)?;
            }
        }
    }
    for kind in ["subcycle", "every"] {
        if let Some(child) = node.get_mut(kind) {
            schedule_tolerances(child, opts)?;
        }
    }
    Ok(())
}

impl RunPlan {
    /// Load the plan with run-time slots for the array overrides named by `array_names`.
    /// All other array parameters are baked into the plan.
    fn load<'a>(
        &self,
        req: &ExternalSolveRequest<'_>,
        array_names: impl ExactSizeIterator<Item = &'a String>,
    ) -> Result<LoadedPlan<f64>, String> {
        let data = DataOptions {
            model: Some(self.model_path.clone()),
            cache_dir: crate::data_sources::integrator_cache_dir(None),
            compiler: Some(req.prob.compiler()),
            ..Default::default()
        };
        let dir = self.dir.path().join("plan");
        if array_names.len() == 0 {
            load_plan_with::<f64>(&dir, &data)
        } else {
            load_plan_with_array_inputs::<f64, _>(&dir, &data, array_names)
        }
        .map_err(|e| e.to_string())
    }

    /// Runs the run `req` on the loaded plan with its `overrides`. Only a
    /// failure while integrating is the run's own failure; one in loading the
    /// plan or setting the run up refuses it (esm-spec §6.7.6).
    fn run(
        &mut self,
        req: &ExternalSolveRequest<'_>,
        overrides: &Overrides,
        tspan: (f64, f64),
        zero_span: bool,
    ) -> Result<Solution, ExternalSolveError> {
        let refused = ExternalSolveError::Refused;
        // Array parameters are set in run-time slots, which keep what they
        // are set to: a run that sets one loads the plan for itself.
        let shared = overrides.arrays.is_empty();
        let lp = if shared {
            match self.loaded.take() {
                Some(lp) => lp,
                None => self.load(req, std::iter::empty()).map_err(refused)?,
            }
        } else {
            let lp = self.load(req, overrides.arrays.keys()).map_err(refused)?;
            for (name, values) in &overrides.arrays {
                lp.timeline
                    .set_array_parameter(name, values)
                    .map_err(|e| refused(e.to_string()))?;
            }
            lp
        };
        let needs_parameter_samples = !zero_span
            && lp.problem.maps.iter().any(|m| !m.param_writes().is_empty())
            && needs_parameter_samples(req, &self.model, &lp, tspan.0);
        let (lp, run) = run_loaded(
            lp,
            req,
            overrides,
            tspan,
            zero_span,
            needs_parameter_samples,
        );
        let labeled = lp
            .as_ref()
            .map(|lp| columns(req.prob, &self.model, &lp.state_dofs, lp.problem.n));
        if shared {
            self.loaded = lp;
        }
        let (outputs, counts) = run?;
        let (names, dofs) = labeled
            .expect("a run that succeeds gives its plan back")
            .map_err(refused)?;
        let mut sol = trajectory(&outputs, counts, names, &dofs);
        // Direct state/time plots only need the integrator's trajectory,
        // including when a schedule changes parameters during the run.
        if matches!(req.run, ExternalRun::Analysis { .. }) && !req.analysis_needs_parameter_samples
        {
            sol.metadata.merged_variable_renames = self
                .model
                .flat
                .metadata
                .merged_variable_renames
                .iter()
                .map(|(from, to)| (from.clone(), to.clone()))
                .collect();
            return Ok(sol);
        }
        let mut read = earthsci_ast::solution_from_states(req.prob, req.opts, sol.time, sol.state)
            .map_err(|e| {
                ExternalSolveError::Failed(format!(
                    "reading the observeds from the integrator's states: {e}"
                ))
            })?;
        read.metadata.alg = sol.metadata.alg;
        read.metadata.n_rhs_calls = sol.metadata.n_rhs_calls;
        read.metadata.n_accepted_steps = sol.metadata.n_accepted_steps;
        read.metadata.n_rejected_steps = sol.metadata.n_rejected_steps;
        Ok(read)
    }
}

/// A parameter map can change anything derived from parameters after t0.
/// Direct state and state-element reads only need the state samples.
fn needs_parameter_samples(
    req: &ExternalSolveRequest<'_>,
    model: &ModelInfo,
    lp: &LoadedPlan<f64>,
    t0: f64,
) -> bool {
    let ExternalRun::Test(test) = req.run else {
        return req.analysis_needs_parameter_samples;
    };
    let component = req.model_name;
    let flat = &model.flat;
    let names: Vec<&str> = flat
        .state_variables
        .keys()
        .chain(flat.observed_variables.keys())
        .chain(flat.parameters.keys())
        .map(String::as_str)
        .collect();
    test.assertions.iter().filter(|a| a.time > t0).any(|a| {
        a.expression.is_some()
            || a.reference.is_some()
            || a.coords.is_some()
            || a.reduce.is_some()
            || split_index(&a.variable)
                .ok()
                .and_then(|(name, _)| resolve_override_name(name, component, &names, flat).ok())
                .flatten()
                .is_none_or(|name| !lp.state_dofs.contains_key(&name))
    })
}

/// The states at each output time of a run, and its right-hand-side calls
/// and accepted and rejected steps.
type Run = (Vec<(f64, Vec<f64>)>, (u64, u64, u64));

/// Runs a run on the loaded plan `lp` with its `overrides`: its states at
/// its output times (the initial state alone for a zero-length span).
/// Gives the loaded plan back, or `None` when the run consumed it. A failure
/// before the integration starts refuses the run; one during it fails it.
fn run_loaded(
    lp: LoadedPlan<f64>,
    req: &ExternalSolveRequest<'_>,
    overrides: &Overrides,
    tspan: (f64, f64),
    zero_span: bool,
    needs_parameter_samples: bool,
) -> (Option<LoadedPlan<f64>>, Result<Run, ExternalSolveError>) {
    let refused = ExternalSolveError::Refused;
    // An in-memory forward trajectory contains states only. After a map
    // changes a parameter, EarthSciAST cannot read observeds with the
    // parameter values the integrator actually used at each sample.
    if needs_parameter_samples {
        for map in &lp.problem.maps {
            if let Some(slot) = map.param_writes().first() {
                let name = map.name();
                let parameter = &lp.problem.param_names[*slot];
                let error = format!(
                    "the integrator backend cannot read this output after map {name} \
                     updates parameter {parameter}; the run's trajectory lacks parameter samples"
                );
                return (Some(lp), Err(refused(error)));
            }
        }
    }
    let mut p = lp.problem.p.clone();
    for (name, &value) in &overrides.scalars {
        let slot = lp.problem.param_names.iter().position(|n| n == name);
        if slot.is_some_and(|i| p[i].to_bits() == value.to_bits()) {
            continue;
        }
        // EarthSciIntegrator 0.7 doesn't guard against a parameter baked
        // into an operator's equations. The originating AST build records
        // that binding class, which remake will refuse to substitute.
        if let Some(class) = baked(req, name, value) {
            let error = format!("cannot override integrator parameter {name}: {class}");
            return (Some(lp), Err(refused(error)));
        }
        if let Some(slot) = slot {
            p[slot] = value;
        } else {
            let error =
                format!("overridden parameter {name} has no runtime slot in the integrator's plan");
            return (Some(lp), Err(refused(error)));
        }
    }

    // The initial state the plan with the run's values as defaults starts
    // from, its `ic` equations evaluated with them (D218).
    let u0 = if overrides.defaults.is_empty() {
        Ok(lp.problem.u0.clone())
    } else {
        match &lp.initial {
            Some(initial) => initial
                .with_defaults(&overrides.defaults)
                .map_err(|e| format!("the initial state with the run's values: {e}")),
            None => Err("the loaded plan has no initial state to override".into()),
        }
    };
    let u0 = u0.and_then(|mut u0| {
        for (name, offset, cells) in &overrides.states {
            let dofs = lp.state_dofs.get(name).ok_or_else(|| {
                format!("the initial condition {name} names no state of the integrator's plan")
            })?;
            match offset {
                None if dofs.len() == cells.len() => {
                    for (&j, &x) in dofs.iter().zip(cells) {
                        u0[j] = x;
                    }
                }
                Some(k) if *k < dofs.len() => u0[dofs[*k]] = cells[0],
                _ => {
                    return Err(format!(
                        "the initial condition {name} does not match the plan's {} cells",
                        dofs.len()
                    ));
                }
            }
        }
        if !zero_span {
            // The coupled solver needs a finite warm start. Use the exposed
            // algebraic guesses where the plan left a slot unset. An
            // unspecified guess starts at zero, as in the stripped build.
            let stripped = earthsci_ast::stripped(req.prob);
            for block in stripped.z_layout() {
                if let Some(dofs) = lp.state_dofs.get(&block.name) {
                    for (i, &j) in dofs.iter().enumerate() {
                        if u0[j].is_nan() {
                            u0[j] = stripped
                                .z0()
                                .get(block.offset + i)
                                .copied()
                                .flatten()
                                .unwrap_or(0.0);
                        }
                    }
                }
            }
        }
        Ok(u0)
    });
    let u0 = match u0.and_then(|u0| unset_states(&lp, &u0).map(|()| u0)) {
        Ok(u0) => u0,
        Err(e) => return (Some(lp), Err(refused(e))),
    };
    if zero_span {
        return (Some(lp), Ok((vec![(tspan.0, u0)], (0, 0, 0))));
    }
    let mut times: Vec<f64> = req
        .opts
        .saveat
        .iter()
        .flatten()
        .copied()
        .filter(|&t| t > tspan.0)
        .collect();
    let preserve_schedule = matches!(req.run, ExternalRun::Analysis { .. });
    let rc = match landed(
        &lp.run_config,
        tspan,
        &times,
        lp.timeline.refresh_times(),
        preserve_schedule,
    ) {
        Ok(rc) => rc,
        Err(e) => return (Some(lp), Err(refused(e))),
    };
    let LoadedPlan {
        problem,
        run_config,
        tspan: plan_tspan,
        state_dofs,
        timeline,
        initial,
        passes,
    } = lp;
    let preserve_adaptive_stops =
        preserve_schedule && rc.step.as_ref().is_some_and(|s| s.limits.is_some());
    let spec = (|| {
        let refresh = timeline.refresh_times();
        let saveat: &[f64] = if preserve_adaptive_stops { &[] } else { &times };
        if !preserve_adaptive_stops || (run_config.output.is_none() && run_config.restart.is_none())
        {
            return RunSpec::with_problem_and_tstops(problem, &rc, tspan, Some(saveat), refresh);
        }

        // Resolve the authored stops, including any snapping of sink times,
        // before building the spec that runs without sinks or restart files.
        let mut configured = run_config.clone();
        configured.adjoint = None;
        // An empty restart list contributes no stops and the runtime rejects it.
        if configured
            .restart
            .as_ref()
            .and_then(|restart| restart["times"].as_array())
            .is_some_and(Vec::is_empty)
        {
            configured.restart = None;
        }
        let planned = RunSpec::with_problem_and_tstops(problem, &configured, tspan, None, refresh)?;
        let mut spec =
            RunSpec::with_problem_and_tstops(planned.problem, &rc, tspan, Some(saveat), refresh)?;
        spec.limit_stops = planned.limit_stops;
        spec.stop_times = planned.stop_times;
        Ok(spec)
    })();
    let mut spec = match spec {
        Ok(s) => s,
        Err(e) => return (None, Err(refused(e.to_string()))),
    };
    // New stops would change the adaptive macro steps.
    let adds_adaptive_stops = preserve_adaptive_stops
        && times.iter().any(|t| {
            spec.limit_stops
                .binary_search_by(|s| s.total_cmp(t))
                .is_err()
        });
    let fwd = if adds_adaptive_stops {
        Err(refused(
            "sampling this analysis on a schedule with adaptive macro steps would change its invocation boundaries".into(),
        ))
    } else {
        if preserve_adaptive_stops {
            times.sort_by(f64::total_cmp);
            times.dedup();
            spec.output_times = times;
        }
        spec.history = false;
        let revised_defaults = !overrides.defaults.is_empty() || !overrides.states.is_empty();
        (|| {
            let initialized = initialized_sample(&spec, &u0, &p, revised_defaults)?;
            let mut f = if revised_defaults {
                spec.forward_with_initial_defaults(&u0, &p)?
            } else {
                spec.forward(&u0, &p)?
            };
            if let Some(state) = initialized {
                f.outputs[0].1 = state;
            }
            Ok::<_, earthsci_integrator::Error>((f.outputs, (f.rhs_calls, f.accepted, f.rejected)))
        })()
        .map_err(|e| ExternalSolveError::Failed(format!("integration failed: {e}")))
    };
    let lp = LoadedPlan {
        problem: spec.problem,
        run_config,
        tspan: plan_tspan,
        state_dofs,
        timeline,
        initial,
        passes,
    };
    (Some(lp), fwd)
}

/// EarthSciIntegrator 0.8 samples the warm start before a root coupled leaf
/// initializes its constraint. Use the leaf's own residual and initialization
/// method to obtain the state for the first sample.
fn initialized_sample(
    spec: &RunSpec<f64>,
    u0: &[f64],
    p: &[f64],
    revised_defaults: bool,
) -> Result<Option<Vec<f64>>, earthsci_integrator::Error> {
    let SNode::Leaf { idx, .. } = &spec.schedule.root else {
        return Ok(None);
    };
    let leaf = &spec.schedule.leaves[*idx];
    let Some(dae) = &leaf.dae else {
        return Ok(None);
    };
    let dofs = &dae.info.dofs;
    let t = spec.tspan.0;
    let residual = Residual {
        ops: &dae.ops,
        dofs,
        u: u0,
        t,
        team: None,
    };
    let warm: Vec<_> = dofs.iter().map(|&j| u0[j]).collect();
    let initial = if revised_defaults {
        &warm
    } else {
        &dae.initial
    };
    let solved = run_solve(
        &residual,
        &dae.info,
        p,
        &dae.pnames,
        &dae.init,
        &warm,
        initial,
        &leaf.id,
    )?;
    if !solved.ok {
        return Err(earthsci_integrator::Error::Run(format!(
            "leaf {}: the consistent initialization did not converge at t = {t} (InitialFailure)",
            leaf.id
        )));
    }
    let mut state = u0.to_vec();
    for (&j, z) in dofs.iter().zip(solved.z) {
        state[j] = z;
    }
    Ok(Some(state))
}

/// Refuses an initial state with a state the model gives no starting value
/// and the run none either (EarthSciIntegrator starts it from NaN, D226).
fn unset_states(lp: &LoadedPlan<f64>, u0: &[f64]) -> Result<(), String> {
    let unset: Vec<&str> = lp
        .state_dofs
        .iter()
        .filter(|(_, js)| js.iter().any(|&j| u0[j].is_nan()))
        .map(|(n, _)| n.as_str())
        .collect();
    if unset.is_empty() {
        return Ok(());
    }
    Err(format!(
        "no starting value for {}: the model declares no default and the run gives no \
         initial value",
        unset.join(", ")
    ))
}

/// The run configuration `rc` with a fixed macro step short enough to land on
/// every time of `times` (EarthSciIntegrator spec/run-config.md §5, §8
/// rule 9), unless its root lands on them itself (a single `leaf` or
/// `coupled` node). Preserve the original macro-step boundaries, including
/// any forcing stops that already landed there. Analyses keep the configured
/// macro step and refuse sampling that would change its boundaries.
fn landed(
    rc: &RunConfig,
    tspan: (f64, f64),
    times: &[f64],
    refresh_times: &[f64],
    preserve_schedule: bool,
) -> Result<RunConfig, String> {
    let mut rc = rc.clone();
    // Inline runs use their own output times and always start from their own
    // initial conditions. A simulation's sinks and restart files are separate.
    rc.output = None;
    rc.restart = None;
    rc.adjoint = None;
    if let Some(hit) = rc.step.as_mut().and_then(|step| step.hit.as_mut()) {
        hit.retain(|source| !matches!(source.as_str(), "output" | "restart"));
    }
    let root = &rc.schedule;
    // An empty plan has no operator invocations to preserve. It can advance
    // to each sample of a state-free analysis.
    let preserve_schedule =
        preserve_schedule && !root["sequence"].as_array().is_some_and(Vec::is_empty);
    let lands_itself = (root.get("leaf").is_some() || root.get("coupled").is_some())
        && !matches!(root["dt"].as_str(), Some("step" | "accumulated"));
    let Some(dt) = rc.step.as_ref().and_then(|s| s.dt.as_ref()) else {
        return Ok(rc);
    };
    let dt = parse_duration(dt).map_err(|e| e.to_string())?;
    if lands_itself || dt.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return Ok(rc);
    }
    let on = |d: f64, t: f64| {
        let k = ((t - tspan.0) / d).round();
        let b = tspan.0 + k * d;
        (t - b).abs() <= 100.0 * f64::EPSILON * t.abs().max(b.abs()).max(f64::MIN_POSITIVE)
    };
    if preserve_schedule {
        if times.iter().any(|&t| t < tspan.1 && !on(dt, t)) {
            return Err(format!(
                "the analysis grid has off-grid samples for the configured macro step of {dt} s;                  sampling them would change the schedule's invocation boundaries"
            ));
        }
        return Ok(rc);
    }
    let mut inner: Vec<f64> = times
        .iter()
        .chain(refresh_times)
        .copied()
        .filter(|&t| t > tspan.0 && t < tspan.1)
        .collect();
    if let Some(cadence) = rc
        .step
        .as_ref()
        .and_then(|step| step.hit_multiples.as_ref())
    {
        let cadence = parse_duration(cadence).map_err(|e| e.to_string())?;
        // The cadence is measured from model time zero, not the test's start.
        // Its first two interior stops constrain both its phase and spacing.
        let first = (tspan.0 / cadence).floor() + 1.0;
        inner.extend(
            [first * cadence, (first + 1.0) * cadence]
                .into_iter()
                .filter(|&t| t > tspan.0 && t < tspan.1),
        );
    }
    inner.sort_by(f64::total_cmp);
    inner.dedup();
    if inner.iter().all(|&t| on(dt, t)) {
        return Ok(rc);
    }
    // The largest divisor of the configured step and every assertion offset
    // from t0, as the binary64 Euclidean algorithm finds it.
    let tol = 1e-9 * (tspan.1 - tspan.0).abs();
    let mut g = dt;
    for &t in &inner {
        let (mut a, mut b) = (g.max(t - tspan.0), g.min(t - tspan.0));
        while b > tol {
            (a, b) = (b, a % b);
        }
        g = a;
    }
    if g.partial_cmp(&tol) != Some(std::cmp::Ordering::Greater) || !inner.iter().all(|&t| on(g, t))
    {
        return Err(format!(
            "cannot shorten the run configuration's macro step of {dt} s to reach every \
             assertion and required stop while preserving its boundaries"
        ));
    }
    if let Some(step) = rc.step.as_mut() {
        step.dt = Some(g.into());
    }
    Ok(rc)
}

/// A run's overrides, as the loaded plan takes them.
#[derive(Default)]
struct Overrides {
    /// Every override, by the flattened name of what it sets, as a `default`
    /// is written: the initial state is built with them.
    defaults: serde_json::Map<String, serde_json::Value>,
    /// The scalar parameters, by flattened name.
    scalars: BTreeMap<String, f64>,
    /// The key and value each scalar parameter was given under.
    given: BTreeMap<String, (String, InlineValue)>,
    /// The array parameters, column-major, by flattened name.
    arrays: BTreeMap<String, Vec<f64>>,
    /// The initial conditions, by flattened state name: every cell,
    /// column-major, or one cell at its column-major offset. They are
    /// written into the initial state last, since a run's initial value
    /// wins over the state's `ic` equation (esm-spec §11.4).
    states: Vec<(String, Option<usize>, Vec<f64>)>,
}

impl Overrides {
    /// The run's parameter and initial values, their keys read in its
    /// component (esm-spec §6.6.2) against the model the planner read, but
    /// for the parameters `written` into the model as their defaults.
    fn of(
        req: &ExternalSolveRequest<'_>,
        model: &ModelInfo,
        written: &[Written],
    ) -> Result<Overrides, String> {
        let component = req.model_name;
        let flat = &model.flat;
        let mut out = Overrides::default();
        let extents = |shape: &Option<Vec<String>>| -> Vec<usize> {
            shape
                .iter()
                .flatten()
                .map(|s| model.index_sets.get(s).copied().unwrap_or(0).max(0) as usize)
                .collect()
        };
        let state_keys: Vec<&str> = flat.state_variables.keys().map(String::as_str).collect();
        let mut states = BTreeMap::new();
        for (key, value) in req.initial_conditions {
            let (base, index) = split_index(key)?;
            let name =
                resolve_override_name(base, component, &state_keys, flat)?.ok_or_else(|| {
                    format!("the initial condition {key} names no state of the integrator's plan")
                })?;
            record_override(&mut states, (name, index), key, value);
        }
        for ((name, index), claims) in states {
            let (key, value) = select_override(&name, claims)?;
            let ext = extents(&flat.state_variables[&name].shape);
            match index {
                None => {
                    let cells = column_major(value, &ext).map_err(|e| format!("{key}: {e}"))?;
                    out.defaults.insert(name.clone(), inline_json(value));
                    out.states.push((name, None, cells));
                }
                Some(index) => {
                    let x = value.as_scalar().ok_or_else(|| {
                        format!("the initial condition {key} gives an array for one element")
                    })?;
                    let offset = column_major_offset(&index, &ext)
                        .ok_or_else(|| format!("the initial condition {key} is out of range"))?;
                    out.states.push((name, Some(offset), vec![x]));
                }
            }
        }
        let parameter_keys: Vec<&str> = flat.parameters.keys().map(String::as_str).collect();
        let mut parameters = BTreeMap::new();
        for (key, value) in req.parameter_overrides {
            match resolve_override_name(key, component, &parameter_keys, flat)? {
                Some(name) => record_override(&mut parameters, (name, None), key, value),
                None if written.iter().any(|w| &w.key == key) => {}
                None => {
                    return Err(format!(
                        "the parameter override {key} names no parameter of the integrator's plan"
                    ));
                }
            }
        }
        for ((name, _), claims) in parameters {
            let (key, value) = select_override(&name, claims)?;
            if model.data_fed.contains_key(&name) {
                return Err(format!(
                    "the run sets {key}, which the integrator's plan reads from the model's \
                     data; the integrator backend cannot replace a data-fed parameter"
                ));
            }
            if written.iter().any(|w| w.key == key) {
                continue;
            }
            let shape = flat.parameters[&name].shape.clone().unwrap_or_default();
            if shape.is_empty() {
                let x = value.as_scalar().ok_or_else(|| {
                    format!("the parameter override {key} gives an array for a scalar parameter")
                })?;
                out.scalars.insert(name.clone(), x);
                out.given
                    .insert(name.clone(), (key.to_string(), value.clone()));
            } else {
                let extents: Vec<usize> = shape
                    .iter()
                    .map(|s| model.index_sets.get(s).copied().unwrap_or(0).max(0) as usize)
                    .collect();
                out.arrays.insert(
                    name.clone(),
                    column_major(value, &extents).map_err(|e| format!("{key}: {e}"))?,
                );
            }
            out.defaults.insert(name, inline_json(value));
        }
        // Whole-state overrides provide the profile. An explicit element
        // always wins over the whole profile, regardless of hash-map order.
        out.states.sort_by_key(|(_, offset, _)| offset.is_some());
        Ok(out)
    }
}

/// Qualify a component-local key, following the flattening rename when
/// composition removed its original spelling. Remaining aliases follow the
/// exact / validated prefix / unique suffix rules in esm-spec §6.6.2.
fn resolve_override_name(
    key: &str,
    component: &str,
    names: &[&str],
    flat: &earthsci_ast::FlattenedSystem,
) -> Result<Option<String>, String> {
    if names.contains(&key) {
        return Ok(Some(key.to_owned()));
    }
    let scoped = format!("{component}.{key}");
    for spelling in [&scoped, key] {
        let name = flat
            .metadata
            .merged_variable_renames
            .get(spelling)
            .map_or(spelling, String::as_str);
        if names.contains(&name) {
            return Ok(Some(name.to_owned()));
        }
    }

    let mut suffix = key;
    while let Some((head, tail)) = suffix.split_once('.') {
        let namespace = flat.metadata.source_systems.iter().any(|n| n == head)
            || names.iter().any(|n| {
                n.rsplit_once('.')
                    .is_some_and(|(scope, _)| scope.split('.').any(|part| part == head))
            });
        if !namespace {
            break;
        }
        if names.contains(&tail) {
            return Ok(Some(tail.to_owned()));
        }
        suffix = tail;
    }

    let mut matches: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| n.strip_suffix(key).is_some_and(|head| head.ends_with('.')))
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some(matches[0].to_owned())),
        _ => {
            matches.sort_unstable();
            Err(format!(
                "ambiguous override {key} matches {}",
                matches.join(", ")
            ))
        }
    }
}

type OverrideSlot = (String, Option<Vec<usize>>);
type OverrideClaims<'a> = BTreeMap<&'a str, &'a InlineValue>;

fn record_override<'a>(
    entries: &mut BTreeMap<OverrideSlot, OverrideClaims<'a>>,
    slot: OverrideSlot,
    key: &'a str,
    value: &'a InlineValue,
) {
    entries.entry(slot).or_default().insert(key, value);
}

/// An exact spelling wins over aliases for the same slot. A profile and a
/// specific cell are different slots.
fn select_override<'a>(
    name: &str,
    claims: OverrideClaims<'a>,
) -> Result<(&'a str, &'a InlineValue), String> {
    let exact: Vec<_> = claims
        .iter()
        .filter(|(key, _)| key.split('[').next() == Some(name))
        .collect();
    match exact.as_slice() {
        [entry] => return Ok((*entry.0, *entry.1)),
        [] if claims.len() == 1 => return Ok(claims.into_iter().next().expect("one override")),
        _ => {}
    }
    let keys = claims.keys().copied().collect::<Vec<_>>().join(", ");
    Err(format!("override keys {keys} all name {name}"))
}

/// `u[2,3]` as `("u", Some([2, 3]))`, `u` as `("u", None)`: a test's key
/// for one element of an array state, its indices one-based.
fn split_index(key: &str) -> Result<(&str, Option<Vec<usize>>), String> {
    let Some((base, rest)) = key.split_once('[') else {
        return Ok((key, None));
    };
    let index = rest
        .strip_suffix(']')
        .ok_or_else(|| format!("{key}: an index has no closing bracket"))?
        .split(',')
        .map(|i| i.trim().parse::<usize>().map_err(|e| format!("{key}: {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((base, Some(index)))
}

/// The column-major offset of the one-based `index` over `extents`, or
/// `None` when it is out of range.
fn column_major_offset(index: &[usize], extents: &[usize]) -> Option<usize> {
    if index.len() != extents.len() {
        return None;
    }
    let (mut offset, mut stride) = (0, 1);
    for (&i, &e) in index.iter().zip(extents) {
        if i == 0 || i > e {
            return None;
        }
        offset += (i - 1) * stride;
        stride *= e;
    }
    Some(offset)
}

/// An inline value as a document writes it.
fn inline_json(v: &InlineValue) -> serde_json::Value {
    serde_json::to_value(v).expect("an inline value is JSON")
}

/// The elements of `v` over `extents`, the first index fastest: a scalar is
/// every element, nested arrays have the first index outermost.
fn column_major(v: &InlineValue, extents: &[usize]) -> Result<Vec<f64>, String> {
    let n: usize = extents.iter().product();
    if let Some(x) = v.as_scalar() {
        return Ok(vec![x; n]);
    }
    let mut out = Vec::with_capacity(n);
    for f in 0..n {
        let (mut rest, mut at) = (f, v);
        for &len in extents {
            let InlineValue::Array(a) = at else {
                return Err("the array is shallower than the parameter's shape".into());
            };
            at = a
                .get(rest % len)
                .ok_or("the array does not match the parameter's shape")?;
            rest /= len;
        }
        out.push(
            at.as_scalar()
                .ok_or("the array is deeper than the parameter's shape")?,
        );
    }
    Ok(out)
}

/// The values of the run `req` the planner needs written into the raw
/// document `doc`, by key: as the Julia extension decides, each
/// whole-variable initial value of a variable the document gives no
/// `default`, and each override of a shaped parameter the document gives
/// none. Scalar parameters and the other overrides reach the run as
/// overrides; the Julia extension also writes in a shaped parameter that has
/// a default, which here reaches the run's array slots instead.
fn undefaulted(req: &ExternalSolveRequest<'_>, doc: &serde_json::Value) -> Vec<Written> {
    let entry = |key: &str| {
        let pointer = variable_pointer(doc, req.model_name, key)?;
        let var = doc.pointer(&pointer)?;
        var.get("default").is_none().then_some((pointer, var))
    };
    let shaped = |var: &serde_json::Value| {
        var.get("shape")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|s| !s.is_empty())
    };
    let ics = req.initial_conditions.iter().filter_map(|(key, value)| {
        let (pointer, _) = entry(key)?;
        Some((key, pointer, value))
    });
    let params = req.parameter_overrides.iter().filter_map(|(key, value)| {
        let (pointer, var) = entry(key)?;
        shaped(var).then_some((key, pointer, value))
    });
    let mut out: Vec<Written> = ics
        .chain(params)
        .map(|(key, pointer, value)| Written {
            key: key.clone(),
            pointer,
            value: inline_json(value),
        })
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// `value` of the run's `key` (in component `component`), to be written into
/// the raw document `doc` as the variable's `default`.
fn write_in(
    doc: &serde_json::Value,
    component: &str,
    key: &str,
    value: &InlineValue,
) -> Result<Written, String> {
    let pointer = variable_pointer(doc, component, key).ok_or_else(|| {
        format!(
            "the integrator's plan builds in {key}, and the document declares no variable {key} \
             to write its value into"
        )
    })?;
    Ok(Written {
        key: key.to_string(),
        pointer,
        value: inline_json(value),
    })
}

/// The class of the AST build's refusal to substitute `value` for the
/// parameter `key` of the run's Problem, when the build baked it.
fn baked(req: &ExternalSolveRequest<'_>, key: &str, value: f64) -> Option<String> {
    let replacement = earthsci_ast::Remake {
        p: HashMap::from([(key.to_string(), value)]),
        ..Default::default()
    };
    match earthsci_ast::remake(req.prob, &replacement) {
        Err(earthsci_ast::SimulateError::UnsubstitutableBinding { class, .. })
            if class.starts_with("baked") =>
        {
            Some(class)
        }
        _ => None,
    }
}

/// The JSON pointer of the variable `key` names in the raw document `doc`:
/// `x` or `sub.x` under component `owner`, or `C.x` under top-level
/// component `C`; `None` when there is none. As the Julia extension's
/// `_variable_entry` finds it.
fn variable_pointer(doc: &serde_json::Value, owner: &str, key: &str) -> Option<String> {
    if key.contains('[') {
        return None;
    }
    let esc = |s: &str| s.replace('~', "~0").replace('/', "~1");
    let mut path: Vec<&str> = key.split('.').collect();
    let name = path.pop()?;
    let mut candidates = vec![[&[owner][..], &path].concat()];
    if !path.is_empty() {
        candidates.push(path);
    }
    let blocks: [(&str, &[&str]); 2] = [
        ("models", &["variables"]),
        ("reaction_systems", &["species", "parameters"]),
    ];
    for comp in &candidates {
        for (block, slots) in blocks {
            let mut at = format!("/{block}/{}", esc(comp[0]));
            for sub in &comp[1..] {
                at += &format!("/subsystems/{}", esc(sub));
            }
            for slot in slots {
                let p = format!("{at}/{slot}/{}", esc(name));
                if doc.pointer(&p).is_some_and(serde_json::Value::is_object) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Whether the model at `path` has terms to integrate, and algebraic
/// equations, as the planner forms them (its pass 1).
fn term_kinds(path: &Path) -> Result<(bool, bool), String> {
    use earthsci_integrator_planner::{model, runconfig, terms};
    let dir = Scratch::new("esm-test-terms")?;
    let rc = dir.path().join("run.json");
    let doc = serde_json::json!({
        "esm_integrator": earthsci_integrator::SPEC_VERSION,
        "model": path.to_string_lossy(),
        "schedule": "auto",
    });
    std::fs::write(&rc, doc.to_string()).map_err(|e| format!("{}: {e}", rc.display()))?;
    let refused = |e: earthsci_integrator_planner::error::PlanError| {
        format!("the integrator's planner refused the run: {e}")
    };
    let rc = runconfig::read(&rc).map_err(refused)?;
    let info = model::read(&rc).map_err(refused)?;
    let terms = terms::terms(&info).map_err(refused)?;
    Ok((!terms.is_empty(), !info.residuals.is_empty()))
}

/// A path beside `neighbour` for a temporary file of the test or analysis
/// `run`: hidden, and unique to this process and call.
fn scratch_path(neighbour: &Path, run: &str, ext: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = neighbour.parent().unwrap_or(Path::new("."));
    let name = neighbour
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.split('.').next())
        .unwrap_or("model");
    let safe: String = run
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    dir.join(format!(
        ".{name}.{safe}.{}-{}.{ext}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}

/// A temporary JSON file, removed when dropped.
struct ScratchFile(PathBuf);

impl ScratchFile {
    fn write(path: PathBuf, doc: &serde_json::Value) -> Result<ScratchFile, String> {
        std::fs::write(&path, doc.to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(ScratchFile(path))
    }
}

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn scratch_directories_are_private_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;

        let dir = Scratch::new("esm-run-plan").unwrap();
        let other = Scratch::new("esm-run-plan").unwrap();
        assert_ne!(dir.path(), other.path());
        let path = dir.path().to_path_buf();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn column_major_runs_the_first_index_fastest() {
        let v: InlineValue = serde_json::from_str("[[1, 2, 3], [4, 5, 6]]").unwrap();
        assert_eq!(
            column_major(&v, &[2, 3]).unwrap(),
            [1.0, 4.0, 2.0, 5.0, 3.0, 6.0]
        );
        assert_eq!(
            column_major(&InlineValue::Scalar(7.0), &[2, 2]).unwrap(),
            [7.0; 4]
        );
        assert!(column_major(&v, &[3, 2]).is_err());
    }

    #[test]
    fn an_element_key_is_split_and_placed_first_index_fastest() {
        assert_eq!(split_index("u").unwrap(), ("u", None));
        assert_eq!(split_index("M.u[2, 3]").unwrap(), ("M.u", Some(vec![2, 3])));
        assert!(split_index("u[2").is_err());
        assert_eq!(column_major_offset(&[2, 3], &[2, 3]), Some(5));
        assert_eq!(column_major_offset(&[2, 1], &[2, 3]), Some(1));
        assert_eq!(column_major_offset(&[3, 1], &[2, 3]), None);
        assert_eq!(column_major_offset(&[1], &[2, 3]), None);
    }

    #[test]
    fn landed_shortens_a_macro_step_to_the_assertion_times() {
        let rc = |root: serde_json::Value| {
            RunConfig::from_value(&serde_json::json!({
                "esm_integrator": "0.1.0", "model": "m.esm", "schedule": root, "step": {"dt": 3600}
            }))
            .unwrap()
        };
        let dt = |rc: &RunConfig| {
            rc.step
                .as_ref()
                .unwrap()
                .dt
                .as_ref()
                .unwrap()
                .as_f64()
                .unwrap()
        };
        let split = rc(serde_json::json!({"sequence": [{"leaf": "a"}, {"leaf": "b"}]}));
        // The end alone needs no landing: the last macro step ends there.
        assert_eq!(
            dt(&landed(&split, (0.0, 30.0), &[30.0], &[], false).unwrap()),
            3600.0
        );
        assert_eq!(
            dt(&landed(&split, (0.0, 7200.0), &[1800.0, 7200.0], &[], false).unwrap()),
            1800.0
        );
        assert_eq!(
            dt(&landed(&split, (0.0, 7200.0), &[1200.0, 3000.0, 7200.0], &[], false).unwrap()),
            600.0
        );
        // A forced split run still has to reach its original forcing stops.
        assert_eq!(
            dt(&landed(&split, (0.0, 7200.0), &[2400.0], &[3600.0], false).unwrap()),
            1200.0
        );
        // An absolute cadence can have a different phase after replacing t0.
        let mut phased = split.clone();
        phased.step.as_mut().unwrap().hit_multiples = Some(1800.into());
        assert_eq!(
            dt(&landed(&phased, (600.0, 7200.0), &[3000.0], &[], false).unwrap()),
            600.0
        );
        // A root leaf lands on the times inside its macro step.
        let leaf = rc(serde_json::json!({"leaf": "a"}));
        assert_eq!(
            dt(&landed(&leaf, (0.0, 7200.0), &[1234.5, 7200.0], &[], false).unwrap()),
            3600.0
        );
    }
}
