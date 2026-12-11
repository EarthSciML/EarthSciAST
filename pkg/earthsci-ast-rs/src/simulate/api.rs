use super::*;

// ============================================================================
// Public API surface (per gt-5ws design)
// ============================================================================

/// Why a solve stopped — the SciML `ReturnCode` vocabulary
/// (`esm-libraries-spec.md` §2.5.3).
///
/// This REPLACES reading [`SolutionMetadata`]'s step and evaluation counters as
/// a proxy for whether a run finished. The counters remain, as informative
/// statistics; the answer to "did it reach `tspan.1`" is this enum and nothing
/// else, and a caller never has to parse an error message to get it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnCode {
    /// The integration reached the end of `tspan`.
    Success,
    /// The integrator hit the configured [`SolveOptions::maxiters`] cap first.
    /// The trajectory returned is everything computed up to that point.
    MaxIters,
    /// The state left the finite range (a NaN or an infinity appeared), so the
    /// remaining trajectory would be meaningless.
    Unstable,
    /// A callback or the progress observer asked the integrator to stop
    /// ([`Flow::Cancel`]). Nothing went wrong: it is the caller's own decision.
    Terminated,
    /// The solver itself reported an error — a step failure, a build failure, a
    /// nonlinear-solve failure.
    Failure,
}

impl ReturnCode {
    /// Whether this is [`ReturnCode::Success`] — the one code that means the
    /// integration covered the whole of `tspan`.
    pub fn is_success(self) -> bool {
        matches!(self, ReturnCode::Success)
    }

    /// The canonical SciML spelling, for display and for JSON hosts.
    pub fn name(self) -> &'static str {
        match self {
            ReturnCode::Success => "Success",
            ReturnCode::MaxIters => "MaxIters",
            ReturnCode::Unstable => "Unstable",
            ReturnCode::Terminated => "Terminated",
            ReturnCode::Failure => "Failure",
        }
    }
}

impl std::fmt::Display for ReturnCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// The canonical default relative tolerance.
///
/// All three simulation-capable bindings defaulted differently — Rust `1e-6`,
/// Python scipy's `1e-3`, Julia `1e-4` — so the same document solved with
/// default options did not produce comparable trajectories. The ruling is to
/// adopt **Julia's** pair, which is what this is; Rust's own default was two
/// orders TIGHTER, so aligning loosens it.
///
/// These are the defaults for a *production* run, not for a conformance
/// assertion. A test that pins a trajectory to a numerical threshold should
/// pass an explicit `reltol`/`abstol` rather than lean on these — that is what
/// the knobs are for, and it is what the in-tree fixtures do.
pub const DEFAULT_RELTOL: f64 = 1e-4;

/// The canonical default absolute tolerance — Julia's. Rust's was `1e-8`.
/// See [`DEFAULT_RELTOL`].
pub const DEFAULT_ABSTOL: f64 = 1e-6;

/// Which solver family to use inside diffsol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alg {
    /// Backward Differentiation Formulas — implicit, default for stiff ODEs.
    Bdf,
    /// Singly Diagonally Implicit Runge-Kutta (TR-BDF2 tableau) — implicit,
    /// alternative stiff solver.
    Sdirk,
    /// Explicit Runge-Kutta (Tsitouras 5(4)) — non-stiff.
    Erk,
}

/// The raw trajectory the solver loop hands back: sample times, one state row
/// per time, and why it stopped.
#[cfg(feature = "solve")]
pub(crate) type RawTrajectory = (Vec<f64>, Vec<Vec<f64>>, ReturnCode);

impl Alg {
    /// Parse the host-facing solver name, case-insensitively.
    ///
    /// Every host that lets a caller pick a solver receives it as a string —
    /// from a JSON options object in the browser, from an HTTP request body on
    /// a server — so the name→variant mapping belongs next to the enum rather
    /// than being re-derived per target. A host that spells it differently, or
    /// forgets to apply it at all, silently runs a DIFFERENT solver than the
    /// one its caller asked for and was quoted for.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "bdf" => Some(Self::Bdf),
            "sdirk" => Some(Self::Sdirk),
            "erk" => Some(Self::Erk),
            _ => None,
        }
    }

    /// The canonical lowercase name — the inverse of [`Self::from_name`].
    pub fn name(self) -> &'static str {
        match self {
            Self::Bdf => "bdf",
            Self::Sdirk => "sdirk",
            Self::Erk => "erk",
        }
    }
}

