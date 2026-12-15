//! inline_analyses — run a component's inline analyses (esm-spec §6.7).
//!
//! An analysis is a run, or a family of runs over a Cartesian parameter sweep,
//! plus plot specifications. This module enumerates the runs (§6.7.3), builds
//! each run's Problem through the inline-test runner's build
//! ([`crate::inline_tests`]), has the caller's [`ExternalSolve`] integrate it
//! onto the output grid, reads the plotted variables back through the same
//! readout the assertions use, and assembles the plot data of esm-spec
//! Appendix A. There is no built-in integrator: the solve is always the
//! caller's, which for the `esm` command line is EarthSciIntegrator.
//!
//! The result is data, not images: an [`AnalysisReport`] per analysis, whose
//! JSON serialization is the cross-binding contract.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use indexmap::IndexMap;
use serde::Serialize;

use crate::inline_test_checks::declared_shape;
use crate::inline_tests::{
    BuildKey, BuildView, Built, BuiltFields, ExternalRun, ExternalSolve, ExternalSolveError,
    ExternalSolveRequest, FieldSource, InlineTestOptions, Readout, RunInputs, ScalarSource,
    asserted_data_fields, asserted_field_name, build_for_run, names_shaped_parameter,
    observed_requests, parse_cell_name, read_target, time_index,
};
use crate::problem::{EsmProblem, Remake, remake};
use crate::provider::BuildProviderFactory;
use crate::simulate::{Solution, SolveOptions};
use crate::types::{EsmFile, IndexSet, InlineValue, ModelAnalysis, Plot, PlotValue, PlotY};

/// The number of points of an analysis's output grid (esm-spec §6.7.4).
const GRID_POINTS: usize = 101;

/// What [`run_inline_analyses`] runs, and how.
#[derive(Clone, Default)]
pub struct InlineAnalysisOptions {
    /// Run only the analyses of this component (`None` runs every one).
    pub model_name: Option<String>,
    /// Run only the analysis with this `id`.
    pub analysis: Option<String>,
    /// Solver options, handed to the solve in [`ExternalSolveRequest::opts`].
    /// Unset tolerances fall back to the document's solver settings, and
    /// `saveat` is replaced by the output grid.
    pub solve: SolveOptions,
    /// Directory the `ref`s of an analysis's `operator_imports` resolve
    /// against; `None` uses the working directory.
    pub base_dir: Option<PathBuf>,
    /// The compiler each run's Problem is built with
    /// ([`InlineTestOptions::compiler`]).
    pub compiler: Option<crate::problem::Compiler>,
    /// Builds the document's data providers
    /// ([`InlineTestOptions::providers`]).
    pub providers: Option<std::sync::Arc<BuildProviderFactory<'static>>>,
}

impl std::fmt::Debug for InlineAnalysisOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineAnalysisOptions")
            .field("model_name", &self.model_name)
            .field("analysis", &self.analysis)
            .field("solve", &self.solve)
            .field("base_dir", &self.base_dir)
            .field("compiler", &self.compiler)
            .field("providers", &self.providers.as_ref().map(|_| "<factory>"))
            .finish()
    }
}

/// The outcome of one analysis: its result, or why it has none.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AnalysisReport {
    /// The analysis ran (some of its runs may have failed: see
    /// [`AnalysisResult::failures`]).
    Result(AnalysisResult),
    /// The analysis as a whole failed.
    Error(AnalysisError),
}

/// An analysis that failed as a whole: an override key that names nothing, a
/// run the integrator refused, or the failed run of an analysis without a
/// sweep (esm-spec §6.7, Appendix A).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisError {
    /// The component's name.
    pub component: String,
    /// The analysis's `id`.
    pub analysis: String,
    /// Why it failed.
    pub error: String,
}

/// The data an analysis produced (esm-spec Appendix A). Field names and order
/// are the contract; a number that does not exist is `None` (JSON `null`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisResult {
    /// The component's name.
    pub component: String,
    /// The analysis's `id`.
    pub analysis: String,
    /// The output grid: 101 times over `time_span`, both ends included.
    pub times: Vec<f64>,
    /// The sweep's dimensions, after ranges are expanded; `None` without one.
    pub sweep: Option<SweepAxes>,
    /// The runs, in sweep order (exactly one without a sweep).
    pub runs: Vec<AnalysisRun>,
    /// The positions in [`Self::runs`] of the runs that failed.
    pub failures: Vec<usize>,
    /// One entry per plot, in the analysis's order.
    pub plots: Vec<PlotResult>,
}

/// The dimensions of a parameter sweep.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SweepAxes {
    /// One per swept parameter, in declaration order.
    pub dimensions: Vec<SweepAxis>,
}

/// One swept parameter and its values.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SweepAxis {
    /// The parameter, as the sweep names it.
    pub parameter: String,
    /// Its values, in the order they are visited.
    pub values: Vec<f64>,
}

/// One run of an analysis.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnalysisRun {
    /// The run's position along each sweep dimension (empty without a
    /// sweep).
    pub index: Vec<usize>,
    /// The run's swept values, by parameter as the sweep names it.
    pub parameters: IndexMap<String, f64>,
    /// Whether the run succeeded.
    pub status: RunStatus,
    /// Why the run failed.
    pub error: Option<String>,
}

/// Whether a run succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// The run reached the end of its span.
    Success,
    /// The run failed; every number it would have supplied is `None`.
    Failed,
}

/// One plot's data.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlotResult {
    /// The plot's `id`.
    pub id: String,
    /// The plot's `type`.
    #[serde(rename = "type")]
    pub plot_type: String,
    /// Why the plot has no data.
    pub error: Option<String>,
    /// The data, by plot type; `None` exactly when [`Self::error`] is set.
    #[serde(flatten)]
    pub data: Option<PlotData>,
}

/// The data of a plot, by its type.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PlotData {
    /// A `line` or `scatter` plot.
    Series {
        /// One entry per declared series and run, series outermost (x a time
        /// or a model variable); or per declared series and combination of
        /// the other sweep dimensions (x a swept parameter).
        series: Vec<PlotSeriesData>,
    },
    /// A `heatmap` plot.
    Heatmap {
        /// The swept parameter along the columns.
        x: HeatmapAxis,
        /// The swept parameter along the rows.
        y: HeatmapAxis,
        /// The reduced variable.
        value: HeatmapValue,
        /// `z[j][i]`: the run at row `j` of `y` and column `i` of `x`.
        z: Vec<Vec<Option<f64>>>,
    },
    /// A `field_slice` plot.
    FieldSlice {
        /// The time the field is read at.
        at_time: f64,
        /// Each pinned dimension's coordinate, snapped to a cell center.
        pinned_coords: IndexMap<String, f64>,
        /// One entry per run.
        slices: Vec<FieldSlice>,
    },
    /// A `field_snapshot` plot.
    FieldSnapshot {
        /// The time the field is read at.
        at_time: f64,
        /// Each pinned dimension's coordinate, snapped to a cell center.
        pinned_coords: IndexMap<String, f64>,
        /// One entry per run.
        snapshots: Vec<FieldSnapshot>,
    },
}

/// One series of a `line` or `scatter` plot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlotSeriesData {
    /// The series' name.
    pub name: String,
    /// The plotted variable.
    pub variable: String,
    /// The sweep values the series is for.
    pub parameters: IndexMap<String, f64>,
    /// The x values.
    pub x: Vec<Option<f64>>,
    /// The y values.
    pub y: Vec<Option<f64>>,
}

/// A heatmap axis: a swept parameter and its values.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatmapAxis {
    /// The parameter, as the plot names it.
    pub variable: String,
    /// The sweep's values of it.
    pub values: Vec<f64>,
}

/// A heatmap's color channel, after the default reduction is applied.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeatmapValue {
    /// The variable.
    pub variable: String,
    /// The time reduction, when the value is not read at one time.
    pub reduce: Option<String>,
    /// The time the value is read at.
    pub at_time: Option<f64>,
}

/// One run's slice of a `field_slice` plot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldSlice {
    /// The run's sweep values.
    pub parameters: IndexMap<String, f64>,
    /// The cell centers along the plotted dimension.
    pub x: Vec<f64>,
    /// The field at each.
    pub y: Vec<Option<f64>>,
}

