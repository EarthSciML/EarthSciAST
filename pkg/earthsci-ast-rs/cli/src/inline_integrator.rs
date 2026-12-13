//! `esm test --backend integrator`: the inline tests (esm-spec §6.6) of one
//! document integrated by EarthSciIntegrator, through
//! [`earthsci_ast::InlineTestOptions::external_solve`].
//!
//! **Run configuration.** A document that names its own run configuration
//! (`solver.external`) is planned with it, the test's interval in place of
//! the configuration's (the caller's interval wins, EarthSciIntegrator
//! spec/run-config.md §1.1); its operators, schedule, methods and tolerances
//! are the author's and are kept. When a fixed macro step would not land on
//! an assertion time, the macro step is shortened until it does. A document
//! with none is planned with one adaptive leaf over every term (a `coupled`
//! node when there are algebraic equations) at the test tolerances, so the
//! test asserts on the model rather than on an operator splitting.
//!
//! **Overrides.** A test's `parameter_overrides` and `initial_conditions`
//! are not written into the document. They reach the loaded plan as
//! EarthSciIntegrator runs a plan with other defaults (its D218): the
//! initial state is the integrator's own with the overrides as the
//! variables' defaults (`ic` equations evaluated with them), scalar
//! parameters go in the parameter vector the run is given, and array
//! parameters in the documents' run-time slots. So one plan serves every
//! test of a document over the same interval. A parameter the integrator's
//! documents baked into their build (a join key, say) is refused by the
//! integrator rather than silently ignored.
//!
//! **Variables the document leaves without a value.** The planner builds
//! the model from the document, so it cannot plan one whose shaped parameter
//! has no `default` (it has no data then), nor build the initial state of an
//! array state that has none. So when a test gives a variable the document
//! leaves without a `default` its value (an override of a shaped parameter,
//! or a whole-variable initial condition of any state, as the Julia
//! extension `EarthSciASTEarthSciIntegratorExt` decides), the test is
//! planned from a temporary copy of the document with those values written
//! in as the variables' defaults, and that plan is shared only by tests that
//! give them the same values. The Julia extension writes the same values
//! into its copy, so the two runs start from the same document.
//!
//! **Observeds** are evaluated from the integrator's states by the planner's
//! observed program, or, where that cannot be used (a model that reads data,
//! an array parameter override, an observed the program does not give), by
//! `earthsci-ast`'s own read-out over the test's Problem
//! ([`earthsci_ast::solution_from_states`]).

use crate::backend::integrator::{Scratch, absolute, columns, plan, same_index_sets, trajectory};
use earthsci_ast::{ExternalSolveRequest, InlineValue, ModelTest, Solution};
use earthsci_integrator::config::RunConfig;
use earthsci_integrator::forcing::DataOptions;
use earthsci_integrator::planned::{LoadedPlan, load_plan_with, load_plan_with_array_inputs};
use earthsci_integrator::schedule::RunSpec;
use earthsci_integrator_planner::model::ModelInfo;
use earthsci_integrator_planner::numeric::{Dofs, Program};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The tests of one document: the plans they share, by [`PlanKey`].
pub(crate) struct InlineTests {
    /// The document, as found on disk.
    source: PathBuf,
    /// The document as written (JSON), read once, when a test first needs
    /// to know which of its variables have a `default`.
    raw: OnceLock<Result<serde_json::Value, String>>,
    plans: Mutex<HashMap<PlanKey, TestPlan>>,
    /// The default run configuration of each document planned without one
    /// of its own, by the document's path.
    defaults: Mutex<HashMap<PathBuf, serde_json::Value>>,
}

/// What one plan is made for: the document (the source, or a copy derived
/// for an injected test or with test values written in), the run
/// configuration and the interval.
#[derive(Clone, PartialEq, Eq, Hash)]
struct PlanKey {
    /// The test whose discretization the document injects: its document is
    /// its own.
    injected: Option<String>,
    /// The values written into the document, as JSON (empty when none).
    written: String,
    run_config: RunConfigKey,
    tspan: (u64, u64),
}

/// The run configuration of a [`PlanKey`].
#[derive(Clone, PartialEq, Eq, Hash)]
enum RunConfigKey {
    /// The document's own, at this path.
    Own(PathBuf),
    /// The default one, at these tolerances (its macro step is the span).
    Default {
        reltol: Option<u64>,
        abstol: Option<u64>,
    },
}