/// How far along an in-flight integration is, handed to
/// [`SolveOptions::progress`] once per accepted step.
///
/// `t` advances non-uniformly: an adaptive solver crawls through a stiff
/// startup and then takes large steps, so [`Progress::fraction`] is *not*
/// linear in wall clock. A host driving a progress bar from it should expect
/// the early part of a stiff run to look stalled, and is usually better off
/// showing `step` alongside the bar so a slow start still reads as alive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress<'a> {
    /// Start of the integration interval.
    pub t0: f64,
    /// Independent-variable value the integrator has reached.
    pub t: f64,
    /// End of the integration interval.
    pub t_end: f64,
    /// Accepted steps taken so far (`0` for the pre-loop report at `t0`).
    pub step: usize,
    /// The configured [`SolveOptions::maxiters`] cap, for context; `None` when
    /// the run is uncapped.
    pub maxiters: Option<usize>,
    /// The integrator's state vector at `t`, in
    /// [`crate::problem::EsmProblem::state_variable_names`] order.
    ///
    /// This is what makes a [`crate::problem::CallbackSet`] entry able to do
    /// the job `esm-libraries-spec.md` §2.5.4 describes — write an output
    /// stream, checkpoint, watch for a threshold — rather than only draw a
    /// progress bar.
    pub u: &'a [f64],
}

impl Progress<'_> {
    /// Fraction of the integration interval covered, clamped to `[0, 1]`.
    ///
    /// Returns `0.0` for a degenerate (zero-length) interval rather than a NaN,
    /// so a host can divide by it or feed it to a bar without a guard.
    pub fn fraction(&self) -> f64 {
        let span = self.t_end - self.t0;
        if !span.is_finite() || span <= 0.0 {
            return 0.0;
        }
        ((self.t - self.t0) / span).clamp(0.0, 1.0)
    }
}

/// What a [`SolveOptions::progress`] observer wants the integrator to do
/// next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Keep integrating.
    Continue,
    /// Stop now; [`run_solver`] unwinds with [`SimulateError::Cancelled`].
    Cancel,
}

/// A progress observer. See [`SolveOptions::progress`].
///
/// The `Send + Sync` bound is dropped on `wasm32`, where the natural observer
/// wraps a `js_sys::Function` (neither `Send` nor `Sync`, and harmlessly so on
/// a single-threaded target). Keeping the bound on native means adding this
/// field does not cost native callers `SolveOptions: Send + Sync`.
#[cfg(target_arch = "wasm32")]
pub type ProgressFn = std::sync::Arc<dyn for<'p> Fn(&Progress<'p>) -> Flow>;
/// A progress observer. See [`SolveOptions::progress`].
#[cfg(not(target_arch = "wasm32"))]
pub type ProgressFn = std::sync::Arc<dyn for<'p> Fn(&Progress<'p>) -> Flow + Send + Sync>;