/// One run's snapshot of a `field_snapshot` plot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldSnapshot {
    /// The run's sweep values.
    pub parameters: IndexMap<String, f64>,
    /// The cell centers along the `x` dimension.
    pub x: Vec<f64>,
    /// The cell centers along the `y` dimension.
    pub y: Vec<f64>,
    /// `z[j][i]`: the field at row `j` of `y` and column `i` of `x`.
    pub z: Vec<Vec<Option<f64>>>,
}

/// Run the inline analyses (esm-spec §6.7) of `file`, each run integrated by
/// `solve`.
///
/// Components run in document order, models before reaction systems, and
/// each component's analyses in array order. One analysis failing does not
/// stop the others: it is an [`AnalysisReport::Error`].
///
/// Each run is built through the inline-test runner's build — `parameters`,
/// the run's sweep values and `initial_state` bound into the Problem and
/// `operator_imports` into a derived document — and handed to `solve` with
/// `saveat` set to the output grid (an [`ExternalSolveRequest`] whose
/// [`ExternalSolveRequest::run`] is [`ExternalRun::Analysis`]). Override keys
/// resolve by esm-spec §6.6.2, against the flattened document.
pub fn run_inline_analyses(
    file: &EsmFile,
    solve: &ExternalSolve,
    opts: &InlineAnalysisOptions,
) -> Vec<AnalysisReport> {
    let models = file
        .models
        .iter()
        .flatten()
        .map(|(name, m)| (name, m.analyses.as_ref()));
    let systems = file
        .reaction_systems
        .iter()
        .flatten()
        .map(|(name, r)| (name, r.analyses.as_ref()));
    let mut out = Vec::new();
    for (component, analyses) in models.chain(systems) {
        if opts.model_name.as_ref().is_some_and(|c| c != component) {
            continue;
        }
        for analysis in analyses.into_iter().flatten() {
            if opts.analysis.as_ref().is_some_and(|id| *id != analysis.id) {
                continue;
            }
            out.push(match run_analysis(file, component, analysis, solve, opts) {
                Ok(result) => AnalysisReport::Result(result),
                Err(error) => AnalysisReport::Error(AnalysisError {
                    component: component.clone(),
                    analysis: analysis.id.clone(),
                    error,
                }),
            });
        }
    }
    out
}

/// The output grid over `[start, end]` (esm-spec Appendix A):
/// `start + i·(end − start)/100` for `i` in `0..=100`, multiplied before it is
/// divided, with the last point `end` itself.
fn output_grid(start: f64, end: f64) -> Vec<f64> {
    let last = GRID_POINTS - 1;
    (0..GRID_POINTS)
        .map(|i| {
            if i == last {
                end
            } else {
                start + (i as f64) * (end - start) / (last as f64)
            }
        })
        .collect()
}

/// A parameter sweep, enumerated (esm-spec §6.7.3).
struct Sweep {
    /// `(parameter as written, values)` per dimension.
    dims: Vec<(String, Vec<f64>)>,
    /// Each run's index along every dimension, row-major (the last dimension
    /// fastest).
    runs: Vec<Vec<usize>>,
}

impl Sweep {
    fn of(analysis: &ModelAnalysis) -> Result<Option<Sweep>, String> {
        let Some(sweep) = &analysis.parameter_sweep else {
            return Ok(None);
        };
        if sweep.sweep_type != "cartesian" {
            return Err(format!(
                "parameter_sweep type {:?} is not supported: sweeps are cartesian (esm-spec §6.7.3)",
                sweep.sweep_type
            ));
        }
        if sweep.dimensions.is_empty() {
            return Err("parameter_sweep has no dimensions".into());
        }
        let mut dims = Vec::with_capacity(sweep.dimensions.len());
        for d in &sweep.dimensions {
            let values = match (&d.values, &d.range) {
                (Some(v), None) if !v.is_empty() => v.clone(),
                (None, Some(r)) => range_values(r).map_err(|e| format!("{}: {e}", d.parameter))?,
                _ => {
                    return Err(format!(
                        "sweep dimension {} must give exactly one of a non-empty `values` or a \
                         `range` (esm-spec §6.7.3)",
                        d.parameter
                    ));
                }
            };
            dims.push((d.parameter.clone(), values));
        }
        let mut runs = vec![Vec::new()];
        for (_, values) in &dims {
            runs = runs
                .into_iter()
                .flat_map(|prefix| {
                    (0..values.len()).map(move |i| {
                        let mut idx = prefix.clone();
                        idx.push(i);
                        idx
                    })
                })
                .collect();
        }
        Ok(Some(Sweep { dims, runs }))
    }

    /// The swept values of the run at `index`, by parameter as written.
    fn parameters(&self, index: &[usize]) -> IndexMap<String, f64> {
        self.dims
            .iter()
            .zip(index)
            .map(|((name, values), &i)| (name.clone(), values[i]))
            .collect()
    }

    /// The position in the runs of the run at `index`.
    fn position(&self, index: &[usize]) -> usize {
        self.dims
            .iter()
            .zip(index)
            .fold(0, |acc, ((_, values), &i)| acc * values.len() + i)
    }
}

/// A sweep range's values (esm-spec §6.7.3): linear
/// `start + i·(stop − start)/(count − 1)`, log
/// `exp(log(start) + i·(log(stop) − log(start))/(count − 1))`, each
/// multiplied before it is divided.
fn range_values(r: &crate::types::SweepRange) -> Result<Vec<f64>, String> {
    if r.count < 2 {
        return Err(format!(
            "a range needs a count of at least 2, not {}",
            r.count
        ));
    }
    let n = (r.count - 1) as f64;
    match r.scale.as_deref().unwrap_or("linear") {
        "linear" => Ok((0..r.count)
            .map(|i| r.start + (i as f64) * (r.stop - r.start) / n)
            .collect()),
        "log" => {
            if !(r.start > 0.0 && r.stop > 0.0) {
                return Err("a log range needs a positive start and stop".into());
            }
            let (a, b) = (r.start.ln(), r.stop.ln());
            Ok((0..r.count)
                .map(|i| (a + (i as f64) * (b - a) / n).exp())
                .collect())
        }
        other => Err(format!(
            "range scale {other:?} is not one of \"linear\", \"log\""
        )),
    }
}

/// The flattened names an analysis's keys resolve against (esm-spec §6.6.2).
struct KeyNames {
    component: String,
    parameters: HashMap<String, usize>,
    states: HashMap<String, usize>,
    namespaces: std::collections::HashSet<String>,
    renames: HashMap<String, String>,
}

impl KeyNames {
    fn of(file: &EsmFile, component: &str) -> Result<KeyNames, String> {
        let flat = crate::flatten::flatten(file).map_err(|e| e.to_string())?;
        let index = |names: Vec<&String>| -> HashMap<String, usize> {
            names
                .into_iter()
                .enumerate()
                .map(|(i, n)| (n.clone(), i))
                .collect()
        };
        let parameters = index(flat.parameters.keys().collect());
        let states = index(flat.state_variables.keys().collect());
        let namespaces = crate::simulate::namespace_scope(
            parameters.keys().chain(states.keys()).map(String::as_str),
            flat.metadata.source_systems.iter().map(String::as_str),
        );
        Ok(KeyNames {
            component: component.to_string(),
            parameters,
            states,
            namespaces,
            renames: flat
                .metadata
                .merged_variable_renames
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        })
    }

    fn hit(&self, known: &HashMap<String, usize>, key: &str) -> crate::simulate::KeyHit {
        use crate::simulate::KeyHit;
        if known.contains_key(key) {
            return KeyHit::Exact(key.to_string());
        }
        let qualified = format!("{}.{key}", self.component);
        for spelling in [&qualified, key] {
            let target = self.renames.get(spelling).map_or(spelling, String::as_str);
            if known.contains_key(target) {
                return KeyHit::Alias(target.to_string());
            }
        }
        crate::simulate::resolve_key(known, &self.namespaces, key)
    }

