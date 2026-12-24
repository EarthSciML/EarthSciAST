//! The time integrators `esm simulate` runs a dynamic document on.
//!
//! Each is a [`Backend`] behind a cargo feature of this crate, and the
//! features are additive: `diffsol` (on by default) is the solver
//! `earthsci-ast` links, and `integrator` is EarthSciIntegrator. With both in
//! the build, `--backend` picks one per run; with one, it is the default; with
//! neither, [`select`] refuses and names the features to build with. That
//! refusal comes only when a document has something to integrate: [`choose`]
//! checks the command line before anything is loaded, and lets a build with
//! no integrator through, so a static document still evaluates.
//!
//! Both answer with an [`earthsci_ast::Solution`] for summaries and buffered
//! formats. The integrator can also stream to Zarr during integration.

use earthsci_ast::{EsmFile, EsmProblem, Solution, SolveOptions};
use std::path::{Path, PathBuf};

/// One integration of a dynamic document. Each backend reads what it needs:
/// diffsol the Problem, the integrator the document's path and the interval.
#[cfg_attr(
    not(all(feature = "diffsol", feature = "integrator")),
    allow(dead_code)
)]
pub struct SimulateRun<'a> {
    /// The document, as named on the command line.
    pub file: &'a Path,
    /// The document as `earthsci-ast` loaded it, with every metaparameter its
    /// data sources measure closed: the index-set sizes the Problem was built
    /// with.
    pub esm_file: &'a EsmFile,
    /// The Problem `earthsci-ast` built for it over [`Self::tspan`].
    pub prob: &'a EsmProblem,
    /// The solve options the command built (`--observed` among them).
    pub opts: &'a SolveOptions,
    /// The run interval, in seconds of model time.
    pub tspan: (f64, f64),
    /// A CLI destination for the integrator's streaming writer.
    pub zarr_output: Option<&'a Path>,
    /// A buffered file destination requested alongside any configured sinks.
    pub buffered_output: Option<&'a Path>,
    /// The compiler `--compiler` named. Diffsol integrates [`Self::prob`],
    /// built with it; the integrator builds each operator's program with it
    /// (`DataOptions::compiler`), as `esm run --compiler` does.
    pub compiler: Option<earthsci_ast::Compiler>,
}

/// A time integrator `esm simulate` can run on.
pub trait Backend {
    /// The name `--backend` selects it by.
    fn name(&self) -> &'static str;
    /// Integrate `run`, or say why not.
    fn simulate(&self, run: &SimulateRun<'_>) -> Result<Solution, String>;
}

/// The options only EarthSciIntegrator reads. Given with the diffsol backend
/// they are refused rather than ignored.
#[derive(Debug, Clone, Default)]
pub struct IntegratorOptions {
    /// A run configuration (EarthSciIntegrator spec/run-config.md). Without
    /// one, a single adaptive leaf over every operator runs under a fixed
    /// macro step of [`Self::dt`].
    pub run_config: Option<PathBuf>,
    /// The fixed macro step of the default run configuration, in seconds;
    /// default a hundredth of the run interval.
    pub dt: Option<f64>,
    /// Where the plan is written; default a fresh directory under the system
    /// temporary directory, removed after the run.
    pub plan_dir: Option<PathBuf>,
}

impl IntegratorOptions {
    fn is_empty(&self) -> bool {
        self.run_config.is_none() && self.dt.is_none() && self.plan_dir.is_none()
    }
}

/// The `--backend` names this build accepts, in order of preference.
pub fn available() -> &'static [&'static str] {
    &[
        #[cfg(feature = "diffsol")]
        "diffsol",
        #[cfg(feature = "integrator")]
        "integrator",
    ]
}