/// Per-run knobs for [`crate::problem::solve`].
///
/// Every field carries the canonical SciML spelling (`API_SPEC.md` §4):
/// `alg`, `abstol`, `reltol`, `saveat`, `maxiters`.
#[derive(Clone)]
pub struct SolveOptions {
    /// Which solver algorithm diffsol uses. Defaults to implicit [`Alg::Bdf`],
    /// which already satisfies the document's `solver.stiffness = "high"`
    /// hint (esm-spec §2.2). Stiffness is advisory, and this solver uses
    /// the selected algorithm for every stiffness value.
    ///
    /// Named `alg` — not `solver` — because `API_SPEC.md` §4 makes the SciML
    /// spelling canonical in every binding.
    pub alg: Alg,
    /// Absolute INTEGRATION tolerance, or `None` for "caller has no opinion".
    ///
    /// `None` is not the same as [`DEFAULT_ABSTOL`]: esm-spec §2.2.2 puts the
    /// document's `solver` block BETWEEN the call site and the binding default,
    /// so the two must be distinguishable. A concrete `f64` here could not
    /// express that — a caller who never touched the field was indis-
    /// tinguishable from one who set it to `1e-6`, and the document could never
    /// win. Resolved by [`crate::resolve_tolerances`]; read the effective value
    /// with [`SolveOptions::abstol_or_default`].
    ///
    /// This is an INTEGRATION tolerance, a different quantity from
    /// [`crate::Tolerance`], which is what an assertion is COMPARED at (§6.6.4).
    pub abstol: Option<f64>,
    /// Relative INTEGRATION tolerance, or `None` for "caller has no opinion".
    /// See [`SolveOptions::abstol`] for why this is an `Option`.
    pub reltol: Option<f64>,
    /// Cap on accepted integrator steps, or `None` (the default) for no cap.
    ///
    /// `Some(n)` stops the run after `n` accepted steps with
    /// [`ReturnCode::MaxIters`] and the trajectory computed so far. It counts
    /// the integrator's time-loop steps, which is what SciML's `maxiters`
    /// counts (`if integrator.iter > opts.maxiters`, SciMLBase
    /// `integrator_interface.jl`); it is not a Newton or fixed-point iteration
    /// limit, which implicit methods carry separately. `esm-libraries-spec.md`
    /// §2.5.3 names the option but sets no default, and the bindings do not
    /// agree on one: OrdinaryDiffEqCore defaults to `1_000_000` for adaptive
    /// methods, and Python defaults to `None` but counts right-hand-side
    /// evaluations rather than steps. This binding follows Python's default and
    /// SciML's unit.
    ///
    /// An `Option`, like [`SolveOptions::abstol`], so "the caller asked for no
    /// cap" is the default rather than a large number standing in for one.
    pub maxiters: Option<usize>,
    /// If `Some`, the solution is sampled (via dense output / interpolation)
    /// at exactly these times. If `None`, the natural step times are
    /// returned.
    pub saveat: Option<Vec<f64>>,
    /// Callbacks for THIS run.
    ///
    /// **`Some(set)` REPLACES the EsmProblem's callback set entirely** — it does
    /// not append, merge or wrap (`esm-libraries-spec.md` §2.5.4). `None`
    /// inherits the EsmProblem's set. To extend rather than replace, read the set
    /// back with [`crate::problem::callbacks`] and
    /// [`crate::problem::compose`] explicitly.
    pub callback: Option<crate::problem::CallbackSet>,
    /// If `Some`, called once before the first step and then after every
    /// accepted step, with the interval covered so far. Returning
    /// [`Flow::Cancel`] stops the integration with
    /// [`SimulateError::Cancelled`].
    ///
    /// **Called on every step, deliberately unthrottled.** The integrator has
    /// no portable clock to throttle against — `std::time::Instant::now()`
    /// panics on `wasm32-unknown-unknown`, and taking one unconditionally is
    /// what broke every array/PDE run in the browser until `bc52c5fa` — so the
    /// rate limiting belongs to the host, which has a working clock. Keep the
    /// observer cheap: a fast run can accept thousands of steps in well under a
    /// second.
    pub progress: Option<ProgressFn>,
    /// Observed fields to expose as extra rows of the returned [`Solution`],
    /// alongside the state (streaming-output-sinks RFC decision 8: output is
    /// the state PLUS a caller-named subset of observeds, never every observed
    /// by default).
    ///
    /// Empty by default, so a run that does not ask pays nothing and returns
    /// exactly what it returns today. A named field is appended in the same
    /// flat cell-key spelling the state uses — a scalar as `name`, an
    /// array-shaped one as one row per cell, `name[i,j,…]`, 1-based and
    /// column-major — which is precisely the `slot_names` shape
    /// [`crate::derive_output_plan`] inverts back into dimension-labeled,
    /// CF-coordinated output arrays.
    ///
    /// Names may be bare or `Model.`-qualified. A name that is not an observed
    /// of this document is ignored here and diagnosed downstream by
    /// [`crate::OutputError::UnknownObserved`], which names it.
    ///
    /// The runtime materializes the requested array-valued observeds it
    /// otherwise skips.
    pub output_observed: Vec<String>,
}