    /// Resolve stems in component scope while keeping each authored key's
    /// priority. The whole field and each of its cells are separate targets.
    fn resolve<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k str>,
        states: bool,
    ) -> Result<Vec<(&'k str, String)>, String> {
        use crate::simulate::{KeyHit, OverrideKeyError};

        let known = if states {
            &self.states
        } else {
            &self.parameters
        };
        let key_error = |e| {
            if states {
                crate::simulate::ic_key_error(e).to_string()
            } else {
                crate::simulate::param_key_error(e).to_string()
            }
        };
        let mut claims = BTreeMap::<String, Vec<(&str, bool)>>::new();
        let mut keys: Vec<&str> = keys.into_iter().collect();
        keys.sort_unstable();
        for key in keys {
            let (stem, cell) = if states {
                parse_cell_name(key).map_or((key, None), |(n, i)| (n, Some(i)))
            } else {
                (key, None)
            };
            let (mut name, exact) = match self.hit(known, stem) {
                KeyHit::Exact(n) => (n, true),
                KeyHit::Alias(n) => (n, false),
                KeyHit::Ambiguous(candidates) => {
                    return Err(key_error(OverrideKeyError::Ambiguous {
                        key: key.to_string(),
                        candidates,
                    }));
                }
                KeyHit::Unknown => {
                    let what = if states { "state" } else { "parameter" };
                    return Err(format!(
                        "{key} names no {what} of component {} (esm-spec §6.6.2)",
                        self.component
                    ));
                }
            };
            if let Some(cell) = cell {
                let indices = cell
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                name.push_str(&format!("[{indices}]"));
            }
            claims
                .entry(name.clone())
                .or_default()
                .push((key, exact && key == name));
        }
        claims
            .into_iter()
            .map(|(name, keys)| {
                if let Some(&(key, _)) = keys
                    .iter()
                    .find(|(_, exact)| *exact)
                    .or_else(|| (keys.len() == 1).then(|| &keys[0]))
                {
                    Ok((key, name))
                } else {
                    Err(key_error(OverrideKeyError::Collision {
                        name,
                        keys: keys.into_iter().map(|(key, _)| key.to_string()).collect(),
                    }))
                }
            })
            .collect()
    }

    /// The parameter a plot variable designates, if it designates exactly one.
    fn parameter(&self, name: &str) -> Option<String> {
        match self.hit(&self.parameters, name) {
            crate::simulate::KeyHit::Exact(n) | crate::simulate::KeyHit::Alias(n) => Some(n),
            _ => None,
        }
    }
}

/// An analysis's `initial_state`: a flat map of numbers, or the esm-spec
/// §11.4 `{type: "per_variable", values}` form.
fn initial_state(analysis: &ModelAnalysis) -> Result<HashMap<String, InlineValue>, String> {
    let Some(raw) = &analysis.initial_state else {
        return Ok(HashMap::new());
    };
    let map = match raw.get("type").and_then(serde_json::Value::as_str) {
        Some("per_variable") => raw.get("values").cloned().unwrap_or_default(),
        Some(other) => {
            return Err(format!(
                "initial_state of type {other:?} is not supported by the analysis runner; \
                 declare a field's initial value with an `ic` equation (esm-spec §11.4)"
            ));
        }
        None => raw.clone(),
    };
    serde_json::from_value(map).map_err(|e| format!("initial_state: {e}"))
}

/// What a plot axis or series names.
#[derive(Clone)]
enum Var {
    /// The independent variable.
    Time,
    /// The sweep dimension at this position.
    Swept(usize, String),
    /// A parameter that is not swept, by flattened name; read from the build.
    Parameter(String, String),
    /// A model variable, as written.
    Model(String),
}

impl Var {
    /// The name a readout reads, if any.
    fn read_name(&self) -> Option<&str> {
        match self {
            Var::Model(name) | Var::Parameter(_, name) | Var::Swept(_, name) => Some(name),
            _ => None,
        }
    }
}

/// How a scalar is taken from a trajectory (esm-spec §6.7.4).
#[derive(Clone, Copy)]
enum Reduce {
    Final,
    Max,
    Min,
    Mean,
    Integral,
    AtTime(f64),
}

impl Reduce {
    /// The reduction `value` asks for: `at_time` when given, else `reduce`,
    /// else `final`.
    fn of(value: &PlotValue, span: (f64, f64)) -> Result<Reduce, String> {
        if let Some(t) = value.at_time {
            check_in_span(t, span)?;
            return Ok(Reduce::AtTime(t));
        }
        Ok(match value.reduce.as_deref().unwrap_or("final") {
            "final" => Reduce::Final,
            "max" => Reduce::Max,
            "min" => Reduce::Min,
            "mean" => Reduce::Mean,
            "integral" => Reduce::Integral,
            other => {
                return Err(format!(
                    "reduce {other:?} is not one of max, min, mean, integral, final"
                ));
            }
        })
    }

    fn apply(self, times: &[f64], values: &[f64]) -> f64 {
        let n = values.len();
        let integral = || {
            (0..n.saturating_sub(1))
                .map(|i| (times[i + 1] - times[i]) * (values[i] + values[i + 1]) / 2.0)
                .sum::<f64>()
        };
        let extreme = |pick: fn(f64, f64) -> bool| {
            values.iter().copied().reduce(|a, b| {
                if a.is_nan() || b.is_nan() {
                    f64::NAN
                } else if pick(b, a) {
                    b
                } else {
                    a
                }
            })
        };
        match self {
            Reduce::Final => values[n - 1],
            Reduce::Max => extreme(|b, a| b > a).unwrap_or(f64::NAN),
            Reduce::Min => extreme(|b, a| b < a).unwrap_or(f64::NAN),
            Reduce::Integral => integral(),
            Reduce::Mean => integral() / (times[n - 1] - times[0]),
            Reduce::AtTime(t) => interpolate(times, values, t),
        }
    }
}

/// `t` must lie in the analysis's `time_span` (esm-spec §6.7.4).
fn check_in_span(t: f64, (start, end): (f64, f64)) -> Result<(), String> {
    if t >= start && t <= end {
        Ok(())
    } else {
        Err(format!(
            "at_time {t} is outside the time_span [{start}, {end}]"
        ))
    }
}

/// The bracketing grid samples of `t` and the weight of the later one:
/// `(j, w)` with `t = times[j] + w·(times[j+1] − times[j])`; `w` is 0 at a
/// sample.
fn bracket(times: &[f64], t: f64) -> (usize, f64) {
    if let Some(k) = times.iter().position(|&x| x == t) {
        return (k, 0.0);
    }
    let j = times
        .iter()
        .rposition(|&x| x < t)
        .unwrap_or(0)
        .min(times.len().saturating_sub(2));
    (j, (t - times[j]) / (times[j + 1] - times[j]))
}

/// Linear interpolation on the grid (esm-spec §6.7.4):
/// `v[j] + w·(v[j+1] − v[j])` between the bracketing samples `j`, `j+1`.
fn interpolate(times: &[f64], values: &[f64], t: f64) -> f64 {
    match bracket(times, t) {
        (j, 0.0) => values[j],
        (j, w) => values[j] + w * (values[j + 1] - values[j]),
    }
}

/// A finite number, else `None`: JSON has no NaN or infinity.
fn finite(x: f64) -> Option<f64> {
    x.is_finite().then_some(x)
}

/// What one successful run gives the plots to read.
struct RunView<'a> {
    readout: Readout<'a>,
    /// The trajectory's sample for each grid time.
    samples: Vec<usize>,
    times: &'a [f64],
    swept: &'a [f64],
}

impl RunView<'_> {
    /// `var`'s value at each grid time.
    fn series(&self, var: &Var) -> Result<Vec<f64>, String> {
        let n = self.times.len();
        match var {
            Var::Time => Ok(self.times.to_vec()),
            Var::Swept(d, _) => Ok(vec![self.swept[*d]; n]),
            Var::Parameter(flat, name) => match self.readout.insp.params.get(flat) {
                Some(&v) => Ok(vec![v; n]),
                None => self.model_series(name),
            },
            Var::Model(name) => self.model_series(name),
        }
    }

    fn model_series(&self, name: &str) -> Result<Vec<f64>, String> {
        let target = self.readout.target(name);
        let source: ScalarSource = self.readout.scalar(&target, name)?;
        Ok(self
            .samples
            .iter()
            .map(|&ti| source.at(self.readout.sol, ti))
            .collect())
    }

    /// The field `name` at time `t` (each cell interpolated in time), by
    /// 1-based cell.
    fn field(&self, name: &str, t: f64) -> Result<HashMap<Vec<i64>, f64>, String> {
        let target = self.readout.target(name);
        let source: FieldSource = self.readout.field(&target, name)?;
        let sol = self.readout.sol;
        let (j, w) = bracket(self.times, t);
        let lo = source.at(sol, self.samples[j]);
        let values: Vec<f64> = if w == 0.0 {
            lo
        } else {
            let hi = source.at(sol, self.samples[j + 1]);
            lo.iter().zip(&hi).map(|(a, b)| a + w * (b - a)).collect()
        };
        Ok(source.cells.into_iter().zip(values).collect())
    }
}