/// One plan and the loaded form the tests run.
struct TestPlan {
    /// The plan directory (and the default run configuration's file).
    dir: Scratch,
    model_path: PathBuf,
    /// The model as the planner read it.
    model: ModelInfo,
    /// The loaded plan: taken while a run holds its problem, and `None`
    /// after a run that could not give it back (then it is loaded again).
    loaded: Option<LoadedPlan<f64>>,
    /// The planner's observed program, built at first use.
    observed: Option<Result<Program, String>>,
    /// The derived document and the copy of its run configuration, removed
    /// with the plan.
    _copies: Vec<ScratchFile>,
}

/// A test's value written into the document as the variable's `default`,
/// because the document gives it none and the planner needs one.
struct Written {
    /// The key, as the test writes it.
    key: String,
    /// The JSON pointer of the variable in the document.
    pointer: String,
    /// The value, as the test writes it.
    value: serde_json::Value,
}

impl InlineTests {
    pub(crate) fn new(source: &Path) -> Result<InlineTests, String> {
        Ok(InlineTests {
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

    /// Integrates one test: the [`earthsci_ast::ExternalSolve`] of
    /// `esm test --backend integrator`.
    pub(crate) fn solve(&self, req: &ExternalSolveRequest<'_>) -> Result<Solution, String> {
        let test = find_test(req.file, req.model_name, req.test_id)
            .ok_or_else(|| format!("no test {} in {}", req.test_id, req.model_name))?;
        let t0 = test.time_span.start;
        let tf = test.time_span.end;
        // A test over a zero-length span asserts on the initial state: it is
        // planned over a unit span and nothing is integrated.
        let zero_span = tf.partial_cmp(&t0) != Some(std::cmp::Ordering::Greater);
        let tspan = if zero_span { (t0, t0 + 1.0) } else { (t0, tf) };

        let external = req.file.solver.as_ref().and_then(|s| s.external.clone());
        let own_rc = match &external {
            Some(name) => {
                if name.contains("://") {
                    return Err(format!(
                        "the document's run configuration {name} is a URL; the integrator \
                         backend reads a run configuration from a file"
                    ));
                }
                let dir = self.source.parent().unwrap_or(Path::new("."));
                let rc = dir.join(name);
                if !rc.is_file() {
                    return Err(format!(
                        "the document names its run configuration {name} (solver.external), \
                         and {} does not exist",
                        rc.display()
                    ));
                }
                Some(absolute(&rc)?)
            }
            None => None,
        };

        // A test that injects a discretization runs the document the runner
        // derived for it; any other, the source.
        let injected = !test.expression_template_imports.is_empty();
        let derived = if injected {
            Some(serde_json::to_value(req.file).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let written = match &derived {
            Some(doc) => undefaulted(test, req.model_name, doc),
            None => undefaulted(test, req.model_name, self.raw()?),
        };
        let key = PlanKey {
            injected: injected.then(|| req.test_id.to_string()),
            written: if written.is_empty() {
                String::new()
            } else {
                serde_json::Value::from_iter(
                    written.iter().map(|w| (w.key.clone(), w.value.clone())),
                )
                .to_string()
            },
            run_config: match &own_rc {
                Some(rc) => RunConfigKey::Own(rc.clone()),
                None => RunConfigKey::Default {
                    reltol: req.opts.reltol.map(f64::to_bits),
                    abstol: req.opts.abstol.map(f64::to_bits),
                },
            },
            tspan: (tspan.0.to_bits(), tspan.1.to_bits()),
        };

        let mut plans = self.plans.lock().unwrap_or_else(|e| {
            // A panic inside a run left the cache in an unknown state.
            let mut g = e.into_inner();
            g.clear();
            g
        });
        if !plans.contains_key(&key) {
            // The document planned: the source as written, unless the test
            // injects a discretization or a value has to be written in.
            let document = match derived {
                Some(doc) => Some(doc),
                None if !written.is_empty() => Some(self.raw()?.clone()),
                None => None,
            };
            let document = document.map(|mut doc| {
                for w in &written {
                    doc.pointer_mut(&w.pointer).expect("found by `undefaulted`")["default"] =
                        w.value.clone();
                }
                doc
            });
            let entry = self.make(own_rc.as_deref(), document, tspan, req)?;
            plans.insert(key.clone(), entry);
        }
        let entry = plans.get_mut(&key).expect("inserted above");
        entry.run(req, test, tspan, zero_span, &written)
    }

    /// Plans the document (`document` written beside the source, else the
    /// source itself) with its run configuration at `own_rc`, else the
    /// default one; writes the plan and loads it.
    fn make(
        &self,
        own_rc: Option<&Path>,
        document: Option<serde_json::Value>,
        tspan: (f64, f64),
        req: &ExternalSolveRequest<'_>,
    ) -> Result<TestPlan, String> {
        let dir = Scratch::new("esm-test-plan")?;
        let mut copies = Vec::new();
        let mut rc = own_rc.map(Path::to_path_buf);
        // A derived document is written beside the source, so its relative
        // references resolve as the source's do.
        let model_path = match document {
            None => self.source.clone(),
            Some(mut doc) => {
                let model = scratch_path(&self.source, req.test_id, "esm");
                if let Some(own) = own_rc {
                    // The document and its run configuration name each other
                    // (the planner checks): a copy of the run configuration,
                    // beside it, names the derived document, and the derived
                    // document names the copy.
                    let copy = scratch_path(own, req.test_id, "run.json");
                    let text = std::fs::read_to_string(own)
                        .map_err(|e| format!("{}: {e}", own.display()))?;
                    let mut cfg: serde_json::Value = serde_json::from_str(&text)
                        .map_err(|e| format!("{}: {e}", own.display()))?;
                    cfg["model"] = model.to_string_lossy().into();
                    doc["solver"]["external"] = copy.to_string_lossy().into();
                    copies.push(ScratchFile::write(copy.clone(), &cfg)?);
                    rc = Some(copy);
                }
                copies.push(ScratchFile::write(model.clone(), &doc)?);
                model
            }
        };
        let rc = match rc {
            Some(rc) => rc,
            None => {
                let default = self.default_run_config(&model_path, req, tspan.1 - tspan.0)?;
                let path = dir.0.join("run.json");
                std::fs::write(&path, default.to_string())
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                path
            }
        };
        let planned = plan(&rc, tspan)?;
        same_index_sets(req.file, &planned.model)?;
        let plan_dir = dir.0.join("plan");
        planned
            .write(&plan_dir)
            .map_err(|e| format!("writing the plan to {}: {e}", plan_dir.display()))?;
        let mut entry = TestPlan {
            dir,
            model_path,
            model: planned.model,
            loaded: None,
            observed: None,
            _copies: copies,
        };
        entry.loaded = Some(entry.load(req, false)?);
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

impl TestPlan {
    /// The plan loaded for running; with `arrays`, every document reads its
    /// array parameters from run-time slots.
    fn load(
        &self,
        req: &ExternalSolveRequest<'_>,
        arrays: bool,
    ) -> Result<LoadedPlan<f64>, String> {
        let data = DataOptions {
            model: Some(self.model_path.clone()),
            cache_dir: crate::data_sources::integrator_cache_dir(None),
            compiler: Some(req.prob.compiler()),
            ..Default::default()
        };
        let dir = self.dir.0.join("plan");
        if arrays {
            load_plan_with_array_inputs::<f64>(&dir, &data)
        } else {
            load_plan_with::<f64>(&dir, &data)
        }
        .map_err(|e| e.to_string())
    }

    /// Runs `test` on the loaded plan with its overrides, but for those
    /// `written` into its document.
    fn run(
        &mut self,
        req: &ExternalSolveRequest<'_>,
        test: &ModelTest,
        tspan: (f64, f64),
        zero_span: bool,
        written: &[Written],
    ) -> Result<Solution, String> {
        let overrides = Overrides::of(test, req.model_name, &self.model, written)?;
        // Array parameters are set in run-time slots, which keep what they
        // are set to: a test that sets one loads the plan for itself.
        let shared = overrides.arrays.is_empty();
        let lp = if shared {
            match self.loaded.take() {
                Some(lp) => lp,
                None => self.load(req, false)?,
            }
        } else {
            let lp = self.load(req, true)?;
            for (name, values) in &overrides.arrays {
                lp.timeline.set_array_parameter(name, values)?;
            }
            lp
        };
        let (lp, run) = run_loaded(lp, req, &overrides, tspan, zero_span);
        let labeled = lp
            .as_ref()
            .map(|lp| columns(req.prob, &self.model, &lp.state_dofs, lp.problem.n));
        if shared {
            self.loaded = lp;
        }
        let (outputs, counts) = run?;
        let (names, dofs) = labeled.expect("a run that succeeds gives its plan back")?;
        let mut sol = trajectory(&outputs, counts, names, &dofs);
        self.add_observed(req, &overrides, &outputs, &mut sol)?;
        Ok(sol)
    }

    /// Appends the observed rows `solve` would: by the planner's observed
    /// program where it serves, else by `earthsci-ast`'s read-out.
    fn add_observed(
        &mut self,
        req: &ExternalSolveRequest<'_>,
        overrides: &Overrides,
        outputs: &[(f64, Vec<f64>)],
        sol: &mut Solution,
    ) -> Result<(), String> {
        let planner = if !self.model.used.is_empty() {
            Err("the model reads data, which the planner's observed program reads at its defaults")
        } else if !overrides.arrays.is_empty() {
            Err("the test overrides an array parameter")
        } else {
            Ok(())
        };
        let rows = planner
            .map_err(str::to_string)
            .and_then(|()| self.planner_observed(req, overrides, outputs));
        match rows {
            Ok(rows) => {
                for (n, r) in rows {
                    sol.state_variable_names.push(n);
                    sol.state.push(r);
                }
            }
            Err(_) => {
                let read = earthsci_ast::solution_from_states(
                    req.prob,
                    req.opts,
                    sol.time.clone(),
                    std::mem::take(&mut sol.state),
                )
                .map_err(|e| format!("reading the observeds from the integrator's states: {e}"))?;
                sol.state = read.state;
                sol.state_variable_names = read.state_variable_names;
            }
        }
        Ok(())
    }

    /// Every scalar observed, and each array observed the assertions read,
    /// one row per cell (`name[i,j]`, 1-based, first index fastest), at each
    /// output, by the planner's observed program.
    fn planner_observed(
        &mut self,
        req: &ExternalSolveRequest<'_>,
        overrides: &Overrides,
        outputs: &[(f64, Vec<f64>)],
    ) -> Result<Vec<(String, Vec<f64>)>, String> {
        let model = &self.model;
        let base = self.model_path.parent().map(Path::to_path_buf);
        let tspan = (
            outputs.first().map_or(0.0, |o| o.0),
            outputs.last().map_or(0.0, |o| o.0),
        );
        let prog = self
            .observed
            .get_or_insert_with(|| {
                let doc: serde_json::Value =
                    serde_json::from_slice(&model.bytes).map_err(|e| e.to_string())?;
                let span = if tspan.1 > tspan.0 {
                    tspan
                } else {
                    (tspan.0, tspan.0 + 1.0)
                };
                Program::with_observed_at(&doc, base.as_deref(), span, &Dofs::new(model))
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let mut p = prog.default_parameters().to_vec();
        for (slot, v) in prog.program().parameters().iter().zip(p.iter_mut()) {
            if let Some(x) = overrides.scalars.get(&slot.name) {
                *v = *x;
            }
        }
        let wanted = |name: &str| {
            req.opts
                .output_observed
                .iter()
                .any(|w| w == name || name.rsplit_once('.').is_some_and(|(_, bare)| bare == w))
        };
        let mut rows: Vec<(String, Vec<f64>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for (t, u) in outputs {
            for (name, vals) in prog.observed(u, &p, *t, None)? {
                let shape: Vec<usize> = model
                    .flat
                    .observed_variables
                    .get(&name)
                    .and_then(|v| v.shape.clone())
                    .unwrap_or_default()
                    .iter()
                    .map(|s| model.index_sets.get(s).copied().unwrap_or(0).max(0) as usize)
                    .collect();
                // A scalar is one row by its name; an array of one cell is
                // still an array (`name[1]`).
                let cells: Vec<String> = if vals.len() == 1 && shape.is_empty() {
                    vec![name.clone()]
                } else if wanted(&name) && shape.iter().product::<usize>() == vals.len() {
                    (0..vals.len())
                        .map(|k| format!("{name}[{}]", cell(k, &shape)))
                        .collect()
                } else {
                    continue;
                };
                for (c, v) in cells.into_iter().zip(vals) {
                    let r = *index.entry(c.clone()).or_insert_with(|| {
                        rows.push((c, Vec::new()));
                        rows.len() - 1
                    });
                    rows[r].1.push(v);
                }
            }
        }
        // Every array observed the assertions read must be among them.
        let missing: Vec<&String> = req
            .opts
            .output_observed
            .iter()
            .filter(|w| {
                !rows.iter().any(|(n, _)| {
                    let stem = n.split('[').next().unwrap_or(n);
                    stem == w.as_str() || stem.ends_with(&format!(".{w}"))
                })
            })
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "the planner's observed program gives no {missing:?}"
            ));
        }
        Ok(rows)
    }
}

/// The states at each output time of a run, and its right-hand-side calls
/// and accepted and rejected steps.
type Run = (Vec<(f64, Vec<f64>)>, (u64, u64, u64));

/// Runs a test on the loaded plan `lp` with its `overrides`: its states at
/// the assertion times (the initial state alone for a zero-length span).
/// Gives the loaded plan back, or `None` when the run consumed it.
fn run_loaded(
    lp: LoadedPlan<f64>,
    req: &ExternalSolveRequest<'_>,
    overrides: &Overrides,
    tspan: (f64, f64),
    zero_span: bool,
) -> (Option<LoadedPlan<f64>>, Result<Run, String>) {
    // The initial state the plan with the test's values as defaults starts
    // from, its `ic` equations evaluated with them (D218).
    let u0 = if overrides.defaults.is_empty() {
        Ok(lp.problem.u0.clone())
    } else {
        match &lp.initial {
            Some(initial) => initial
                .with_defaults(&overrides.defaults)
                .map_err(|e| format!("the initial state with the test's values: {e}")),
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
        Ok(u0)
    });
    let u0 = match u0.and_then(|u0| unset_states(&lp, &u0).map(|()| u0)) {
        Ok(u0) => u0,
        Err(e) => return (Some(lp), Err(e)),
    };
    let mut p = lp.problem.p.clone();
    for (i, name) in lp.problem.param_names.iter().enumerate() {
        if let Some(x) = overrides.scalars.get(name) {
            p[i] = *x;
        }
    }
    if zero_span {
        return (Some(lp), Ok((vec![(tspan.0, u0)], (0, 0, 0))));
    }
    let times: Vec<f64> = req
        .opts
        .saveat
        .iter()
        .flatten()
        .copied()
        .filter(|&t| t > tspan.0)
        .collect();
    let rc = match landed(&lp.run_config, tspan, &times) {
        Ok(rc) => rc,
        Err(e) => return (Some(lp), Err(e)),
    };
    let LoadedPlan {
        problem,
        run_config,
        tspan: plan_tspan,
        state_dofs,
        timeline,
        initial,
    } = lp;
    let spec = RunSpec::with_problem_and_tstops(
        problem,
        &rc,
        tspan,
        Some(&times),
        timeline.refresh_times(),
    );
    let mut spec = match spec {
        Ok(s) => s,
        Err(e) => return (None, Err(e.to_string())),
    };
    spec.history = false;
    let fwd = if overrides.defaults.is_empty() {
        spec.forward(&u0, &p)
    } else {
        spec.forward_with_initial_defaults(&u0, &p)
    };
    let fwd = fwd
        .map(|f| (f.outputs, (f.rhs_calls, f.accepted, f.rejected)))
        .map_err(|e| format!("integration failed: {e}"));
    let lp = LoadedPlan {
        problem: spec.problem,
        run_config,
        tspan: plan_tspan,
        state_dofs,
        timeline,
        initial,
    };
    (Some(lp), fwd)
}

/// Refuses an initial state with a state the model gives no starting value
/// and the test none either (EarthSciIntegrator starts it from NaN, D226).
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
        "no starting value for {}: the model declares no default and the test gives no \
         initial condition",
        unset.join(", ")
    ))
}

/// The run configuration `rc` with a fixed macro step short enough to land on
/// every time of `times` (EarthSciIntegrator spec/run-config.md §5, §8
/// rule 9), unless its root lands on them itself (a single `leaf` or
/// `coupled` node). The longest such step no longer than the configured one.
fn landed(rc: &RunConfig, tspan: (f64, f64), times: &[f64]) -> Result<RunConfig, String> {
    let mut rc = rc.clone();
    let root = &rc.schedule;
    let lands_itself = (root.get("leaf").is_some() || root.get("coupled").is_some())
        && !matches!(root["dt"].as_str(), Some("step" | "accumulated"));
    let Some(dt) = rc
        .step
        .as_ref()
        .and_then(|s| s.dt.as_ref())
        .and_then(serde_json::Value::as_f64)
    else {
        return Ok(rc);
    };
    if lands_itself || dt.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return Ok(rc);
    }
    let on = |d: f64, t: f64| {
        let k = ((t - tspan.0) / d).round();
        let b = tspan.0 + k * d;
        (t - b).abs() <= 100.0 * f64::EPSILON * t.abs().max(b.abs()).max(f64::MIN_POSITIVE)
    };
    let inner: Vec<f64> = times.iter().copied().filter(|&t| t < tspan.1).collect();
    if inner.iter().all(|&t| on(dt, t)) {
        return Ok(rc);
    }
    // The largest step dividing every offset from t0, as the binary64
    // Euclidean algorithm finds it.
    let tol = 1e-9 * (tspan.1 - tspan.0).abs();
    let mut g = 0.0_f64;
    for &t in &inner {
        let (mut a, mut b) = (g.max(t - tspan.0), g.min(t - tspan.0));
        while b > tol {
            (a, b) = (b, a % b);
        }
        g = a;
    }
    let d = g / (g / dt).ceil();
    if d.partial_cmp(&tol) != Some(std::cmp::Ordering::Greater) || !inner.iter().all(|&t| on(d, t))
    {
        return Err(format!(
            "the run configuration's macro step of {dt} s lands on no step that reaches every \
             assertion time"
        ));
    }
    if let Some(step) = rc.step.as_mut() {
        step.dt = Some(d.into());
    }
    Ok(rc)
}

/// A test's overrides, as the loaded plan takes them.
#[derive(Default)]
struct Overrides {
    /// Every override, by the flattened name of what it sets, as a `default`
    /// is written: the initial state is built with them.
    defaults: serde_json::Map<String, serde_json::Value>,
    /// The scalar parameters, by flattened name.
    scalars: HashMap<String, f64>,
    /// The array parameters, column-major, by flattened name.
    arrays: BTreeMap<String, Vec<f64>>,
    /// The initial conditions, by flattened state name: every cell,
    /// column-major, or one cell at its column-major offset. They are
    /// written into the initial state last, since a test's initial condition
    /// wins over the state's `ic` equation (esm-spec §11.4).
    states: Vec<(String, Option<usize>, Vec<f64>)>,
}

impl Overrides {
    /// `test`'s `parameter_overrides` and `initial_conditions`, its keys
    /// read in the component `component` (esm-spec §6.6.2) against the
    /// model the planner read, but for the parameters `written` into the
    /// model as their defaults.
    fn of(
        test: &ModelTest,
        component: &str,
        model: &ModelInfo,
        written: &[Written],
    ) -> Result<Overrides, String> {
        let flat = &model.flat;
        let mut out = Overrides::default();
        let resolve = |key: &str, known: &dyn Fn(&str) -> bool| -> Option<String> {
            [format!("{component}.{key}"), key.to_string()]
                .into_iter()
                .find(|n| known(n))
        };
        let extents = |shape: &Option<Vec<String>>| -> Vec<usize> {
            shape
                .iter()
                .flatten()
                .map(|s| model.index_sets.get(s).copied().unwrap_or(0).max(0) as usize)
                .collect()
        };
        for (key, value) in test.initial_conditions.iter().flatten() {
            let (base, index) = split_index(key)?;
            let name =
                resolve(base, &|n| flat.state_variables.contains_key(n)).ok_or_else(|| {
                    format!("the initial condition {key} names no state of the integrator's plan")
                })?;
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
        for (key, value) in test.parameter_overrides.iter().flatten() {
            let in_model = written.iter().any(|w| &w.key == key);
            let name = match resolve(key, &|n| flat.parameters.contains_key(n)) {
                Some(name) => name,
                None if in_model => continue,
                None => {
                    return Err(format!(
                        "the parameter override {key} names no parameter of the integrator's plan"
                    ));
                }
            };
            if model.used.contains(&name) {
                return Err(format!(
                    "the test sets {key}, which the integrator's plan reads from the model's \
                     data; the integrator backend cannot replace a data-fed parameter"
                ));
            }
            if in_model {
                continue;
            }
            let shape = flat.parameters[&name].shape.clone().unwrap_or_default();
            if shape.is_empty() {
                let x = value.as_scalar().ok_or_else(|| {
                    format!("the parameter override {key} gives an array for a scalar parameter")
                })?;
                out.scalars.insert(name.clone(), x);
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
        Ok(out)
    }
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

/// The 1-based subscripts of element `k` of `shape`, the first index fastest.
fn cell(mut k: usize, shape: &[usize]) -> String {
    let mut idx = Vec::with_capacity(shape.len());
    for &e in shape {
        idx.push((k % e + 1).to_string());
        k /= e;
    }
    idx.join(",")
}

/// The values of `test` (in component `component`) the planner needs
/// written into the raw document `doc`, by key: as the Julia extension
/// decides, each whole-variable initial condition of a variable the document
/// gives no `default`, and each override of a shaped parameter the document
/// gives none. Scalar parameters and the other overrides reach the run as
/// overrides; the Julia extension also writes in a shaped parameter that has
/// a default, which here reaches the run's array slots instead.
fn undefaulted(test: &ModelTest, component: &str, doc: &serde_json::Value) -> Vec<Written> {
    let entry = |key: &str| {
        let pointer = variable_pointer(doc, component, key)?;
        let var = doc.pointer(&pointer)?;
        var.get("default").is_none().then_some((pointer, var))
    };
    let shaped = |var: &serde_json::Value| {
        var.get("shape")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|s| !s.is_empty())
    };
    let ics = test
        .initial_conditions
        .iter()
        .flatten()
        .filter_map(|(key, value)| {
            let (pointer, _) = entry(key)?;
            Some((key, pointer, value))
        });
    let params = test
        .parameter_overrides
        .iter()
        .flatten()
        .filter_map(|(key, value)| {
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

/// The test `id` of the component `component` of `file`.
fn find_test<'a>(
    file: &'a earthsci_ast::EsmFile,
    component: &str,
    id: &str,
) -> Option<&'a ModelTest> {
    let model = file
        .models
        .as_ref()
        .and_then(|m| m.get(component))
        .and_then(|m| m.tests.as_ref());
    let reactions = file
        .reaction_systems
        .as_ref()
        .and_then(|r| r.get(component))
        .and_then(|r| r.tests.as_ref());
    model
        .into_iter()
        .chain(reactions)
        .flatten()
        .find(|t| t.id == id)
}

/// Whether the model at `path` has terms to integrate, and algebraic
/// equations, as the planner forms them (its pass 1).
fn term_kinds(path: &Path) -> Result<(bool, bool), String> {
    use earthsci_integrator_planner::{model, runconfig, terms};
    let dir = Scratch::new("esm-test-terms")?;
    let rc = dir.0.join("run.json");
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

/// A path beside `neighbour` for a temporary file of `test`: hidden, and
/// unique to this process and call.
fn scratch_path(neighbour: &Path, test: &str, ext: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = neighbour.parent().unwrap_or(Path::new("."));
    let name = neighbour
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.split('.').next())
        .unwrap_or("model");
    let safe: String = test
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
        assert_eq!(dt(&landed(&split, (0.0, 30.0), &[30.0]).unwrap()), 3600.0);
        assert_eq!(
            dt(&landed(&split, (0.0, 7200.0), &[1800.0, 7200.0]).unwrap()),
            1800.0
        );
        assert_eq!(
            dt(&landed(&split, (0.0, 7200.0), &[1200.0, 3000.0, 7200.0]).unwrap()),
            600.0
        );
        // A root leaf lands on the times inside its macro step.
        let leaf = rc(serde_json::json!({"leaf": "a"}));
        assert_eq!(
            dt(&landed(&leaf, (0.0, 7200.0), &[1234.5, 7200.0]).unwrap()),
            3600.0
        );
    }

    #[test]
    fn cells_are_one_based_first_index_fastest() {
        assert_eq!(cell(0, &[2, 3]), "1,1");
        assert_eq!(cell(1, &[2, 3]), "2,1");
        assert_eq!(cell(5, &[2, 3]), "2,3");
    }
}