// Hand-written because `ProgressFn` is a trait object: it cannot derive Debug,
// and a `SolveOptions` that no longer prints would be a regression for every
// existing `{:?}` on a solver error path.
impl std::fmt::Debug for SolveOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SolveOptions")
            .field("alg", &self.alg)
            .field("abstol", &self.abstol)
            .field("reltol", &self.reltol)
            .field("maxiters", &self.maxiters)
            .field("saveat", &self.saveat)
            .field("callback", &self.callback)
            .field(
                "progress",
                &self
                    .progress
                    .as_ref()
                    .map(|_| "<observer>")
                    .unwrap_or("None"),
            )
            .field("output_observed", &self.output_observed)
            .finish()
    }
}

impl Default for SolveOptions {
    fn default() -> Self {
        Self {
            alg: Alg::Bdf,
            // `None`, not the constant: "the caller expressed no opinion", so a
            // document's §2.2 `solver` block can still supply a value. The
            // constants remain the bottom of that chain.
            abstol: None,
            reltol: None,
            // Uncapped unless the caller asks: a fixed step budget silently ends
            // any integration long enough to need more steps than the budget.
            maxiters: None,
            saveat: None,
            callback: None,
            progress: None,
            output_observed: Vec::new(),
        }
    }
}

impl SolveOptions {
    /// The effective absolute tolerance: the caller's value, else
    /// [`DEFAULT_ABSTOL`]. Use this at the point of USE when no document is in
    /// hand; when one is, resolve the full §2.2.2 chain with
    /// [`crate::resolve_tolerances`] instead.
    pub fn abstol_or_default(&self) -> f64 {
        self.abstol.unwrap_or(DEFAULT_ABSTOL)
    }

    /// The effective relative tolerance: the caller's value, else
    /// [`DEFAULT_RELTOL`]. See [`SolveOptions::abstol_or_default`].
    pub fn reltol_or_default(&self) -> f64 {
        self.reltol.unwrap_or(DEFAULT_RELTOL)
    }

    /// Request `n` evenly spaced output samples across `[t0, t_end]`.
    ///
    /// Hosts almost always express "how much output do I want" as a count, not
    /// as a time grid, so the grid construction lives here — an off-by-one in
    /// the spacing is easy to write and impossible to notice in a plot.
    /// `n` is clamped to at least 2, since a span needs both ends.
    pub fn sample_evenly(&mut self, t0: f64, t_end: f64, n: usize) {
        let n = n.max(2);
        let span = t_end - t0;
        self.saveat = Some(
            (0..n)
                .map(|i| t0 + span * (i as f64) / ((n - 1) as f64))
                .collect(),
        );
    }
}

/// A simulation result.
///
/// `state[i][k]` is the value of state variable `state_variable_names[i]` at
/// time `time[k]`.
#[derive(Debug, Clone)]
pub struct Solution {
    /// Output time grid.
    pub time: Vec<f64>,
    /// State trajectories, indexed `[variable_index][time_index]`.
    pub state: Vec<Vec<f64>>,
    /// Names of the state variables, parallel to the rows of `state`.
    pub state_variable_names: Vec<String>,
    /// Why the integration stopped (`esm-libraries-spec.md` §2.5.3).
    ///
    /// [`ReturnCode::Success`] means the run reached `tspan.1`. Anything else
    /// means it stopped early and the trajectory ends where it stopped — the
    /// counters in [`Solution::metadata`] are statistics, not the answer to
    /// that question.
    pub retcode: ReturnCode,
    /// Solver provenance and step counts.
    pub metadata: SolutionMetadata,
}

