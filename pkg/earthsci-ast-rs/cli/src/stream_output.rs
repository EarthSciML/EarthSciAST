//! Attach a CLI Zarr destination to an EarthSciIntegrator forward run.

use earthsci_ast::{EsmFile, HasSubsystems};
use earthsci_integrator::config::RunConfig;
use earthsci_integrator::schedule::RunSpec;
use earthsci_integrator::toy::ToyProblem;
use earthsci_integrator_planner::model::ModelInfo;
use earthsci_integrator_planner::output::{Axis, Output, Sink, Variable, local_path, node_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

/// Retain only the samples the CLI consumes. The plan determines the solver
/// stops and the CLI selects samples from the resulting macro-step boundaries.
pub(crate) fn forward_spec(
    problem: ToyProblem<f64>,
    rc: &mut RunConfig,
    tspan: (f64, f64),
    refresh_times: &[f64],
    sample_macro_steps: bool,
) -> Result<RunSpec<f64>, String> {
    let sample_macro_steps = sample_macro_steps && rc.step.as_ref().is_some_and(|s| s.dt.is_some());
    if let Some(output) = &mut rc.output {
        output["stream_only"] = Value::Bool(!sample_macro_steps);
    }
    let mut spec = RunSpec::with_problem_and_tstops(problem, rc, tspan, None, refresh_times)
        .map_err(|e| e.to_string())?;
    if sample_macro_steps {
        // The accepted boundary can snap to a forcing or planned output stop.
        // Select the exact boundaries after the solver has scheduled them.
        spec.output_times = spec.bounds[1..].to_vec();
    }
    // Already the 0.6 default; kept explicit to state the bounded-memory
    // intent. A run config with an adjoint `functional` still keeps history.
    spec.history = false;
    // The CLI uses one executor thread. Keep groups in order to avoid
    // Integrator 0.9 sorting them by cost on every lock-step subcycle.
    spec.set_lanes(1);
    Ok(spec)
}

pub(crate) fn check_buffered_path(rc: &RunConfig, path: &Path) -> Result<(), String> {
    let Some(output) = &rc.output else {
        return Ok(());
    };
    let output: Output = serde_json::from_value(output.clone()).map_err(|e| e.to_string())?;
    let path = local_path(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for sink in &output.sinks {
        let dest = local_path(&sink.destination()).map_err(|e| e.to_string())?;
        let root = local_path(&sink.path).map_err(|e| e.to_string())?;
        let group_metadata = dest
            .ancestors()
            .take_while(|parent| parent.starts_with(&root))
            .any(|parent| path == parent.join("zarr.json"));
        if path.starts_with(&dest) || dest.starts_with(&path) || group_metadata {
            return Err(format!(
                "JSON output {} overlaps configured Zarr sink {}",
                path.display(),
                dest.display()
            ));
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Layout {
    time_units: String,
    axes: BTreeMap<String, Axis>,
    variables: BTreeMap<String, Variable>,
}

#[derive(Default)]
struct CoordinateMetadata<'a> {
    units: Option<&'a str>,
    standard_name: Option<&'a str>,
    axis: Option<&'a str>,
    values: Option<&'a [f64]>,
}

impl Layout {
    pub(crate) fn from_model(model: &ModelInfo) -> Self {
        let variables = model
            .shapes
            .iter()
            .map(|(name, shape)| {
                let units = model.flat.state_variables[name].units.clone();
                (name.clone(), variable(name, shape.clone(), units))
            })
            .collect();
        // The planner can use a different version of EarthSciAST from the CLI.
        let doc = &model.file;
        let temporal = doc.domain.as_ref().and_then(|d| d.temporal.as_ref());
        Self::new(temporal, variables, |name| {
            let coord = doc.coordinates.as_ref().and_then(|coords| coords.get(name));
            let metadata = coord.map(|c| CoordinateMetadata {
                units: c.units.as_deref(),
                standard_name: c.standard_name.as_deref(),
                axis: c.axis.as_deref(),
                values: c.values.as_deref(),
            });
            (model.index_sets[name] as usize, metadata)
        })
    }

    /// A plan from another planner or an older CLI has no Zarr layout in its
    /// sidecar. Its RHS and residual documents declare the full state layout.
    pub(crate) fn from_plan(dir: &Path, plan: &Value, names: &[String]) -> Result<Self, String> {
        let path = plan["derived"]
            .as_object()
            .into_iter()
            .flatten()
            .find(|(_, entry)| matches!(entry["kind"].as_str(), Some("rhs" | "residual")))
            .map(|(path, _)| dir.join(path))
            .ok_or("the plan has no derived state document for Zarr output")?;
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let doc: EsmFile =
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut variables = BTreeMap::new();
        for name in names {
            let declaration = (|| {
                let (component, var) = name.rsplit_once('.')?;
                let mut path = component.split('.');
                let model = doc.models.as_ref()?.get(path.next()?)?;
                let subsystems: Vec<_> = path.collect();
                model.inline_subsystem_at(&subsystems)?.variables.get(var)
            })()
            .ok_or_else(|| format!("{}: missing state {name}", path.display()))?;
            let shape = declaration.shape.clone().unwrap_or_default();
            variables.insert(
                name.clone(),
                variable(name, shape, declaration.units.clone()),
            );
        }
        let temporal = doc.domain.as_ref().and_then(|d| d.temporal.as_ref());
        let mut layout = Self::new(temporal, variables, |name| {
            let length = doc
                .index_sets
                .as_ref()
                .and_then(|sets| sets.get(name))
                .and_then(|set| set.size)
                .and_then(|size| usize::try_from(size).ok())
                .unwrap_or(0);
            let coord = doc.coordinates.as_ref().and_then(|coords| coords.get(name));
            let metadata = coord.map(|c| CoordinateMetadata {
                units: c.units.as_deref(),
                standard_name: c.standard_name.as_deref(),
                axis: c.axis.as_deref(),
                values: c.values.as_deref(),
            });
            (length, metadata)
        });
        if let Some(output) = plan.get("output") {
            let output: Output =
                serde_json::from_value(output.clone()).map_err(|e| e.to_string())?;
            for (name, axis) in &mut layout.axes {
                if axis.values.is_none()
                    && let Some(known) = output
                        .sinks
                        .iter()
                        .filter_map(|sink| sink.axes.get(name))
                        .find(|known| {
                            known.node == axis.node
                                && known.length == axis.length
                                && known.values.is_some()
                        })
                {
                    *axis = known.clone();
                }
            }
        }
        Ok(layout)
    }

    fn new<'a>(
        temporal: Option<&Value>,
        variables: BTreeMap<String, Variable>,
        axis_metadata: impl Fn(&str) -> (usize, Option<CoordinateMetadata<'a>>),
    ) -> Self {
        let axis_names: BTreeSet<_> = variables.values().flat_map(|v| &v.axes).collect();
        let axes = axis_names
            .into_iter()
            .map(|name| {
                let (length, coord) = axis_metadata(name);
                let coord = coord.unwrap_or_default();
                let attrs = [
                    ("units", coord.units),
                    ("standard_name", coord.standard_name),
                    ("axis", coord.axis),
                ]
                .into_iter()
                .filter_map(|(key, value)| Some((key.into(), Value::String(value?.into()))))
                .collect();
                (
                    name.clone(),
                    Axis {
                        node: node_name(name),
                        length,
                        values: coord.values.map(<[f64]>::to_vec),
                        attrs,
                    },
                )
            })
            .collect();
        let origin = temporal
            .and_then(|time| time.get("reference_time").or_else(|| time.get("start")))
            .and_then(Value::as_str)
            .unwrap_or("1970-01-01T00:00:00Z");
        Self {
            time_units: format!("seconds since {origin}"),
            axes,
            variables,
        }
    }

    pub(crate) fn add_sink(
        &self,
        rc: &mut RunConfig,
        path: &Path,
        times: Vec<f64>,
        names: &[String],
        state_dofs: &BTreeMap<String, Vec<usize>>,
    ) -> Result<(), String> {
        if path
            .to_str()
            .is_none_or(|p| p.is_empty() || p.contains("://"))
        {
            return Err(format!(
                "{}: Zarr output needs a local filesystem path",
                path.display()
            ));
        }
        let path = local_path(path).map_err(|e| format!("{}: {e}", path.display()))?;
        match path.join("zarr.json").symlink_metadata() {
            Ok(_) => {
                return Err(format!(
                    "{}: existing output stream or Zarr group",
                    path.display()
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        let mut sink = Sink {
            path,
            group: String::new(),
            times,
            axes: BTreeMap::new(),
            variables: BTreeMap::new(),
        };
        let mut nodes = BTreeSet::new();
        for name in names.iter().collect::<BTreeSet<_>>() {
            let layout_error = || format!("state {name} has no matching Zarr layout in the plan");
            let var = self.variables.get(name).ok_or_else(layout_error)?;
            if var.node != node_name(name) || !nodes.insert(&var.node) {
                return Err(layout_error());
            }
            let mut size = 1usize;
            for dim in &var.axes {
                let axis = self.axes.get(dim).ok_or_else(layout_error)?;
                if axis.node != node_name(dim)
                    || axis.length == 0
                    || axis.values.as_ref().is_some_and(|v| v.len() != axis.length)
                {
                    return Err(format!("invalid Zarr axis {dim:?}"));
                }
                size = size.checked_mul(axis.length).ok_or_else(layout_error)?;
                if !sink.axes.contains_key(dim) {
                    if !nodes.insert(&axis.node) {
                        return Err(format!("Zarr node name collision at {dim:?}"));
                    }
                    sink.axes.insert(dim.clone(), axis.clone());
                }
            }
            if size != state_dofs[name].len() {
                return Err(layout_error());
            }
            sink.variables.insert(name.clone(), var.clone());
        }
        if sink.variables.is_empty() {
            return Err("Zarr output needs at least one state".into());
        }
        let mut output: Output = match &rc.output {
            Some(value) => serde_json::from_value(value.clone()).map_err(|e| e.to_string())?,
            None => Output {
                time_units: self.time_units.clone(),
                times: vec![],
                stream_only: true,
                sinks: vec![],
                adjoint: None,
            },
        };
        output.stream_only = true;
        output.sinks.push(sink);
        rc.output = Some(serde_json::to_value(output).map_err(|e| e.to_string())?);
        Ok(())
    }
}

fn variable(name: &str, axes: Vec<String>, units: Option<String>) -> Variable {
    Variable {
        node: node_name(name),
        axes,
        units,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use earthsci_integrator::toy::toy_problem;
    use serde_json::json;

    #[test]
    fn forward_samples_without_solver_history() {
        let config = json!({
            "esm_integrator": earthsci_integrator::SPEC_VERSION,
            "model": "toy:forced_decay",
            "schedule": {
                "leaf": "decay", "alg": "Tsit5",
                "control": {"reltol": 1e-6, "abstol": 1e-8}
            },
            "step": {"dt": 0.25},
            "output": {
                "times": [0.125],
                "stream_only": false,
                "time_units": "seconds since 1970-01-01T00:00:00Z",
                "sinks": []
            }
        });
        // A forcing refresh can move a fixed boundary by a floating-point ULP.
        let refresh = 0.5_f64.next_up();
        for (sample_macro_steps, expected) in [
            (false, &[0.0, 1.0][..]),
            (true, &[0.0, 0.25, refresh, 0.75, 1.0][..]),
        ] {
            let mut rc = RunConfig::from_value(&config).unwrap();
            let problem = toy_problem(&rc.model).unwrap();
            let spec =
                forward_spec(problem, &mut rc, (0.0, 1.0), &[refresh], sample_macro_steps).unwrap();
            assert!(spec.stop_times.contains(&0.125));
            assert!(spec.refresh_times.contains(&refresh));
            let run = spec.forward(&spec.u0(), &spec.problem.p).unwrap();
            assert_eq!(run.checkpoints.len(), 2);
            assert!(run.tape.records.is_empty());
            assert!(run.accepted > 0);
            let times: Vec<_> = run.outputs.iter().map(|(t, _)| *t).collect();
            assert_eq!(times, expected);
        }
    }

    #[test]
    fn variable_steps_keep_endpoints_without_configured_output() {
        let mut rc = RunConfig::from_value(&json!({
            "esm_integrator": earthsci_integrator::SPEC_VERSION,
            "model": "toy:forced_decay",
            "schedule": {"leaf": "decay", "alg": "ForwardEuler", "dt": "step"},
            "step": {"limits": [{"max": 0.25}]}
        }))
        .unwrap();
        let problem = toy_problem(&rc.model).unwrap();
        let spec = forward_spec(problem, &mut rc, (0.0, 1.0), &[], true).unwrap();
        let run = spec.forward(&spec.u0(), &spec.problem.p).unwrap();
        assert_eq!(run.checkpoints.len(), 2);
        assert!(run.tape.records.is_empty());
        let times: Vec<_> = run.outputs.iter().map(|(t, _)| *t).collect();
        assert_eq!(times, [0.0, 1.0]);
    }
}