/// One plot, as its runs are read.
enum PlotAcc {
    /// The plot has no data, for this reason.
    Error(String),
    /// A line or scatter plot over time or a model variable (one series per
    /// declared series and run).
    Series {
        x: Var,
        series: Vec<(String, String, Var)>,
        /// `[series][run]`.
        data: Vec<Vec<PlotSeriesData>>,
    },
    /// A line or scatter plot over a swept parameter.
    OverSweep {
        dim: usize,
        series: Vec<(String, String, Var)>,
        /// `[series][run]`: the y variable's final value.
        finals: Vec<Vec<Option<f64>>>,
    },
    Heatmap {
        x: (String, usize),
        y: (String, usize),
        value: Var,
        reduce: Reduce,
        spec: HeatmapValue,
        /// By run.
        cells: Vec<Option<f64>>,
    },
    Field(Box<FieldPlot>),
}

/// A field plot's static part and its per-run data.
struct FieldPlot {
    snapshot: bool,
    variable: String,
    at_time: f64,
    /// The plotted dimensions' cell centers: `x`, and `y` for a snapshot.
    axes: Vec<Vec<f64>>,
    /// For each dimension of the field, in its shape order: the plotted
    /// axis it is, or the pinned 1-based cell.
    layout: Vec<Axis>,
    pinned: IndexMap<String, f64>,
    slices: Vec<FieldSlice>,
    snapshots: Vec<FieldSnapshot>,
}

#[derive(Clone, Copy)]
enum Axis {
    Plotted(usize),
    Pinned(i64),
}

/// The plot types esm-spec §6.7.4 defines.
const PLOT_TYPES: [&str; 5] = [
    "line",
    "scatter",
    "heatmap",
    "field_slice",
    "field_snapshot",
];

/// What the plots of one analysis are set up against.
struct PlotContext<'a> {
    file: &'a EsmFile,
    component: &'a str,
    names: &'a KeyNames,
    sweep: Option<&'a Sweep>,
    /// Flattened name of each sweep dimension's parameter.
    swept: &'a [String],
    span: (f64, f64),
    view: &'a BuildView<'a>,
    index_sets: &'a HashMap<String, IndexSet>,
}

impl PlotContext<'_> {
    fn var(&self, name: &str) -> Result<Var, String> {
        if name == crate::dependency::TIME {
            return Ok(Var::Time);
        }
        let target = read_target(self.view, self.component, name);
        let (stem, element) = parse_cell_name(&target.variable)
            .map_or((target.variable.as_str(), None), |(stem, cell)| {
                (stem, Some(cell))
            });
        let shape = self.view.effective(&target.owner, stem);
        if let Some(flat) = self.names.parameter(name) {
            return match self.swept.iter().position(|s| *s == flat) {
                Some(d) => Ok(Var::Swept(d, name.to_string())),
                None if shape.is_some() => {
                    Err(format!("plot variable '{name}' needs a cell index"))
                }
                None => Ok(Var::Parameter(flat, name.to_string())),
            };
        }
        if declared_shape(self.file, &target.owner, stem).is_none() {
            return Err(format!("plot variable '{name}' is unresolved"));
        }
        match (shape, element) {
            (Some(dims), Some(cell))
                if dims.len() == cell.len()
                    && dims.iter().zip(&cell).all(|(dim, &index)| {
                        index > 0
                            && self
                                .index_sets
                                .get(dim)
                                .and_then(|set| set.size)
                                .is_none_or(|size| index <= size)
                    }) => {}
            (None, None) => {}
            _ => {
                return Err(format!(
                    "plot variable '{name}' does not name a scalar or field cell"
                ));
            }
        }
        Ok(Var::Model(name.to_string()))
    }

    /// The declared series of a line or scatter plot: a non-empty `series` wins,
    /// else the `y` array, else `y` alone; each named by its `name`, or its
    /// axis's `label`, else its variable (esm-spec §6.7.4).
    fn series(&self, plot: &Plot) -> Result<Vec<(String, String, Var)>, String> {
        let entries: Vec<(String, String)> = match (&plot.series, &plot.y) {
            (Some(series), _) if !series.is_empty() => series
                .iter()
                .map(|s| (s.name.clone(), s.variable.clone()))
                .collect(),
            (_, PlotY::Axes(axes)) => axes
                .iter()
                .map(|a| {
                    (
                        a.label.clone().unwrap_or_else(|| a.variable.clone()),
                        a.variable.clone(),
                    )
                })
                .collect(),
            (_, PlotY::Axis(a)) => vec![(
                a.label.clone().unwrap_or_else(|| a.variable.clone()),
                a.variable.clone(),
            )],
        };
        entries
            .into_iter()
            .map(|(name, variable)| {
                let var = self.var(&variable)?;
                Ok((name, variable, var))
            })
            .collect()
    }

    fn setup(&self, plot: &Plot) -> PlotAcc {
        match self.try_setup(plot) {
            Ok(acc) => acc,
            Err(e) => PlotAcc::Error(e),
        }
    }

    fn try_setup(&self, plot: &Plot) -> Result<PlotAcc, String> {
        match plot.plot_type.as_str() {
            "line" | "scatter" => {
                let series = self.series(plot)?;
                let n = series.len();
                Ok(match self.var(&plot.x.variable)? {
                    Var::Swept(dim, _) => PlotAcc::OverSweep {
                        dim,
                        series,
                        finals: vec![Vec::new(); n],
                    },
                    x => PlotAcc::Series {
                        x,
                        series,
                        data: vec![Vec::new(); n],
                    },
                })
            }
            "heatmap" => self.heatmap(plot),
            "field_slice" | "field_snapshot" => Ok(PlotAcc::Field(Box::new(self.field(plot)?))),
            other => Err(format!(
                "plot type {other:?} is not one of {}",
                PLOT_TYPES.join(", ")
            )),
        }
    }

    /// esm-spec §6.7.4: a heatmap's `x` and `y` are the sweep's two
    /// dimensions, exactly.
    fn heatmap(&self, plot: &Plot) -> Result<PlotAcc, String> {
        let sweep = self
            .sweep
            .ok_or("a heatmap needs a parameter sweep (esm-spec §6.7.4)")?;
        let PlotY::Axis(y) = &plot.y else {
            return Err("a heatmap's `y` is a single axis".into());
        };
        let value = plot
            .value
            .as_ref()
            .ok_or("a heatmap needs a `value` (esm-spec §6.7.4)")?;
        let swept = |name: &str| match self.var(name)? {
            Var::Swept(d, _) => Ok(d),
            _ => Err(format!(
                "heatmap axis {name} is not a swept parameter (esm-spec §6.7.4)"
            )),
        };
        let (dx, dy) = (swept(&plot.x.variable)?, swept(&y.variable)?);
        if dx == dy || sweep.dims.len() != 2 {
            return Err(format!(
                "a heatmap's x and y must be the sweep's two dimensions, and this sweep has {} \
                 (esm-spec §6.7.4)",
                sweep.dims.len()
            ));
        }
        let reduce = Reduce::of(value, self.span)?;
        let spec = HeatmapValue {
            variable: value.variable.clone(),
            reduce: match reduce {
                Reduce::AtTime(_) => None,
                _ => Some(value.reduce.clone().unwrap_or_else(|| "final".into())),
            },
            at_time: value.at_time,
        };
        Ok(PlotAcc::Heatmap {
            x: (plot.x.variable.clone(), dx),
            y: (y.variable.clone(), dy),
            value: self.var(&value.variable)?,
            reduce,
            spec,
            cells: Vec::new(),
        })
    }

    /// esm-spec §6.7.4: a field plot's axes are dimensions of the field, and
    /// every other dimension is pinned, at the cell center nearest its
    /// coordinate.
    fn field(&self, plot: &Plot) -> Result<FieldPlot, String> {
        let snapshot = plot.plot_type == "field_snapshot";
        let at_time = plot
            .at_time
            .ok_or("a field plot needs an `at_time` (esm-spec §6.7.4)")?;
        check_in_span(at_time, self.span)?;
        let PlotY::Axis(y) = &plot.y else {
            return Err("a field plot's `y` is a single axis".into());
        };
        let (variable, plotted): (String, Vec<&str>) = if snapshot {
            let value = plot
                .value
                .as_ref()
                .ok_or("a field_snapshot needs a `value` (esm-spec §6.7.4)")?;
            (value.variable.clone(), vec![&plot.x.variable, &y.variable])
        } else {
            (y.variable.clone(), vec![&plot.x.variable])
        };
        let target = read_target(self.view, self.component, &variable);
        let dims = self
            .view
            .effective(&target.owner, &target.variable)
            .ok_or_else(|| format!("'{variable}' is not a spatial field"))?;
        for d in &plotted {
            if !dims.iter().any(|x| x == d) {
                return Err(format!(
                    "'{d}' is not a dimension of '{variable}' (its dimensions: {})",
                    dims.join(", ")
                ));
            }
        }
        if plotted.len() == 2 && plotted[0] == plotted[1] {
            return Err("a field_snapshot's x and y must be two dimensions".into());
        }
        let pins = plot.pinned_coords.clone().unwrap_or_default();
        for k in pins.keys() {
            if !dims.contains(k) || plotted.contains(&k.as_str()) {
                return Err(format!(
                    "pinned_coords names {k}, which is not a dimension of '{variable}' the plot \
                     leaves unplotted"
                ));
            }
        }
        let mut layout = Vec::with_capacity(dims.len());
        let mut pinned = IndexMap::new();
        for d in &dims {
            if let Some(p) = plotted.iter().position(|x| x == d) {
                layout.push(Axis::Plotted(p));
                continue;
            }
            let at = pins.get(d).ok_or_else(|| {
                format!("dimension {d} of '{variable}' must be pinned in pinned_coords")
            })?;
            let (cell, center) = snap(&centers(self.file, self.index_sets, d)?, *at)
                .map_err(|e| format!("pinned_coords {d}: {e}"))?;
            layout.push(Axis::Pinned(cell));
            pinned.insert(d.clone(), center);
        }
        let axes = plotted
            .iter()
            .map(|d| centers(self.file, self.index_sets, d).map(|c| c.values))
            .collect::<Result<_, _>>()?;
        Ok(FieldPlot {
            snapshot,
            variable,
            at_time,
            axes,
            layout,
            pinned,
            slices: Vec::new(),
            snapshots: Vec::new(),
        })
    }
}