impl Solution {
    /// The trajectory of the variable named `name` — the documented way to read
    /// a solution (`esm-libraries-spec.md` §2.5.7).
    ///
    /// Matches the exact (flattened, qualified) name first, then falls back to
    /// the UNIQUE dotted-name tail, so a caller may write `"x"` for `"M.x"`
    /// while an ambiguous bare name still returns `None` rather than an
    /// arbitrary one of the candidates. Position-indexed access through
    /// [`Solution::state`] remains available, but the flattened state ordering
    /// is an implementation detail that coupling can change.
    pub fn get(&self, name: &str) -> Option<&[f64]> {
        self.index_of(name).map(|i| self.state[i].as_slice())
    }

    /// The ROW INDEX of the variable named `name`, under the same precedence
    /// [`Self::get`] applies.
    ///
    /// Exposed beside `get` because a caller that wants one value at one time
    /// needs the index, not the row: `sol.state[i][k]`. Resolving that by hand
    /// — `position(|n| n == name)` — is an EXACT match, which is how a caller
    /// ends up depending on whether the build qualified its names.
    ///
    /// The precedence, in order:
    ///
    /// 1. the exact stored spelling;
    /// 2. the survivor of an `operator_compose` renaming match that DELETED
    ///    this name (issue #230) — consulted after the exact match, so the map
    ///    can never shadow a live row;
    /// 3. a BARE `name` against the unique qualified row with that tail;
    /// 4. a QUALIFIED `name` against the row it names once the solution's own
    ///    [`SolutionMetadata::namespace`] is stripped from its front. The
    ///    mirror of (3), and the arm a
    ///    caller needs when a document's rows come from the array runtime's
    ///    single-model build, which names its slots without the model's
    ///    namespace while the flattened build qualifies them.
    ///
    /// An ambiguous tail resolves to nothing rather than to an arbitrary one
    /// of the candidates, in both directions.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        if let Some(i) = self.state_variable_names.iter().position(|n| n == name) {
            return Some(i);
        }
        if let Some(survivor) = self.metadata.merged_variable_renames.get(name)
            && let Some(i) = self.state_variable_names.iter().position(|n| n == survivor)
        {
            return Some(i);
        }
        if name.contains('.') {
            // A qualified request reaches a row the build left unqualified only
            // through the namespace it left off: `M.x` is this model's `x` (and
            // `M.North.u` its mounted `North.u`), but `Other.x` is not.
            let ns = self.metadata.namespace.as_deref()?;
            let rest = name.strip_prefix(ns)?.strip_prefix('.')?;
            return self.state_variable_names.iter().position(|n| n == rest);
        }
        let mut hit = None;
        for (i, n) in self.state_variable_names.iter().enumerate() {
            // A bare request matches a QUALIFIED row's tail.
            let matches = n.contains('.') && n.rsplit('.').next() == Some(name);
            if matches {
                if hit.is_some() {
                    return None; // ambiguous tail
                }
                hit = Some(i);
            }
        }
        hit
    }

    /// [`Solution::get`], as a `Result` naming the variable that was not found.
    pub fn variable(&self, name: &str) -> Result<&[f64], SimulateError> {
        self.get(name)
            .ok_or_else(|| SimulateError::InvalidParameter {
                name: name.to_string(),
            })
    }

    /// The value of variable `name` at output index `k`.
    pub fn at(&self, name: &str, k: usize) -> Option<f64> {
        self.get(name).and_then(|row| row.get(k).copied())
    }

    /// The final value of variable `name`.
    pub fn final_value(&self, name: &str) -> Option<f64> {
        self.get(name).and_then(|row| row.last().copied())
    }

    /// Every variable name carried by this solution.
    pub fn variable_names(&self) -> &[String] {
        &self.state_variable_names
    }
}