/// The backend `--backend` names, or this build's default when it names none
/// (`None` when this build has no time integrator at all). Refuses a name
/// that is unknown or not in this build, and integrator options given with
/// diffsol: none of that depends on the document, so the command line is
/// checked before anything is loaded.
pub fn choose(
    name: Option<&str>,
    integrator: &IntegratorOptions,
) -> Result<Option<&'static str>, String> {
    let known = ["diffsol", "integrator"];
    let name: &'static str = match name {
        Some(n) => {
            let n = n.to_ascii_lowercase();
            match known.iter().find(|k| **k == n) {
                Some(k) => k,
                None => {
                    return Err(format!(
                        "unknown backend {n:?}: expected one of {}",
                        known.join(", ")
                    ));
                }
            }
        }
        None => match available().first() {
            Some(n) => n,
            None => return Ok(None),
        },
    };
    if !available().contains(&name) {
        return Err(if name == "integrator" {
            "the `integrator` backend is unavailable in this release of `esm`".into()
        } else {
            format!(
                "backend {name:?} is not in this build of `esm`: rebuild with `--features {name}`"
            )
        });
    }
    if name == "diffsol" && !integrator.is_empty() {
        return Err(
            "--run-config, --dt and --plan-dir configure the `integrator` \
                    backend; the diffsol backend takes none of them"
                .into(),
        );
    }
    Ok(Some(name))
}

/// The backend [`choose`] picked. Called only once a document turns out to
/// have something to integrate, so a build with no time integrator refuses
/// here, not before.
pub fn select(
    choice: Option<&'static str>,
    integrator: IntegratorOptions,
) -> Result<Box<dyn Backend>, String> {
    #[cfg(not(feature = "integrator"))]
    let _ = integrator;
    match choice {
        None => Err(
            "this document has differential equations to integrate, and \
                     this build of `esm` has no time integrator: rebuild with \
                     `--features diffsol`"
                .into(),
        ),
        #[cfg(feature = "diffsol")]
        Some("diffsol") => Ok(Box::new(Diffsol)),
        #[cfg(feature = "integrator")]
        Some("integrator") => Ok(Box::new(integrator::Integrator(integrator))),
        Some(other) => unreachable!("`choose` admits only a backend in this build, not {other}"),
    }
}

/// `earthsci_ast::solve`: diffsol, with the method the document's `solver`
/// block (or the binding default) names.
#[cfg(feature = "diffsol")]
pub struct Diffsol;

#[cfg(feature = "diffsol")]
impl Backend for Diffsol {
    fn name(&self) -> &'static str {
        "diffsol"
    }

    fn simulate(&self, run: &SimulateRun<'_>) -> Result<Solution, String> {
        earthsci_ast::solve(run.prob, run.opts).map_err(|e| format!("solve failed: {e}"))
    }
}

#[cfg(feature = "integrator")]
pub(crate) mod integrator {
    use super::{Backend, IntegratorOptions, SimulateRun};
    use crate::stream_output;
    use earthsci_ast::{ReturnCode, Solution, SolutionMetadata};
    use earthsci_integrator::forcing::DataOptions;
    use earthsci_integrator::planned::load_plan_with;
    use earthsci_integrator_planner::Planned;
    use earthsci_integrator_planner::astdiff::AstDiffBands;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    /// EarthSciIntegrator: plan the run configuration against the document,
    /// write the plan, load it and run it forward.
    pub struct Integrator(pub IntegratorOptions);

    /// A directory the run made itself, removed when the run ends.
    pub(crate) struct Scratch(tempfile::TempDir);

    impl Scratch {
        /// A fresh directory under the system temporary directory, its name
        /// starting with `prefix`.
        pub(crate) fn new(prefix: &str) -> Result<Scratch, String> {
            let mut builder = tempfile::Builder::new();
            builder.prefix(prefix);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            builder
                .tempdir()
                .map(Scratch)
                .map_err(|e| format!("creating a temporary {prefix} directory: {e}"))
        }

        pub(crate) fn path(&self) -> &Path {
            self.0.path()
        }
    }