/// A dimension's cell centers and the half-widths of its end cells.
struct Centers {
    values: Vec<f64>,
    half: (f64, f64),
}

/// The cell centers of the interval index set `dim` (esm-spec §6.7.4): the
/// `values` of the `coordinates` entry named after it, else the 1-based cell
/// positions `1..=size`. The extent reaches half a cell past each end center:
/// half the gap to its neighbour, or 0.5 for a single cell.
fn centers(
    file: &EsmFile,
    index_sets: &HashMap<String, IndexSet>,
    dim: &str,
) -> Result<Centers, String> {
    let size = index_sets
        .get(dim)
        .filter(|s| s.kind == "interval")
        .and_then(|s| s.size)
        .and_then(|s| usize::try_from(s).ok())
        .ok_or_else(|| format!("dimension {dim} is not an interval index set with a size"))?;
    let declared = file
        .coordinates
        .as_ref()
        .and_then(|c| c.get(dim))
        .and_then(|c| c.values.clone());
    match declared {
        Some(values) => {
            if values.len() != size {
                return Err(format!(
                    "coordinates {dim} has {} values for {size} cells",
                    values.len()
                ));
            }
            let half = if size >= 2 {
                (
                    (values[1] - values[0]).abs() / 2.0,
                    (values[size - 1] - values[size - 2]).abs() / 2.0,
                )
            } else {
                // A single cell has no neighbour to take a width from: it
                // spans half a cell either side, as positions do.
                (0.5, 0.5)
            };
            Ok(Centers { values, half })
        }
        None => Ok(Centers {
            values: (1..=size).map(|i| i as f64).collect(),
            half: (0.5, 0.5),
        }),
    }
}

/// The 1-based cell whose center is nearest `at` (an exact tie goes to the
/// lower index) and that center; `at` must lie within the cells' extent.
fn snap(c: &Centers, at: f64) -> Result<(i64, f64), String> {
    let v = &c.values;
    let (first, last) = (v[0], v[v.len() - 1]);
    let (lo, hi) = if first <= last {
        (first - c.half.0, last + c.half.1)
    } else {
        (last - c.half.1, first + c.half.0)
    };
    if !(at >= lo && at <= hi) {
        return Err(format!("{at} is outside the extent [{lo}, {hi}]"));
    }
    let mut best = 0;
    for (i, x) in v.iter().enumerate() {
        if (x - at).abs() < (v[best] - at).abs() {
            best = i;
        }
    }
    Ok((best as i64 + 1, v[best]))
}

impl PlotAcc {
    /// Read run `run` (with sweep values `parameters`): `view` for a run that
    /// succeeded, `None` for one that failed.
    fn add(&mut self, run: usize, parameters: &IndexMap<String, f64>, view: Option<&RunView<'_>>) {
        if let Err(e) = self.try_add(run, parameters, view) {
            *self = PlotAcc::Error(e);
        }
    }

    fn try_add(
        &mut self,
        _run: usize,
        parameters: &IndexMap<String, f64>,
        view: Option<&RunView<'_>>,
    ) -> Result<(), String> {
        match self {
            PlotAcc::Error(_) => {}
            PlotAcc::Series { x, series, data } => {
                let xs = view.map(|v| v.series(x)).transpose()?;
                for ((name, variable, var), runs) in series.iter().zip(data.iter_mut()) {
                    let (xv, yv) = match (view, &xs) {
                        (Some(v), Some(xs)) => (
                            xs.iter().copied().map(finite).collect(),
                            v.series(var)?.into_iter().map(finite).collect(),
                        ),
                        _ => (vec![None; GRID_POINTS], vec![None; GRID_POINTS]),
                    };
                    runs.push(PlotSeriesData {
                        name: name.clone(),
                        variable: variable.clone(),
                        parameters: parameters.clone(),
                        x: xv,
                        y: yv,
                    });
                }
            }
            PlotAcc::OverSweep { series, finals, .. } => {
                for ((_, _, var), runs) in series.iter().zip(finals.iter_mut()) {
                    let y = match view {
                        Some(v) => v.series(var)?.last().copied().and_then(finite),
                        None => None,
                    };
                    runs.push(y);
                }
            }
            PlotAcc::Heatmap {
                value,
                reduce,
                cells,
                ..
            } => {
                let z = match view {
                    Some(v) => finite(reduce.apply(v.times, &v.series(value)?)),
                    None => None,
                };
                cells.push(z);
            }
            PlotAcc::Field(f) => f.add(parameters, view)?,
        }
        Ok(())
    }