impl Solution {
    /// The whole trajectory of an ARRAY state variable as one block: its rows
    /// `name[i,j,…]` gathered by index, so a host need not parse row names or
    /// know the order the runtime stores cells in.
    ///
    /// `name` resolves as [`Solution::get`] resolves a row name (exact, then
    /// the survivor of an `operator_compose` rename
    /// ([`SolutionMetadata::merged_variable_renames`]), then the solution's
    /// namespace stripped, then a unique dotted tail), applied to the part
    /// before the `[`. `None` when no row names an element of it. A scalar
    /// state is not a field; read it with [`Solution::get`].
    ///
    /// A solution carries row names, not the variable's declared index sets,
    /// so each axis spans the indices its rows hold, smallest to largest
    /// ([`SolutionField::shape`]); for a state every cell of which is a row,
    /// that is the declared shape.
    pub fn field(&self, name: &str) -> Option<SolutionField> {
        let layout = FieldLayout::of(
            &self.state_variable_names,
            name,
            self.metadata.namespace.as_deref(),
            Some(&self.metadata.merged_variable_renames),
        )?;
        let nt = self.time.len();
        let cells = layout.n_cells();
        let mut data = vec![f64::NAN; nt * cells];
        for &(row, offset) in &layout.rows {
            for (k, v) in self.state[row].iter().enumerate().take(nt) {
                data[k * cells + offset] = *v;
            }
        }
        Some(SolutionField {
            name: layout.name,
            shape: layout.shape,
            lower: layout.lower,
            data,
        })
    }
}

/// One array variable's trajectory ([`Solution::field`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SolutionField {
    /// The variable's name as the solution's rows spell it.
    pub name: String,
    /// The extent of each axis, in the order the row names write indices:
    /// from the smallest to the largest index a row holds on that axis (the
    /// declared extent whenever the rows cover the index set's ends).
    pub shape: Vec<usize>,
    /// The smallest index a row holds on each axis (1 for an index set counted
    /// from 1): element `[i, j]` is at `[i - lower[0], j - lower[1]]` in the
    /// block.
    pub lower: Vec<i64>,
    /// Row-major (C order) over `[time, ...shape]`: the value of element
    /// `idx` at output time `k` is `data[k * cells + flat(idx)]`, where
    /// `cells` is the product of `shape` and `flat` is row-major over it, the
    /// last axis fastest. An element with no row (a hole in the index set) is
    /// `NaN`.
    pub data: Vec<f64>,
}

/// Where each row of an array variable goes in its [`SolutionField`] block.
pub(crate) struct FieldLayout {
    pub(crate) name: String,
    pub(crate) shape: Vec<usize>,
    pub(crate) lower: Vec<i64>,
    /// `(row index, row-major offset within one time slice)`.
    pub(crate) rows: Vec<(usize, usize)>,
}

impl FieldLayout {
    pub(crate) fn n_cells(&self) -> usize {
        self.shape.iter().product()
    }