    pub(crate) fn absolute(p: &Path) -> Result<PathBuf, String> {
        std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// The [`Solution`] of a forward run's `outputs`: the states at each
    /// output, labeled as [`columns`] gives them, with the run's right-hand-
    /// side calls and accepted and rejected steps.
    pub(crate) fn trajectory(
        outputs: &[(f64, Vec<f64>)],
        counts: (u64, u64, u64),
        names: Vec<String>,
        dofs: &[usize],
    ) -> Solution {
        Solution {
            time: outputs.iter().map(|(t, _)| *t).collect(),
            state: dofs
                .iter()
                .map(|&j| outputs.iter().map(|(_, u)| u[j]).collect())
                .collect(),
            state_variable_names: names,
            retcode: ReturnCode::Success,
            metadata: SolutionMetadata {
                alg: "earthsci-integrator".into(),
                n_rhs_calls: counts.0 as usize,
                n_accepted_steps: counts.1 as usize,
                n_rejected_steps: counts.2 as usize,
                ..Default::default()
            },
        }
    }

    impl Backend for Integrator {
        fn name(&self) -> &'static str {
            "integrator"
        }

        fn simulate(&self, run: &SimulateRun<'_>) -> Result<Solution, String> {
            let model = absolute(run.file)?;
            let (dir, _scratch) = match &self.0.plan_dir {
                Some(d) => {
                    std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
                    (d.clone(), None)
                }
                None => {
                    let s = Scratch::new("esm-integrator-plan")?;
                    (s.path().to_path_buf(), Some(s))
                }
            };
            let planned = match &self.0.run_config {
                Some(rc) => plan(&check_model(rc, &model)?, run.tspan)?,
                None => default_plan(&dir, &model, run.tspan, self.0.dt)?,
            };
            same_index_sets(run.esm_file, &planned.model)?;
            planned
                .write(&dir)
                .map_err(|e| format!("writing the plan to {}: {e}", dir.display()))?;

            // The download cache `esm run` reads a plan's data through.
            let data = DataOptions {
                model: Some(model),
                cache_dir: crate::data_sources::integrator_cache_dir(None),
                compiler: run.compiler,
                ..Default::default()
            };
            let mut lp = load_plan_with::<f64>(&dir, &data).map_err(|e| e.to_string())?;
            // Labeled before integrating, so a state that cannot be labeled is
            // refused before the run rather than after it.
            let (names, dofs) = columns(run.prob, &planned.model, &lp.state_dofs, lp.problem.n)?;
            let sample_macro_steps = run.zarr_output.is_none()
                && (run.buffered_output.is_some() || lp.run_config.output.is_none());
            if let Some(path) = run.zarr_output {
                let times = crate::plan_run::output_times(&lp.run_config, lp.tspan)?;
                let states: Vec<_> = lp.state_dofs.keys().cloned().collect();
                stream_output::Layout::from_model(&planned.model).add_sink(
                    &mut lp.run_config,
                    path,
                    times,
                    &states,
                    &lp.state_dofs,
                )?;
            } else if sample_macro_steps {
                if let Some(path) = run.buffered_output {
                    stream_output::check_buffered_path(&lp.run_config, path)?;
                }
                // Validate the number of samples before building the schedule.
                crate::plan_run::output_times(&lp.run_config, lp.tspan)?;
            }
            let spec = stream_output::forward_spec(
                lp.problem,
                &mut lp.run_config,
                lp.tspan,
                lp.timeline.refresh_times(),
                sample_macro_steps,
            )?;
            let u0 = spec.u0();
            let p = spec.problem.p.clone();
            let fwd = spec
                .forward(&u0, &p)
                .map_err(|e| format!("integration failed: {e}"))?;
            let counts = (fwd.rhs_calls, fwd.accepted, fwd.rejected);
            Ok(trajectory(&fwd.outputs, counts, names, &dofs))
        }
    }

    /// The run configuration `rc`, after checking it names the document the
    /// command was given: the planner reads the run configuration's `model`,
    /// so a different one would silently integrate another document.
    pub(crate) fn check_model(rc: &Path, model: &Path) -> Result<PathBuf, String> {
        let text = std::fs::read_to_string(rc).map_err(|e| format!("{}: {e}", rc.display()))?;
        let doc: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", rc.display()))?;
        let named = doc["model"]
            .as_str()
            .ok_or_else(|| format!("{}: no `model`", rc.display()))?;
        let base = rc.parent().unwrap_or(Path::new("."));
        let named = absolute(&base.join(named))?;
        if named != model {
            return Err(format!(
                "{} integrates {}, not {}",
                rc.display(),
                named.display(),
                model.display()
            ));
        }
        Ok(rc.to_path_buf())
    }

    /// Plan the run configuration at `rc` over `tspan`. The caller's interval
    /// overrides the run configuration's and the document's
    /// (spec/run-config.md §1.1).
    pub(crate) fn plan(rc: &Path, tspan: (f64, f64)) -> Result<Planned, String> {
        #[allow(clippy::needless_update)]
        let options = earthsci_integrator_planner::Options {
            time: Some(serde_json::json!({"start": tspan.0, "end": tspan.1})),
            // Every other planner option keeps its default (EarthSciIntegrator
            // 0.5.0 has none; main adds `validate`, D188).
            ..Default::default()
        };
        earthsci_integrator_planner::plan(rc, &options, &AstDiffBands)
            .map_err(|e| format!("the integrator's planner refused the run: {e}"))
    }