    fn finish(self, plot: &Plot, sweep: Option<&Sweep>) -> PlotResult {
        let result = |data: Result<PlotData, String>| match data {
            Ok(d) => PlotResult {
                id: plot.id.clone(),
                plot_type: plot.plot_type.clone(),
                error: None,
                data: Some(d),
            },
            Err(e) => PlotResult {
                id: plot.id.clone(),
                plot_type: plot.plot_type.clone(),
                error: Some(e),
                data: None,
            },
        };
        result(match self {
            PlotAcc::Error(e) => Err(e),
            PlotAcc::Series { data, .. } => Ok(PlotData::Series {
                series: data.into_iter().flatten().collect(),
            }),
            PlotAcc::OverSweep {
                dim,
                series,
                finals,
            } => {
                let sweep = sweep.expect("a swept x has a sweep");
                let others: Vec<usize> = (0..sweep.dims.len()).filter(|d| *d != dim).collect();
                // The combinations of the other dimensions, last fastest.
                let combos: Vec<&Vec<usize>> =
                    sweep.runs.iter().filter(|idx| idx[dim] == 0).collect();
                let xs = &sweep.dims[dim].1;
                let mut out = Vec::new();
                for ((name, variable, _), finals) in series.iter().zip(&finals) {
                    for combo in &combos {
                        let parameters = others
                            .iter()
                            .map(|&d| (sweep.dims[d].0.clone(), sweep.dims[d].1[combo[d]]))
                            .collect();
                        let y = (0..xs.len())
                            .map(|k| {
                                let mut idx = (*combo).clone();
                                idx[dim] = k;
                                finals[sweep.position(&idx)]
                            })
                            .collect();
                        out.push(PlotSeriesData {
                            name: name.clone(),
                            variable: variable.clone(),
                            parameters,
                            x: xs.iter().copied().map(finite).collect(),
                            y,
                        });
                    }
                }
                Ok(PlotData::Series { series: out })
            }
            PlotAcc::Heatmap {
                x, y, spec, cells, ..
            } => {
                let sweep = sweep.expect("a heatmap has a sweep");
                let (xs, ys) = (&sweep.dims[x.1].1, &sweep.dims[y.1].1);
                let z = (0..ys.len())
                    .map(|j| {
                        (0..xs.len())
                            .map(|i| {
                                let mut idx = vec![0; 2];
                                idx[x.1] = i;
                                idx[y.1] = j;
                                cells[sweep.position(&idx)]
                            })
                            .collect()
                    })
                    .collect();
                Ok(PlotData::Heatmap {
                    x: HeatmapAxis {
                        variable: x.0,
                        values: xs.clone(),
                    },
                    y: HeatmapAxis {
                        variable: y.0,
                        values: ys.clone(),
                    },
                    value: spec,
                    z,
                })
            }
            PlotAcc::Field(f) => Ok(if f.snapshot {
                PlotData::FieldSnapshot {
                    at_time: f.at_time,
                    pinned_coords: f.pinned,
                    snapshots: f.snapshots,
                }
            } else {
                PlotData::FieldSlice {
                    at_time: f.at_time,
                    pinned_coords: f.pinned,
                    slices: f.slices,
                }
            }),
        })
    }
}

impl FieldPlot {
    fn add(
        &mut self,
        parameters: &IndexMap<String, f64>,
        view: Option<&RunView<'_>>,
    ) -> Result<(), String> {
        let field = view
            .map(|v| v.field(&self.variable, self.at_time))
            .transpose()?;
        // The value at the plotted cells `at` (1-based, one per plotted axis).
        let value = |at: &[i64]| -> Result<Option<f64>, String> {
            let Some(field) = &field else {
                return Ok(None);
            };
            let cell: Vec<i64> = self
                .layout
                .iter()
                .map(|a| match a {
                    Axis::Plotted(p) => at[*p],
                    Axis::Pinned(c) => *c,
                })
                .collect();
            field
                .get(&cell)
                .map(|&v| finite(v))
                .ok_or_else(|| format!("'{}' has no cell {cell:?}", self.variable))
        };
        let nx = self.axes[0].len() as i64;
        if self.snapshot {
            let ny = self.axes[1].len() as i64;
            let z = (1..=ny)
                .map(|j| (1..=nx).map(|i| value(&[i, j])).collect())
                .collect::<Result<_, _>>()?;
            self.snapshots.push(FieldSnapshot {
                parameters: parameters.clone(),
                x: self.axes[0].clone(),
                y: self.axes[1].clone(),
                z,
            });
        } else {
            let y = (1..=nx).map(|i| value(&[i])).collect::<Result<_, _>>()?;
            self.slices.push(FieldSlice {
                parameters: parameters.clone(),
                x: self.axes[0].clone(),
                y,
            });
        }
        Ok(())
    }
}

/// How one run ended, short of a solution.
enum RunFailure {
    /// A hole under a sweep; the error of the analysis without one.
    Failed(String),
    /// The error of the whole analysis.
    Refused(String),
}

impl From<ExternalSolveError> for RunFailure {
    fn from(e: ExternalSolveError) -> Self {
        match e {
            ExternalSolveError::Refused(m) => RunFailure::Refused(m),
            ExternalSolveError::Failed(m) => RunFailure::Failed(m),
        }
    }
}