    /// The layout of the array variable `name` among the row names `names`
    /// (`V[i,j,…]`, integer indices), resolved as the doc of
    /// [`Solution::field`] says. `renames` maps a name an `operator_compose`
    /// match deleted onto its survivor, consulted after the exact match.
    pub(crate) fn of(
        names: &[String],
        name: &str,
        namespace: Option<&str>,
        renames: Option<&HashMap<String, String>>,
    ) -> Option<Self> {
        let cells: Vec<(usize, &str, Vec<i64>)> = names
            .iter()
            .enumerate()
            .filter_map(|(row, n)| {
                let inner = n.strip_suffix(']')?;
                let open = inner.rfind('[')?;
                let idx = inner[open + 1..]
                    .split(',')
                    .map(|s| s.trim().parse::<i64>().ok())
                    .collect::<Option<Vec<_>>>()?;
                Some((row, &inner[..open], idx))
            })
            .collect();
        let bases: std::collections::BTreeSet<&str> = cells.iter().map(|c| c.1).collect();
        let base: &str = if bases.contains(name) {
            name
        } else if let Some(survivor) = renames
            .and_then(|m| m.get(name))
            .filter(|s| bases.contains(s.as_str()))
        {
            survivor
        } else if let Some(rest) = namespace
            .and_then(|ns| name.strip_prefix(ns))
            .and_then(|r| r.strip_prefix('.'))
            .filter(|r| bases.contains(r))
        {
            rest
        } else {
            let tails: Vec<&str> = bases
                .iter()
                .copied()
                .filter(|b| b.rsplit_once('.').is_some_and(|(_, t)| t == name))
                .collect();
            match tails.as_slice() {
                [one] => one,
                _ => return None,
            }
        };
        let mine: Vec<&(usize, &str, Vec<i64>)> = cells.iter().filter(|c| c.1 == base).collect();
        let rank = mine.first()?.2.len();
        if mine.iter().any(|c| c.2.len() != rank) {
            return None;
        }
        let lower: Vec<i64> = (0..rank)
            .map(|a| mine.iter().map(|c| c.2[a]).min().unwrap())
            .collect();
        let upper: Vec<i64> = (0..rank)
            .map(|a| mine.iter().map(|c| c.2[a]).max().unwrap())
            .collect();
        let shape: Vec<usize> = (0..rank)
            .map(|a| (upper[a] - lower[a] + 1) as usize)
            .collect();
        let rows = mine
            .iter()
            .map(|c| {
                let offset = (0..rank).fold(0usize, |acc, a| {
                    acc * shape[a] + (c.2[a] - lower[a]) as usize
                });
                (c.0, offset)
            })
            .collect();
        Some(FieldLayout {
            name: base.to_string(),
            shape,
            lower,
            rows,
        })
    }
}

impl std::ops::Index<&str> for Solution {
    type Output = [f64];

    /// `sol["M.x"]` — name-indexed access, panicking on an unknown or
    /// ambiguous name. Use [`Solution::get`] when absence is expected.
    fn index(&self, name: &str) -> &[f64] {
        self.get(name).unwrap_or_else(|| {
            panic!(
                "no state variable '{name}' in this solution; have {:?}",
                self.state_variable_names
            )
        })
    }
}

/// Arithmetic used by the integrator for each class of quantities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegratorPrecision {
    pub state: crate::precision::Precision,
    pub time: crate::precision::Precision,
    pub norms: crate::precision::Precision,
    pub linear_algebra: crate::precision::Precision,
}

/// Provenance metadata for a [`Solution`].
#[derive(Debug, Clone, Default)]
pub struct SolutionMetadata {
    /// Solver algorithm name (e.g. `"Bdf"`, `"Sdirk"`, `"Erk"`).
    pub alg: String,
    /// Arithmetic used for integration, if the model has differential equations.
    pub integrator_precision: Option<IntegratorPrecision>,
    /// Number of RHS function evaluations performed (best-effort, may be
    /// zero in v1 if diffsol does not expose it).
    pub n_rhs_calls: usize,
    /// Number of Jacobian evaluations performed (best-effort).
    pub n_jacobian_calls: usize,
    /// Number of accepted integrator steps (best-effort).
    pub n_accepted_steps: usize,
    /// Number of rejected integrator steps (best-effort).
    pub n_rejected_steps: usize,
    /// Every state spelling an `operator_compose` renaming match DELETED,
    /// mapped onto the survivor it was folded into (issue #230; carried from
    /// `FlattenMetadata::merged_variable_renames`).
    ///
    /// It rides on the SOLUTION because the solution is the one object a caller
    /// reading a trajectory by name holds — the flattened system is not in its
    /// hand — and a caller naming `B.x` after the merge folded it into `A.x` is
    /// naming a state that MOVED, not one that never existed.
    /// [`Solution::get`] resolves through it, and so does the `esm simulate
    /// --format grid` output plan. Empty for a document with no renaming merge,
    /// which is the overwhelming majority.
    pub merged_variable_renames: HashMap<String, String>,
    /// The model namespace this solution's BARE rows belong to, when the build
    /// named its slots without it (the array runtime's single-model build).
    ///
    /// [`Solution::get`] accepts `<namespace>.x` for a row the build named `x`,
    /// and only under this namespace, so `Other.x` never reads another model's
    /// `x`. `None` when every row is already qualified.
    pub namespace: Option<String>,
}
