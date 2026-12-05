//! Attach a CLI Zarr destination to an EarthSciIntegrator forward run.

use earthsci_ast::{EsmFile, HasSubsystems};
use earthsci_integrator::config::RunConfig;
use earthsci_integrator::schedule::ForwardRun;
use earthsci_integrator::tape::Checkpoint;
use earthsci_integrator_planner::model::ModelInfo;
use earthsci_integrator_planner::output::{Axis, Output, Sink, Variable, local_path, node_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

/// Read the CLI's fixed-step samples or the two endpoints of a variable-step
/// run from accepted checkpoints. The plan keeps its own solver stops.
pub(crate) fn samples(
    run: &ForwardRun<f64>,
    fixed_step: bool,
) -> impl Iterator<Item = &Checkpoint<f64>> + Clone {
    let checkpoints = &run.checkpoints;
    let (early, last) = checkpoints.split_at(checkpoints.len().saturating_sub(1));
    let early = if fixed_step {
        early
    } else {
        &early[..early.len().min(1)]
    };
    early.iter().chain(last)
}

pub(crate) fn retain_endpoints(rc: &mut RunConfig) {
    if let Some(output) = &mut rc.output {
        output["stream_only"] = Value::Bool(true);
    }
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
        Self::new(&model.file, variables, |axis| {
            model.index_sets[axis] as usize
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
        let mut layout = Self::new(&doc, variables, |axis| {
            doc.index_sets
                .as_ref()
                .and_then(|sets| sets.get(axis))
                .and_then(|set| set.size)
                .and_then(|size| usize::try_from(size).ok())
                .unwrap_or(0)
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

    fn new(
        doc: &EsmFile,
        variables: BTreeMap<String, Variable>,
        length: impl Fn(&str) -> usize,
    ) -> Self {
        let axis_names: BTreeSet<_> = variables.values().flat_map(|v| &v.axes).collect();
        let axes = axis_names
            .into_iter()
            .map(|name| {
                let coord = doc.coordinates.as_ref().and_then(|coords| coords.get(name));
                let attrs = coord
                    .into_iter()
                    .flat_map(|c| {
                        [
                            ("units", &c.units),
                            ("standard_name", &c.standard_name),
                            ("axis", &c.axis),
                        ]
                    })
                    .filter_map(|(key, value)| Some((key.into(), Value::String(value.clone()?))))
                    .collect();
                (
                    name.clone(),
                    Axis {
                        node: node_name(name),
                        length: length(name),
                        values: coord.and_then(|c| c.values.clone()),
                        attrs,
                    },
                )
            })
            .collect();
        let origin = doc
            .domain
            .as_ref()
            .and_then(|domain| domain.temporal.as_ref())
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