/// Run one analysis.
fn run_analysis(
    file: &EsmFile,
    component: &str,
    analysis: &ModelAnalysis,
    solve: &ExternalSolve,
    opts: &InlineAnalysisOptions,
) -> Result<AnalysisResult, String> {
    let span = (analysis.time_span.start, analysis.time_span.end);
    if !(span.0.is_finite() && span.1.is_finite() && span.1 >= span.0) {
        return Err(format!(
            "time_span [{}, {}] is not an interval",
            span.0, span.1
        ));
    }
    let times = output_grid(span.0, span.1);
    let sweep = Sweep::of(analysis)?;
    let imports = &analysis.expression_template_imports;
    let base_dir = opts.base_dir.clone().unwrap_or_else(|| PathBuf::from("."));

    // esm-spec §6.6.2, which §6.7.2 extends to `parameters`, `initial_state`
    // and the swept parameters: each key designates one flattened name, or
    // the analysis is an error.
    let injected;
    let key_file = if imports.is_empty() {
        file
    } else {
        injected =
            crate::inline_tests::ephemeral_injected_file(file, None, component, imports, &base_dir)
                .map_err(|e| format!("per-run discretization injection failed: {e}"))?;
        &injected
    };
    let names = KeyNames::of(key_file, component)?;
    let mut base: HashMap<String, f64> = HashMap::new();
    if let Some(params) = &analysis.parameters {
        let resolved = names.resolve(params.keys().map(String::as_str), false)?;
        for (key, name) in resolved {
            base.insert(name, params[key]);
        }
    }
    let swept: Vec<String> = match &sweep {
        Some(s) => {
            let mut out: Vec<String> = Vec::new();
            for (key, _) in &s.dims {
                let (_, name) = names
                    .resolve([key.as_str()], false)?
                    .pop()
                    .expect("one key, resolved");
                if out.contains(&name) {
                    return Err(format!(
                        "two sweep dimensions name the parameter {name} (esm-spec §6.6.2)"
                    ));
                }
                out.push(name);
            }
            out
        }
        None => Vec::new(),
    };
    let ics_authored = initial_state(analysis)?;
    let ics: HashMap<String, InlineValue> = names
        .resolve(ics_authored.keys().map(String::as_str), true)?
        .into_iter()
        .map(|(key, name)| (name, ics_authored[key].clone()))
        .collect();

    let topts = InlineTestOptions {
        model_name: Some(component.to_string()),
        solve: opts.solve.clone(),
        base_dir: Some(base_dir),
        compiler: opts.compiler,
        providers: opts.providers.clone(),
        ..Default::default()
    };
    let index_sets: HashMap<String, IndexSet> = file
        .index_sets
        .clone()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let plots = analysis.plots.as_deref().unwrap_or_default();

    let runs: Vec<Vec<usize>> = match &sweep {
        Some(s) => s.runs.clone(),
        None => vec![Vec::new()],
    };
    // A run's parameter values: `parameters`, with its sweep values over them
    // (esm-spec §6.7.3).
    let run_params = |index: &[usize]| -> HashMap<String, InlineValue> {
        let mut p: HashMap<String, InlineValue> = base
            .iter()
            .map(|(k, v)| (k.clone(), InlineValue::Scalar(*v)))
            .collect();
        if let Some(s) = &sweep {
            for (d, &i) in index.iter().enumerate() {
                p.insert(swept[d].clone(), InlineValue::Scalar(s.dims[d].1[i]));
            }
        }
        p
    };
    let build = |p: &HashMap<String, InlineValue>| {
        let inputs = RunInputs {
            imports,
            parameter_overrides: Some(p),
            initial_conditions: Some(&ics),
            time_span: span,
            analysis: true,
        };
        let retain = plot_names(plots)
            .map(|n| asserted_field_name(&n).to_owned())
            .collect();
        build_for_run(
            BuildKey::of(&inputs),
            file,
            component,
            &inputs,
            retain,
            &topts,
        )
    };

    // The first run's build serves every run whose swept values a `remake`
    // can bind (esm-spec §2.5.5); a run it cannot is built for itself.
    let first_params = run_params(&runs[0]);
    let first = build(&first_params);
    if let Built::TestError(msg) = &first.built {
        return Err(msg.clone());
    }
    let first_file: &EsmFile = first.ephemeral.as_ref().unwrap_or(file);
    let first_prob = match &first.built {
        Built::Problem(p) => Some(&**p),
        _ => None,
    };
    let view = BuildView::new(first_file, first_prob);
    let ctx = PlotContext {
        file: first_file,
        component,
        names: &names,
        sweep: sweep.as_ref(),
        swept: &swept,
        span,
        view: &view,
        index_sets: first.index_sets.as_ref().unwrap_or(&index_sets),
    };
    let mut accs: Vec<PlotAcc> = plots.iter().map(|p| ctx.setup(p)).collect();
    let reads: Vec<(String, bool)> = accs.iter().flat_map(plot_reads).collect();
    let mut run_opts = opts.solve.clone();
    if let Some(solver) = &file.solver {
        run_opts.reltol = run_opts.reltol.or(solver.reltol);
        run_opts.abstol = run_opts.abstol.or(solver.abstol);
    }
    let needs_parameter_samples = !run_opts.output_observed.is_empty()
        || reads.iter().any(|(name, _)| {
            let target = read_target(&view, component, name);
            let stem = asserted_field_name(&target.variable);
            let qualified = format!("{}.{stem}", target.owner);
            !names
                .states
                .contains_key(names.renames.get(&qualified).unwrap_or(&qualified))
        });
    let mut saveat = times.clone();
    saveat.dedup();
    run_opts.saveat = Some(saveat);
    for name in observed_requests(component, reads.iter().cloned(), &view) {
        if !run_opts.output_observed.contains(&name) {
            run_opts.output_observed.push(name);
        }
    }
    let targets: Vec<String> = plot_names(plots).collect();
    let shaped_sweep = swept.iter().any(|n| names_shaped_parameter(first_file, n));

    let mut run_records = Vec::with_capacity(runs.len());
    let mut failures = Vec::new();
    for (r, index) in runs.iter().enumerate() {
        let parameters = sweep
            .as_ref()
            .map(|s| s.parameters(index))
            .unwrap_or_default();
        let p = run_params(index);
        let own;
        let remade;
        let (run_file, run_sets, prob): (
            &EsmFile,
            &HashMap<String, IndexSet>,
            Result<&EsmProblem, String>,
        ) = match (&first.built, r) {
            (Built::Problem(prob), 0) => (first_file, ctx.index_sets, Ok(&**prob)),
            (Built::Problem(prob), _) if !shaped_sweep => {
                let changes = Remake {
                    p: swept
                        .iter()
                        .zip(index)
                        .zip(&sweep.as_ref().expect("a later run has a sweep").dims)
                        .map(|((name, &i), (_, values))| (name.clone(), values[i]))
                        .collect(),
                    ..Default::default()
                };
                match remake(prob, &changes) {
                    Ok(p) => {
                        remade = p;
                        (first_file, ctx.index_sets, Ok(&remade))
                    }
                    Err(_) => {
                        own = build(&p);
                        built_parts(&own, file, &index_sets)
                    }
                }
            }
            (Built::BuildFailed(_), 0) => built_parts(&first, file, &index_sets),
            _ => {
                own = build(&p);
                built_parts(&own, file, &index_sets)
            }
        };
        let outcome: Result<(Solution, crate::simulate_array::BuildInspection), RunFailure> =
            match &prob {
                // A run that cannot be built is an error for the whole
                // analysis, sweep or not (esm-spec §6.7.6).
                Err(msg) => Err(RunFailure::Refused(msg.clone())),
                Ok(prob) => solve_run(
                    prob,
                    &ExternalSolveRequest {
                        file: run_file,
                        prob,
                        opts: &run_opts,
                        model_name: component,
                        run: ExternalRun::Analysis { analysis, index: r },
                        parameter_overrides: &p,
                        initial_conditions: &ics,
                        analysis_needs_parameter_samples: needs_parameter_samples,
                    },
                    solve,
                    &targets,
                ),
            };
        let error = match outcome {
            Err(RunFailure::Refused(msg)) => return Err(msg),
            Err(RunFailure::Failed(msg)) if sweep.is_none() => return Err(msg),
            Err(RunFailure::Failed(msg)) => {
                for acc in &mut accs {
                    acc.add(r, &parameters, None);
                }
                Some(msg)
            }
            Ok((sol, insp)) => {
                let samples: Result<Vec<usize>, String> =
                    times.iter().map(|&t| time_index(&sol.time, t)).collect();
                match samples {
                    Err(e) if sweep.is_none() => {
                        return Err(format!("the integrator's trajectory: {e}"));
                    }
                    Err(e) => {
                        for acc in &mut accs {
                            acc.add(r, &parameters, None);
                        }
                        Some(format!("the integrator's trajectory: {e}"))
                    }
                    Ok(samples) => {
                        let swept_values: Vec<f64> = sweep
                            .as_ref()
                            .map(|s| s.dims.iter().zip(index).map(|((_, v), &i)| v[i]).collect())
                            .unwrap_or_default();
                        let run_view = BuildView::new(run_file, prob.as_ref().ok().copied());
                        let rv = RunView {
                            readout: Readout {
                                sol: &sol,
                                model_name: component,
                                index_sets: run_sets,
                                insp: &insp,
                                view: &run_view,
                            },
                            samples,
                            times: &times,
                            swept: &swept_values,
                        };
                        for acc in &mut accs {
                            acc.add(r, &parameters, Some(&rv));
                        }
                        None
                    }
                }
            }
        };
        if error.is_some() {
            failures.push(r);
        }
        run_records.push(AnalysisRun {
            index: index.clone(),
            parameters,
            status: if error.is_some() {
                RunStatus::Failed
            } else {
                RunStatus::Success
            },
            error,
        });
    }
    let plot_results = plots
        .iter()
        .zip(accs)
        .map(|(plot, acc)| acc.finish(plot, sweep.as_ref()))
        .collect();
    Ok(AnalysisResult {
        component: component.to_string(),
        analysis: analysis.id.clone(),
        times,
        sweep: sweep.as_ref().map(|s| SweepAxes {
            dimensions: s
                .dims
                .iter()
                .map(|(parameter, values)| SweepAxis {
                    parameter: parameter.clone(),
                    values: values.clone(),
                })
                .collect(),
        }),
        runs: run_records,
        failures,
        plots: plot_results,
    })
}

/// The document, index sets and Problem of a build, or why it has none.
fn built_parts<'a>(
    built: &'a crate::inline_tests::BuiltModel,
    file: &'a EsmFile,
    index_sets: &'a HashMap<String, IndexSet>,
) -> (
    &'a EsmFile,
    &'a HashMap<String, IndexSet>,
    Result<&'a EsmProblem, String>,
) {
    let run_file = built.ephemeral.as_ref().unwrap_or(file);
    let sets = built.index_sets.as_ref().unwrap_or(index_sets);
    let prob = match &built.built {
        Built::Problem(p) => Ok(&**p),
        Built::TestError(m) | Built::BuildFailed(m) => Err(m.clone()),
    };
    (run_file, sets, prob)
}

/// Integrate one run with `solve` and collect what the plots read: the
/// trajectory and the build's materialized fields.
fn solve_run(
    prob: &EsmProblem,
    req: &ExternalSolveRequest<'_>,
    solve: &ExternalSolve,
    targets: &[String],
) -> Result<(Solution, crate::simulate_array::BuildInspection), RunFailure> {
    // Taken before the solve, which re-arms the inspection.
    let fields: BuiltFields = prob
        .observed_fields()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let data: BuiltFields = asserted_data_fields(prob.data_fields(), targets);
    prob.reset_inspection();
    let sol = solve(req)?;
    if !sol.retcode.is_success() {
        return Err(RunFailure::Failed(format!(
            "solver retcode {}",
            sol.retcode
        )));
    }
    let mut insp = prob.take_inspection();
    for (name, value) in prob.p() {
        insp.params.entry(name.clone()).or_insert(*value);
    }
    for (k, v) in fields.into_iter().chain(data) {
        insp.setup_arrays.entry(k).or_insert(v);
    }
    Ok((sol, insp))
}