    /// The plan used without `--run-config`: the integrator's own default
    /// schedule (`"auto"`, spec/run-config.md §4.1) inside fixed macro steps
    /// of `dt`, which its runtime needs.
    fn default_plan(
        dir: &Path,
        model: &Path,
        tspan: (f64, f64),
        dt: Option<f64>,
    ) -> Result<Planned, String> {
        let dt = dt.unwrap_or((tspan.1 - tspan.0) / 100.0);
        if !(dt.is_finite() && dt > 0.0) {
            return Err(format!(
                "--dt must be a positive number of seconds, not {dt}"
            ));
        }
        let rc = serde_json::json!({
            "esm_integrator": earthsci_integrator::SPEC_VERSION,
            "model": model.to_string_lossy(),
            "schedule": "auto",
            "step": {"dt": dt},
        });
        let path = dir.join("run.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&rc).expect("JSON"))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        plan(&path, tspan)
    }

    /// The integrator re-reads the document from disk, so it never sees a
    /// metaparameter this command closed from the document's data (`earthsci_ast::bind_data_sources`). Refuse when an
    /// index set the integrator planned over has a different size than the
    /// one the Problem was built with, rather than integrate another grid.
    pub(crate) fn same_index_sets(
        file: &earthsci_ast::EsmFile,
        planned: &earthsci_integrator_planner::model::ModelInfo,
    ) -> Result<(), String> {
        let ours = file.index_sets.as_ref();
        for (name, &theirs) in &planned.index_sets {
            let Some(size) = ours.and_then(|o| o.get(name)).and_then(|s| s.size) else {
                continue;
            };
            if size != theirs {
                return Err(format!(
                    "index set {name} has {size} elements in the Problem `esm` built \
                     (sized by the document's data) but {theirs} in the integrator's \
                     plan, which reads the document without its data; the \
                     integrator backend cannot run this document"
                ));
            }
        }
        Ok(())
    }

    /// Column names and the plan DOF each reads, in the order `earthsci-ast`
    /// lays the state out, so `--output` matches the diffsol backend's.
    ///
    /// Matched by element NAME, not position: the planner names every DOF the
    /// way `earthsci-ast` names a state element (`X`, `X[i,j]`), in its own
    /// canonical order. Its numbering is first checked against the loaded
    /// plan's, and any element one side has and the other lacks is refused
    /// rather than written under the wrong name.
    pub(crate) fn columns(
        prob: &earthsci_ast::EsmProblem,
        model: &earthsci_integrator_planner::model::ModelInfo,
        state_dofs: &std::collections::BTreeMap<String, Vec<usize>>,
        n: usize,
    ) -> Result<(Vec<String>, Vec<usize>), String> {
        let dofs = earthsci_integrator_planner::numeric::Dofs::new(model);
        let consistent = dofs.n == n
            && dofs.states.len() == state_dofs.len()
            && dofs.states.iter().all(|(name, (start, ext))| {
                let len: usize = ext.iter().product();
                state_dofs
                    .get(name)
                    .is_some_and(|d| d.iter().copied().eq(*start..start + len))
            });
        if !consistent {
            return Err(
                "the integrator's loaded plan numbers its state differently from its \
                 planner, so its results cannot be labeled"
                    .into(),
            );
        }
        let at: HashMap<String, usize> = dofs
            .element_names()
            .into_iter()
            .enumerate()
            .map(|(j, name)| (name, j))
            .collect();
        let names = prob.state_variable_names();
        if names.len() != at.len() {
            return Err(format!(
                "the Problem `esm` built has {} state elements and the integrator's \
                 plan {}; the integrator backend cannot label this document's results",
                names.len(),
                at.len()
            ));
        }
        let mut cols = Vec::with_capacity(names.len());
        for name in &names {
            let j = at.get(name).ok_or_else(|| {
                format!(
                    "the state element {name} of the Problem `esm` built is not in the \
                     integrator's plan; the integrator backend cannot label this \
                     document's results"
                )
            })?;
            cols.push(*j);
        }
        Ok((names, cols))
    }
}