/// Every variable name the plots of an analysis name.
fn plot_names(plots: &[Plot]) -> impl Iterator<Item = String> + '_ {
    plots.iter().flat_map(|p| {
        let mut names = vec![p.x.variable.clone()];
        match &p.y {
            PlotY::Axis(a) => names.push(a.variable.clone()),
            PlotY::Axes(axes) => names.extend(axes.iter().map(|a| a.variable.clone())),
        }
        names.extend(p.series.iter().flatten().map(|s| s.variable.clone()));
        names.extend(p.value.iter().map(|v| v.variable.clone()));
        names
    })
}

/// The reads a plot makes of a run's model variables, as `(name, whole
/// field)` pairs ([`observed_requests`]).
fn plot_reads(acc: &PlotAcc) -> Vec<(String, bool)> {
    let scalar = |v: &Var| v.read_name().map(|n| (n.to_string(), false));
    match acc {
        PlotAcc::Error(_) => Vec::new(),
        PlotAcc::Series { x, series, .. } => scalar(x)
            .into_iter()
            .chain(series.iter().filter_map(|(_, _, v)| scalar(v)))
            .collect(),
        PlotAcc::OverSweep { series, .. } => {
            series.iter().filter_map(|(_, _, v)| scalar(v)).collect()
        }
        PlotAcc::Heatmap { value, .. } => scalar(value).into_iter().collect(),
        PlotAcc::Field(f) => vec![(f.variable.clone(), true)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_has_101_points_and_both_ends() {
        let g = output_grid(0.0, 3600.0);
        assert_eq!(g.len(), 101);
        assert_eq!(g[0], 0.0);
        assert_eq!(g[1], 36.0);
        assert_eq!(g[100], 3600.0);
        let g = output_grid(0.1, 0.3);
        assert_eq!(g[100], 0.3);
    }

    #[test]
    fn ranges_follow_the_pinned_arithmetic() {
        let r = |start, stop, count, scale: &str| crate::types::SweepRange {
            start,
            stop,
            count,
            scale: Some(scale.to_string()),
        };
        assert_eq!(
            range_values(&r(0.0, 1.0, 5, "linear")).unwrap(),
            [0.0, 0.25, 0.5, 0.75, 1.0]
        );
        let v = range_values(&r(1e-6, 1e-4, 3, "log")).unwrap();
        let (a, b) = (1e-6f64.ln(), 1e-4f64.ln());
        assert_eq!(v[1], (a + 1.0 * (b - a) / 2.0).exp());
        assert!(range_values(&r(0.0, 1.0, 3, "log")).is_err());
        assert!(range_values(&r(0.0, 1.0, 1, "linear")).is_err());
        assert!(range_values(&r(0.0, 1.0, 3, "cubic")).is_err());
    }

    #[test]
    fn reductions_use_the_trapezoid_rule_and_linear_interpolation() {
        let t = [0.0, 1.0, 3.0];
        let v = [1.0, 3.0, 2.0];
        assert_eq!(Reduce::Final.apply(&t, &v), 2.0);
        assert_eq!(Reduce::Max.apply(&t, &v), 3.0);
        assert_eq!(Reduce::Min.apply(&t, &v), 1.0);
        assert_eq!(Reduce::Integral.apply(&t, &v), 2.0 + 5.0);
        assert_eq!(Reduce::Mean.apply(&t, &v), 7.0 / 3.0);
        assert_eq!(Reduce::AtTime(2.0).apply(&t, &v), 2.5);
        assert_eq!(Reduce::AtTime(1.0).apply(&t, &v), 3.0);
        assert!(Reduce::Max.apply(&t, &[1.0, f64::NAN, 2.0]).is_nan());
    }

    #[test]
    fn a_pinned_coordinate_snaps_to_the_nearest_center_ties_down() {
        let c = Centers {
            values: vec![1.0, 2.0, 3.0],
            half: (0.5, 0.5),
        };
        assert_eq!(snap(&c, 2.4).unwrap(), (2, 2.0));
        assert_eq!(snap(&c, 2.5).unwrap(), (2, 2.0));
        assert_eq!(snap(&c, 0.5).unwrap(), (1, 1.0));
        assert!(snap(&c, 3.6).is_err());
        let c = Centers {
            values: vec![0.05, 0.15, 0.25],
            half: (0.05, 0.05),
        };
        assert_eq!(snap(&c, 0.0).unwrap(), (1, 0.05));
    }

    /// A single cell spans 0.5 either side of its center, whether the center
    /// is its position or a coordinate value.
    #[test]
    fn a_single_cell_spans_half_a_cell_either_side() {
        let file: EsmFile = serde_json::from_value(serde_json::json!({
            "esm": crate::SCHEMA_VERSION, "metadata": {"name": "c"},
            "index_sets": {
                "p": {"kind": "interval", "size": 1},
                "z": {"kind": "interval", "size": 1},
            },
            "coordinates": {"z": {"values": [10.0]}},
        }))
        .unwrap();
        let sets: HashMap<String, IndexSet> =
            file.index_sets.clone().unwrap().into_iter().collect();
        let p = centers(&file, &sets, "p").unwrap();
        assert_eq!(snap(&p, 0.5).unwrap(), (1, 1.0));
        assert_eq!(snap(&p, 1.5).unwrap(), (1, 1.0));
        assert!(snap(&p, 1.6).is_err());
        let z = centers(&file, &sets, "z").unwrap();
        assert_eq!(snap(&z, 9.6).unwrap(), (1, 10.0));
        assert!(snap(&z, 10.6).is_err());
    }

    #[test]
    fn sweep_runs_are_row_major_last_dimension_fastest() {
        let a: ModelAnalysis = serde_json::from_value(serde_json::json!({
            "id": "s", "time_span": {"start": 0, "end": 1},
            "parameter_sweep": {"type": "cartesian", "dimensions": [
                {"parameter": "a", "values": [3, 1]},
                {"parameter": "b", "range": {"start": 0, "stop": 1, "count": 3}}
            ]}
        }))
        .unwrap();
        let s = Sweep::of(&a).unwrap().unwrap();
        assert_eq!(
            s.runs,
            [[0, 0], [0, 1], [0, 2], [1, 0], [1, 1], [1, 2]].map(|r| r.to_vec())
        );
        assert_eq!(s.position(&[1, 2]), 5);
        assert_eq!(s.parameters(&[1, 1])["a"], 1.0);
    }

    #[test]
    fn the_json_shape_keeps_its_field_order_and_writes_holes_as_null() {
        let plot = |data| PlotResult {
            id: "p".into(),
            plot_type: "field_slice".into(),
            error: None,
            data,
        };
        let refused = PlotResult {
            error: Some("no".into()),
            ..plot(None)
        };
        assert_eq!(
            serde_json::to_string(&refused).unwrap(),
            r#"{"id":"p","type":"field_slice","error":"no"}"#
        );
        let slice = plot(Some(PlotData::FieldSlice {
            at_time: 0.5,
            pinned_coords: IndexMap::from([("z".to_string(), 0.25)]),
            slices: vec![FieldSlice {
                parameters: IndexMap::new(),
                x: vec![1.0, 2.0],
                y: vec![Some(3.0), None],
            }],
        }));
        assert_eq!(
            serde_json::to_string(&slice).unwrap(),
            r#"{"id":"p","type":"field_slice","error":null,"at_time":0.5,"pinned_coords":{"z":0.25},"slices":[{"parameters":{},"x":[1.0,2.0],"y":[3.0,null]}]}"#
        );
        let failed = AnalysisReport::Error(AnalysisError {
            component: "M".into(),
            analysis: "a".into(),
            error: "e".into(),
        });
        assert_eq!(
            serde_json::to_string(&failed).unwrap(),
            r#"{"component":"M","analysis":"a","error":"e"}"#
        );
        let run = AnalysisRun {
            index: vec![1],
            parameters: IndexMap::from([("k".to_string(), 2.0)]),
            status: RunStatus::Failed,
            error: Some("diverged".into()),
        };
        assert_eq!(
            serde_json::to_string(&run).unwrap(),
            r#"{"index":[1],"parameters":{"k":2.0},"status":"failed","error":"diverged"}"#
        );
    }
}
