//! Cadence-partition pass (`CONFORMANCE_SPEC.md` §5.7, RFC
//! `semiring-faq-unified-ir` §6.1) — the Rust producer.
//!
//! The dependency-partition pass is the ESS analogue of ModelingToolkit's
//! `structural_simplify` / observed-variable elimination, generalised from two
//! phases to three. It classifies **every node** by the *cadence* at which its
//! value can change — `const ⊏ discrete ⊏ continuous`, `class(node) = max` over
//! inputs — and schedules each class into its own phase: a **folded artifact**
//! (`CONST`), a **per-event handler** (`DISCRETE`), and the **hot per-step
//! `_Node` tree** (`CONTINUOUS`). The boundary between phases is *derived* from
//! the data-dependency DAG, never declared.
//!
//! Because the classification is a compile-time property that drives *which code
//! runs in which phase*, two bindings that disagree on a node's class, on the
//! **set of materialization points**, or on the bytes of a **`CONST`-folded
//! buffer** produce *different models* — different hot loops, different
//! per-event work — not merely different formatting. So this is **normative
//! spec**: the cross-binding harness (`scripts/run-cadence-conformance.py`)
//! asserts class-, materialization-, and fold-agreement byte-for-byte against
//! the golden in `tests/conformance/cadence/manifest.json`, and this module is
//! the Rust side of that contract (bead ess-my4.3.8).
//!
//! Topology folds (`edge_enumeration`, `rank`) run through the build-time
//! relational engine ([`crate::relational`], bead ess-my4.3.4) in the
//! `CONST`/`DISCRETE` phase — never on the hot path.

use crate::relational::{Key, canonical_index_set_json, distinct};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// A cadence-partition contract violation in a fixture or producer output (a
/// wrong `expect_cadence`, a `CONTINUOUS` relational node, a `from_faq` cycle, a
/// float topology key, or a malformed node).
///
/// Alias of the shared [`crate::error::MessageError`] newtype; the public name and
/// its bare-`{0}` `Display` output are unchanged.
pub type CadenceError = crate::error::MessageError;

fn err(msg: impl Into<String>) -> CadenceError {
    // Construct via the underlying newtype: a `pub type` alias to a tuple struct
    // cannot itself be used as a constructor.
    crate::error::MessageError(msg.into())
}

/// The cadence lattice (`CONFORMANCE_SPEC.md` §5.7.1): `const ⊏ discrete ⊏
/// continuous`. The derived [`Ord`] **is** the lattice order (variants declared
/// low-to-high), so `class(node) = max` over inputs is just [`Iterator::max`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cadence {
    /// Never changes — folded into the artifact once. `parameter` / literal.
    Const,
    /// Changes only at discrete events — per-event handler. `discrete` variable.
    Discrete,
    /// Changes every step — hot `_Node` tree. `state` / the independent `t`.
    Continuous,
}

impl Cadence {
    /// The lower-case class tag used in the golden / adapter wire form.
    pub fn as_str(self) -> &'static str {
        match self {
            Cadence::Const => "const",
            Cadence::Discrete => "discrete",
            Cadence::Continuous => "continuous",
        }
    }
}

/// The relational / value-invention ops that may not run on the hot path (§5.7
/// guard 2): one classifying `CONTINUOUS` is a hard error.
const RELATIONAL_OPS: [&str; 2] = ["distinct", "join"];

// === Leaf seeds + classification ==========================================

/// The per-pass context the §5.7.2 leaf seeds need.
///
/// It exists because ONE leaf seed is not a local property of the leaf: an
/// OBSERVED unknown seeds from the class of its DEFINING EQUATION's RHS. That
/// is the observed's [`crate::dependency::DependencySummary`] cadence, the one
/// every executor reads too; the summaries are built once per pass, on the
/// first observed leaf, and a cycle among the definitions is reported, never
/// silently seeded (§5.7.2).
///
/// Every category comes from [`crate::classification`] — the esm-spec §6.3.1
/// functions — rather than being re-derived locally. §5.7.2 states the leaf-seed
/// table in terms of those functions precisely so that five bindings' local
/// derivations cannot disagree about which nodes fold.
struct Ctx<'a> {
    /// The model object, with the document registries merged down
    /// ([`model_with_loaders`]).
    model: &'a Value,
    /// The §6.3.1 classification of this model.
    class: crate::classification::Classification,
    /// The observeds' dependency summaries, built on first use.
    observeds: std::cell::OnceCell<crate::dependency::DependencySummaries>,
}

impl<'a> Ctx<'a> {
    fn new(model: &'a Value) -> Result<Ctx<'a>, CadenceError> {
        let class = crate::classification::Classification::from_json(model).map_err(|e| {
            err(format!(
                "model does not deserialize for classification: {e}"
            ))
        })?;
        Ok(Ctx {
            model,
            class,
            observeds: std::cell::OnceCell::new(),
        })
    }

    /// Each observed unknown's defining equation, summarized. The LHS form is
    /// decided by the one shared `classification::lhs_form`, so "which
    /// equation defines this observed" has a single answer across the
    /// binding; the first defining equation wins.
    fn observed_summaries(&self) -> &crate::dependency::DependencySummaries {
        use crate::dependency::Leaf;
        self.observeds.get_or_init(|| {
            let equations: Vec<crate::types::Equation> = self
                .model
                .get("equations")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|eq| serde_json::from_value(eq.clone()).ok())
                .collect();
            observed_summaries_of(&self.class, &equations, |name| {
                match self.non_observed_seed(name) {
                    Cadence::Const => Leaf::Const,
                    Cadence::Discrete => Leaf::Discrete,
                    Cadence::Continuous => Leaf::State,
                }
            })
        })
    }

    /// The §5.7.2 leaf-seed table.
    fn seed_leaf(&self, leaf: &Value) -> Result<Cadence, CadenceError> {
        match leaf {
            // A numeric literal (int or float) is CONST. JSON booleans are not
            // valid value leaves (they only appear as op bodies like
            // `{op:"true"}`).
            Value::Number(_) => Ok(Cadence::Const),
            Value::String(s) if self.class.is_observed(s) => self.seed_observed(s),
            Value::String(s) => Ok(self.non_observed_seed(s)),
            other => Err(err(format!("unexpected leaf {other}"))),
        }
    }

    /// The seed of a name that is not an observed unknown.
    fn non_observed_seed(&self, s: &str) -> Cadence {
        // The independent variable is CONTINUOUS: an explicit
        // continuous-`t` forcing is not piecewise-constant between
        // events.
        if seeds_continuous(&self.class, s) {
            return Cadence::Continuous;
        }
        if self.class.is_discrete_parameter(s) {
            return self.discrete_parameter_seed(s);
        }
        // A sampled or constant parameter is CONST — and so is an
        // index-set name, a bound index symbol (i, k, e, f, le), a
        // relation tag ("edge"), or a numeric-string literal.
        Cadence::Const
    }

    /// Source-seeded refinement (§5.7.2 / RFC pure-io-data-loaders §4.6): a
    /// parameter whose update is the `data` kind takes its cadence from the
    /// SOURCE, not from its own declaration. A source WITH a `temporal` block
    /// is time-varying and keeps the DISCRETE seed; one WITHOUT describes
    /// non-time-varying data and refines down to CONST (loaded once at bind,
    /// never refreshed). Any other update kind — and a `source` that resolves
    /// to no entry — keeps DISCRETE.
    fn discrete_parameter_seed(&self, name: &str) -> Cadence {
        let Some(var) = self
            .model
            .get("variables")
            .and_then(|v| v.get(name))
            .and_then(|v| serde_json::from_value::<crate::types::ModelVariable>(v.clone()).ok())
        else {
            return Cadence::Discrete;
        };
        let sources = var.update_sources();
        if sources.is_empty() {
            return Cadence::Discrete;
        }
        // Several `data` rules on one parameter: the JOIN of their seeds, so a
        // single time-varying source keeps the whole parameter DISCRETE.
        let mut seed = Cadence::Const;
        for source in sources {
            let entry = self
                .model
                .get("data_sources")
                .and_then(|registry| registry.get(source));
            let refined = match entry {
                Some(e) if e.is_object() && e.get("temporal").is_none() => Cadence::Const,
                // Unresolvable, or time-varying: keep the DISCRETE seed.
                _ => Cadence::Discrete,
            };
            seed = seed.max(refined);
        }
        seed
    }

    /// An OBSERVED unknown's seed is the class of its DEFINING EQUATION's RHS,
    /// resolved transitively: its dependency summary's cadence.
    ///
    /// Neither shortcut works — seeding every unknown CONTINUOUS stops a
    /// state-free observed folding at bind, and seeding an observed CONST is
    /// unsound the other way, since an observed reading a state IS continuous.
    fn seed_observed(&self, name: &str) -> Result<Cadence, CadenceError> {
        let summaries = self.observed_summaries();
        let Some(summary) = summaries.get(name) else {
            // An observed with no defining equation is an UNBALANCED system,
            // reported by `equation_count_mismatch`; the classification cannot
            // put it here, so this is unreachable in a validated document.
            return Ok(Cadence::Const);
        };
        if summary.unordered {
            return Err(observed_cycle(summaries));
        }
        Ok(summary.cadence())
    }

    /// `class = max` over children; a leaf seeds from the table above.
    fn classify(&self, node: &Value, loops: &[&str]) -> Result<Cadence, CadenceError> {
        let Value::Object(map) = node else {
            return match node.as_str() {
                Some(name) if loops.contains(&name) => Ok(Cadence::Const),
                _ => self.seed_leaf(node),
            };
        };
        let loops = &with_loops(node, loops);
        let mut acc = Cadence::Const;
        for c in child_exprs(map) {
            acc = acc.max(self.classify(c, loops)?);
        }
        Ok(acc)
    }
}

/// Whether a name that is not an observed unknown seeds CONTINUOUS
/// (§5.7.2): the independent variable, an ODE state, an algebraic unknown or
/// a Brownian parameter.
fn seeds_continuous(class: &crate::classification::Classification, s: &str) -> bool {
    s == crate::dependency::TIME
        || class.is_ode_state(s)
        || class.algebraic_unknowns.iter().any(|n| n == s)
        || class.is_brownian(s)
}

/// Each observed unknown's defining equation among `equations`, summarized,
/// with `seed` classing every name that is not an observed. The LHS form is
/// decided by the one shared `classification::lhs_form`, so "which equation
/// defines this observed" has a single answer across the binding; the first
/// defining equation wins.
fn observed_summaries_of(
    class: &crate::classification::Classification,
    equations: &[crate::types::Equation],
    seed: impl Fn(&str) -> crate::dependency::Leaf,
) -> crate::dependency::DependencySummaries {
    use crate::dependency::{DependencySummaries, Reads};
    let mut defs: HashMap<String, Reads> = HashMap::new();
    for eq in equations {
        if let crate::classification::LhsForm::Bare(name) = crate::classification::lhs_form(&eq.lhs)
            && class.is_observed(&name)
        {
            // The lattice classes value reads; a join's key columns are a
            // build-time match set, not an input the class flows from.
            defs.entry(name).or_insert_with(|| Reads {
                join_names: Default::default(),
                ..Reads::of(&crate::binders::in_left_hand_frame(&eq.lhs, &eq.rhs))
            });
        }
    }
    DependencySummaries::new(defs, seed)
}

/// The error for an observed whose definition is on a cycle.
fn observed_cycle(summaries: &crate::dependency::DependencySummaries) -> CadenceError {
    let cycle = summaries.cycle().unwrap_or_default();
    err(format!(
        "observed-definition cycle: {} — an observed unknown's cadence seed is its \
         defining equation's RHS, so a cycle is an implicit solve (§5.7.2)",
        cycle.join(" -> ")
    ))
}

/// Whether `node` classifies CONTINUOUS in `model` ([`classify`] on the typed
/// forms). The walk reads the fields [`child_exprs`] reads, and a leaf seeds
/// as [`seed_leaf`] seeds it; a discretely fed parameter is never
/// CONTINUOUS, so the source refinement of its seed does not arise.
pub(crate) fn is_continuous(
    node: &crate::types::Expr,
    model: &crate::types::Model,
) -> Result<bool, CadenceError> {
    use crate::dependency::Leaf;
    use crate::types::Expr;
    let class = crate::classification::Classification::of(model);
    let summaries = std::cell::OnceCell::new();
    let summaries = || {
        summaries.get_or_init(|| {
            observed_summaries_of(&class, &model.equations, |name| {
                if seeds_continuous(&class, name) {
                    Leaf::State
                } else {
                    Leaf::Const
                }
            })
        })
    };
    fn walk<'e>(
        e: &'e Expr,
        loops: &mut Vec<&'e str>,
        leaf: &mut dyn FnMut(&str) -> Result<bool, CadenceError>,
    ) -> Result<bool, CadenceError> {
        let n = match e {
            Expr::Variable(s) if loops.contains(&s.as_str()) => return Ok(false),
            Expr::Variable(s) => return leaf(s),
            Expr::Integer(_) | Expr::Number(_) => return Ok(false),
            Expr::Operator(n) => n,
        };
        let depth = loops.len();
        n.for_each_binder(crate::binders::Binders::LOOP, |name| loops.push(name));
        let fields = [&n.expr, &n.key, &n.filter, &n.lower, &n.upper];
        let mut found = false;
        for c in n
            .args
            .iter()
            .chain(fields.into_iter().flatten().map(|b| &**b))
        {
            found |= walk(c, loops, leaf)?;
        }
        if n.op == "apply_operator" {
            for c in n.bindings.iter().flat_map(|b| b.values()) {
                found |= walk(c, loops, leaf)?;
            }
        }
        loops.truncate(depth);
        Ok(found)
    }
    walk(node, &mut Vec::new(), &mut |s| {
        if !class.is_observed(s) {
            return Ok(seeds_continuous(&class, s));
        }
        let summaries = summaries();
        match summaries.get(s) {
            None => Ok(false),
            Some(summary) if summary.unordered => Err(observed_cycle(summaries)),
            Some(summary) => Ok(summary.cadence() == Cadence::Continuous),
        }
    })
}

/// Seed a leaf's cadence (§5.7.2 leaf-seed table). Every category is DERIVED
/// through [`crate::classification`] — the esm-spec §6.3.1 functions — never
/// read off a declared type: esm 1.0.0 declares only `unknown` and `parameter`.
///
/// | Leaf | Seed |
/// |---|---|
/// | the independent variable `t` | CONTINUOUS |
/// | an unknown in `ode_states` / `algebraic_unknowns` | CONTINUOUS |
/// | an unknown in `observed_unknowns` | the class of its defining equation's RHS |
/// | a parameter in `brownian_parameters` | CONTINUOUS |
/// | a parameter in `discrete_parameters` | DISCRETE, subject to the source refinement |
/// | a parameter in `sampled_parameters` / `constant_parameters` | CONST |
/// | literal, index-set name, bound index symbol, relation tag | CONST |
pub fn seed_leaf(leaf: &Value, model: &Value) -> Result<Cadence, CadenceError> {
    Ctx::new(model)?.seed_leaf(leaf)
}

/// The loop symbols in scope at a node, innermost node last. Such a symbol
/// hides a variable of the same name (esm-spec §4.3), so it seeds nothing.
type Loops<'v> = Vec<&'v str>;

/// `loops` with those `node` binds for its children.
fn with_loops<'v>(node: &'v Value, loops: &[&'v str]) -> Loops<'v> {
    let mut inner = loops.to_vec();
    crate::binders::for_each_json_loop_binder(node, |_, name| inner.push(name));
    inner
}

/// The loop symbols the left-hand side of `eq` binds over its right-hand side
/// ([`crate::binders::left_hand_loop_symbols`]).
fn left_hand_loops(eq: &Value) -> Loops<'_> {
    match eq.get("lhs") {
        Some(lhs) if lhs.get("op").and_then(Value::as_str) == Some("faq") => with_loops(lhs, &[]),
        _ => Vec::new(),
    }
}

/// Every sub-Expression of a node: the operand list `args` plus the
/// aggregate/integral sub-fields. `output_idx`, `ranges`, `wrt`, `dim`, `var`
/// are index/metadata declarations (const), not value inputs — excluded.
fn child_exprs(node: &Map<String, Value>) -> Vec<&Value> {
    let mut out = Vec::new();
    if let Some(Value::Array(args)) = node.get("args") {
        out.extend(args.iter());
    }
    for field in ["expr", "key", "filter", "lower", "upper"] {
        if let Some(v) = node.get(field) {
            out.push(v);
        }
    }
    // A standard-library template call reads what its call site binds: the
    // bound expressions are its operands.
    if node.get("op").and_then(Value::as_str) == Some("apply_operator")
        && let Some(Value::Object(bindings)) = node.get("bindings")
    {
        out.extend(bindings.values());
    }
    out
}

/// Derive a node's cadence class. For a leaf, seed it. For an operator node,
/// `class = max` over child classes — which, for a gather `index(A, e…)`, is
/// `max(class(A), class(e…))`: the index expressions are classed
/// **independently of the array**, so a stencil splits (§5.7.3 gather rule).
pub fn classify(node: &Value, model: &Value) -> Result<Cadence, CadenceError> {
    Ctx::new(model)?.classify(node, &[])
}

/// Walk the tree; wherever a node carries `expect_cadence`, assert the derived
/// class agrees (§5.7.6 guard 3 — the author assertion). Collects every
/// mismatch into `problems` rather than failing fast, so a fixture's annotations
/// are all reported at once.
pub fn check_expect_cadence(
    node: &Value,
    model: &Value,
    problems: &mut Vec<String>,
) -> Result<(), CadenceError> {
    Ctx::new(model)?.check_expect_cadence(node, &[], problems)
}

impl Ctx<'_> {
    fn check_expect_cadence(
        &mut self,
        node: &Value,
        loops: &[&str],
        problems: &mut Vec<String>,
    ) -> Result<(), CadenceError> {
        let Value::Object(map) = node else {
            return Ok(());
        };
        if let Some(want) = map.get("expect_cadence").and_then(|v| v.as_str()) {
            let derived = self.classify(node, loops)?;
            if derived.as_str() != want {
                problems.push(format!(
                    "expect_cadence mismatch on op={:?}: declared {:?} but derived {:?}",
                    map.get("op").and_then(|v| v.as_str()),
                    want,
                    derived.as_str()
                ));
            }
        }
        let inner = with_loops(node, loops);
        for c in child_exprs(map) {
            self.check_expect_cadence(c, &inner, problems)?;
        }
        Ok(())
    }
}

/// Count annotated nodes (those carrying `expect_cadence`) by derived class —
/// the golden `class_summary`.
pub fn tally_classes(
    node: &Value,
    model: &Value,
    counts: &mut ClassSummary,
) -> Result<(), CadenceError> {
    Ctx::new(model)?.tally_classes(node, &[], counts)
}

impl Ctx<'_> {
    fn tally_classes(
        &mut self,
        node: &Value,
        loops: &[&str],
        counts: &mut ClassSummary,
    ) -> Result<(), CadenceError> {
        let Value::Object(map) = node else {
            return Ok(());
        };
        if map.contains_key("expect_cadence") {
            counts.bump(self.classify(node, loops)?);
        }
        let inner = with_loops(node, loops);
        for c in child_exprs(map) {
            self.tally_classes(c, &inner, counts)?;
        }
        Ok(())
    }
}

/// `true` iff `node` or any of its descendants classifies `CONTINUOUS` (used to
/// decide whether an equation contributes to the hot per-step tree).
pub fn has_continuous(node: &Value, model: &Value) -> Result<bool, CadenceError> {
    Ctx::new(model)?.has_continuous(node, &[])
}

impl Ctx<'_> {
    fn has_continuous(&mut self, node: &Value, loops: &[&str]) -> Result<bool, CadenceError> {
        if let Value::Object(map) = node {
            if self.classify(node, loops)? == Cadence::Continuous {
                return Ok(true);
            }
            let inner = with_loops(node, loops);
            for c in child_exprs(map) {
                if self.has_continuous(c, &inner)? {
                    return Ok(true);
                }
            }
            Ok(false)
        } else {
            Ok(self.classify(node, loops)? == Cadence::Continuous)
        }
    }
}

// === Materialization frontier =============================================

/// An expression-edge cadence drop: a lower-cadence child feeding a
/// higher-cadence parent (§5.7.4). The maximal lower-cadence sub-DAG below the
/// edge is the materialization point.
#[derive(Debug, Clone)]
pub struct ExprEdge {
    /// The cadence drop, e.g. `"const->continuous"` / `"discrete->continuous"`.
    pub threshold: String,
    /// The boundary node's `op` (diagnostic).
    pub op: Option<String>,
}

/// Derive the expr-edge materialization frontier of `node`: a DICT child whose
/// class is strictly lower than its parent's is a materialization point (the
/// maximal lower-cadence sub-DAG below that edge is cut, stored in a buffer,
/// referenced by the parent). We record the boundary and do **not** recurse into
/// it — its descendants are inside the buffer. A bare scalar-constant LEAF is
/// not a buffer (scalar inlining is excluded by the dict-only test).
pub fn materialization_frontier(
    node: &Value,
    model: &Value,
    out: &mut Vec<ExprEdge>,
) -> Result<(), CadenceError> {
    Ctx::new(model)?.materialization_frontier(node, &[], out)
}

impl Ctx<'_> {
    fn materialization_frontier(
        &mut self,
        node: &Value,
        loops: &[&str],
        out: &mut Vec<ExprEdge>,
    ) -> Result<(), CadenceError> {
        let Value::Object(map) = node else {
            return Ok(());
        };
        let parent = self.classify(node, loops)?;
        let inner = with_loops(node, loops);
        for c in child_exprs(map) {
            let Value::Object(child_map) = c else {
                continue;
            };
            let cc = self.classify(c, &inner)?;
            if cc < parent {
                out.push(ExprEdge {
                    threshold: format!("{}->{}", cc.as_str(), parent.as_str()),
                    op: child_map
                        .get("op")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                });
            } else {
                self.materialization_frontier(c, &inner, out)?;
            }
        }
        Ok(())
    }
}

// === Guards ===============================================================

/// §5.7.6 guard 2: a `distinct`/`join` node (or a `distinct`
/// aggregate) that classifies `CONTINUOUS` is rejected — state-dependent
/// topology may not run per step in v1.
pub fn assert_no_continuous_relational(node: &Value, model: &Value) -> Result<(), CadenceError> {
    Ctx::new(model)?.assert_no_continuous_relational(node, &[])
}

impl Ctx<'_> {
    fn assert_no_continuous_relational(
        &mut self,
        node: &Value,
        loops: &[&str],
    ) -> Result<(), CadenceError> {
        let Value::Object(map) = node else {
            return Ok(());
        };
        let op = map.get("op").and_then(|v| v.as_str());
        let is_relational = op.is_some_and(|o| RELATIONAL_OPS.contains(&o))
            || (op == Some("faq")
                && map
                    .get("distinct")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false));
        if is_relational && self.classify(node, loops)? == Cadence::Continuous {
            return Err(err(format!(
                "relational/value-invention node op={op:?} classifies CONTINUOUS — it may \
             not run on the hot path (§5.7 guard 2). A state-dependent \
             distinct/join is out of scope for v1."
            )));
        }
        let inner = with_loops(node, loops);
        for c in child_exprs(map) {
            self.assert_no_continuous_relational(c, &inner)?;
        }
        Ok(())
    }
}

/// §5.7.6 guard 1: the `≤DISCRETE` subgraph must be a DAG. A derived index set
/// points (via `from_faq`) at the node that materializes it; that node
/// references index sets (via `ranges {from}`); a cycle in those edges is an
/// implicit/iterative solve, out of scope. Reject naming the cycle.
pub fn assert_acyclic_index_sets(model: &Value) -> Result<(), CadenceError> {
    use std::collections::{BTreeMap, BTreeSet};

    // Map each aggregate node id → the index sets it reads (ranges {from}).
    let mut node_reads: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    fn collect(node: &Value, node_reads: &mut BTreeMap<String, BTreeSet<String>>) {
        let Value::Object(map) = node else {
            return;
        };
        if let Some(nid) = map.get("id").and_then(|v| v.as_str()) {
            let reads = node_reads.entry(nid.to_string()).or_default();
            if let Some(Value::Object(ranges)) = map.get("ranges") {
                for r in ranges.values() {
                    if let Some(from) = r.get("from").and_then(|v| v.as_str()) {
                        reads.insert(from.to_string());
                    }
                }
            }
        }
        for c in child_exprs(map) {
            collect(c, node_reads);
        }
    }
    if let Some(eqs) = model.get("equations").and_then(|v| v.as_array()) {
        for eq in eqs {
            if let Some(lhs) = eq.get("lhs") {
                collect(lhs, &mut node_reads);
            }
            if let Some(rhs) = eq.get("rhs") {
                collect(rhs, &mut node_reads);
            }
        }
    }

    // Edges: set --(from_faq)--> node --(reads)--> set.
    let mut set_to_node: BTreeMap<String, String> = BTreeMap::new();
    if let Some(Value::Object(sets)) = model.get("index_sets") {
        for (name, s) in sets {
            if s.get("kind").and_then(|v| v.as_str()) == Some("derived")
                && let Some(node_id) = s.get("from_faq").and_then(|v| v.as_str())
            {
                set_to_node.insert(name.clone(), node_id.to_string());
            }
        }
    }

    // DFS over set → from_faq node → read sets → … detecting a back-edge.
    #[derive(Clone, Copy, PartialEq)]
    enum Color {
        Gray,
        Black,
    }
    let mut color: BTreeMap<String, Color> = BTreeMap::new();
    fn visit(
        name: &str,
        stack: &mut Vec<String>,
        color: &mut std::collections::BTreeMap<String, Color>,
        set_to_node: &std::collections::BTreeMap<String, String>,
        node_reads: &std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    ) -> Result<(), CadenceError> {
        color.insert(name.to_string(), Color::Gray);
        stack.push(name.to_string());
        if let Some(node_id) = set_to_node.get(name)
            && let Some(reads) = node_reads.get(node_id)
        {
            for nxt in reads {
                if !set_to_node.contains_key(nxt) {
                    continue; // only derived sets participate in the topology DAG
                }
                match color.get(nxt) {
                    Some(Color::Gray) => {
                        let from = stack.iter().position(|n| n == nxt).unwrap_or(0);
                        let mut cyc: Vec<String> = stack[from..].to_vec();
                        cyc.push(nxt.clone());
                        return Err(err(format!(
                            "cycle in the ≤DISCRETE index-set dependency graph \
                             (implicit solve, out of scope — §5.7 guard 1): {}",
                            cyc.join(" -> ")
                        )));
                    }
                    Some(Color::Black) => {}
                    None => visit(nxt, stack, color, set_to_node, node_reads)?,
                }
            }
        }
        stack.pop();
        color.insert(name.to_string(), Color::Black);
        Ok(())
    }
    for name in set_to_node.keys() {
        if !color.contains_key(name) {
            visit(name, &mut Vec::new(), &mut color, &set_to_node, &node_reads)?;
        }
    }
    Ok(())
}

// === CONST-fold kernels ===================================================

/// The canonical byte form of a folded buffer: compact JSON (`,` / `:`
/// separators, no spaces), UTF-8 (no `\uXXXX`), arrays for tuples — the same
/// canonical-JSON discipline §5.5.3 / the round-trip contract require. This is
/// what "byte-identical CONST-folded buffer" means. `serde_json`'s default
/// serializer already emits this compact form.
pub fn canonical_serialize(value: &Value) -> String {
    serde_json::to_string(value).expect("serialising a JSON value never fails")
}

/// Does a folded buffer's byte form match its golden entry `spec`? Byte for
/// byte, unless the entry carries a `tolerance` (`rtol`, `atol`): then both
/// parse to the same nesting with every number within `atol + rtol * |golden|`
/// (CONFORMANCE_SPEC §5.7.7(c)).
#[must_use]
pub fn fold_buffer_matches(serialized: &str, spec: &Value) -> bool {
    fn within(got: &Value, want: &Value, rtol: f64, atol: f64) -> bool {
        match (got, want) {
            (Value::Array(g), Value::Array(w)) => {
                g.len() == w.len() && g.iter().zip(w).all(|(g, w)| within(g, w, rtol, atol))
            }
            (Value::Number(g), Value::Number(w)) => match (g.as_f64(), w.as_f64()) {
                (Some(g), Some(w)) => (g - w).abs() <= atol + rtol * w.abs(),
                _ => false,
            },
            _ => false,
        }
    }
    let golden = spec["serialized"].as_str().unwrap_or_default();
    let Some(tol) = spec.get("tolerance") else {
        return serialized == golden;
    };
    let (Ok(got), Ok(want)) = (
        serde_json::from_str::<Value>(serialized),
        serde_json::from_str::<Value>(golden),
    ) else {
        return false;
    };
    let bound = |k: &str| tol.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    within(&got, &want, bound("rtol"), bound("atol"))
}

/// Subtract 1 from every component of a 2-D integer array (a 1-based neighbour
/// index table folded to the 0-based array backend).
fn fold_to_zero_based(arr: &Value) -> Result<Value, CadenceError> {
    let rows = arr
        .as_array()
        .ok_or_else(|| err("to_zero_based: expected a 2-D array"))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let cells = row
            .as_array()
            .ok_or_else(|| err("to_zero_based: expected an array of rows"))?;
        let mut orow = Vec::with_capacity(cells.len());
        for x in cells {
            let n = x
                .as_i64()
                .ok_or_else(|| err(format!("to_zero_based: non-integer component {x}")))?;
            orow.push(Value::from(n - 1));
        }
        out.push(Value::Array(orow));
    }
    Ok(Value::Array(out))
}

/// The canonical key of every face-local edge in the `(lo, hi)` endpoint
/// tables: `(min, max)` for an undirected edge, `(lo, hi)` as written for a
/// directed one. `distinct` then sorts by the §5.5 total order and drops
/// adjacent duplicates, identical to the determinism `edge_enumeration`
/// reference; `Key::try_from_json` rejects a float component (§5.5 rule 1).
fn edge_keys(face_lo: &Value, face_hi: &Value, mode: &str) -> Result<Vec<Key>, CadenceError> {
    let symmetric = mode == "undirected";
    let los = face_lo
        .as_array()
        .ok_or_else(|| err("edge_enumeration: face_lo must be a 2-D array"))?;
    let his = face_hi
        .as_array()
        .ok_or_else(|| err("edge_enumeration: face_hi must be a 2-D array"))?;
    let mut keys = Vec::new();
    for (f_lo, f_hi) in los.iter().zip(his.iter()) {
        let lo_cells = f_lo
            .as_array()
            .ok_or_else(|| err("edge_enumeration: face_lo row must be an array"))?;
        let hi_cells = f_hi
            .as_array()
            .ok_or_else(|| err("edge_enumeration: face_hi row must be an array"))?;
        for (lo, hi) in lo_cells.iter().zip(hi_cells.iter()) {
            let klo = Key::try_from_json(lo).map_err(|e| {
                err(format!(
                    "float component forbidden in a topology key (§5.5 rule 1): {e}"
                ))
            })?;
            let khi = Key::try_from_json(hi).map_err(|e| {
                err(format!(
                    "float component forbidden in a topology key (§5.5 rule 1): {e}"
                ))
            })?;
            let (a, b) = if symmetric && khi < klo {
                (khi, klo)
            } else {
                (klo, khi)
            };
            keys.push(Key::Tuple(vec![a, b]));
        }
    }
    Ok(keys)
}

/// Compute a single CONST-folded buffer and return its **canonical byte form**.
/// `label` is the buffer name (the default array key when `spec.array` is
/// absent); `spec` is the golden's per-buffer fold descriptor (`fold` kind +
/// optional `array`); `inputs` is the CONST-fold input block (the document
/// literals — the fixtures are value-free, so the values live in the manifest).
pub fn compute_fold(label: &str, spec: &Value, inputs: &Value) -> Result<String, CadenceError> {
    let kind = spec
        .get("fold")
        .and_then(|v| v.as_str())
        .ok_or_else(|| err(format!("buffer {label:?}: missing fold kind")))?;
    let input = |name: &str| {
        inputs
            .get(name)
            .ok_or_else(|| err(format!("buffer {label:?}: missing fold input {name:?}")))
    };
    let array_name = spec.get("array").and_then(|v| v.as_str()).unwrap_or(label);
    let mode = inputs
        .get("skolem")
        .and_then(|v| v.as_str())
        .unwrap_or("undirected");
    match kind {
        "to_zero_based" => Ok(canonical_serialize(&fold_to_zero_based(input(
            array_name,
        )?)?)),
        "identity" => Ok(canonical_serialize(input(array_name)?)),
        "edge_enumeration" => {
            let keys = edge_keys(input("face_lo")?, input("face_hi")?, mode)?;
            // The relational engine's canonical index-set serialiser distincts
            // and emits the §5.5.3 byte form directly.
            Ok(canonical_index_set_json(&keys))
        }
        "rank" => {
            let keys = edge_keys(input("face_lo")?, input("face_hi")?, mode)?;
            // Dense 0-based ids: each key's position in the `distinct` sequence.
            let ids: Vec<Value> = (0..distinct(&keys).len() as i64).map(Value::from).collect();
            Ok(canonical_serialize(&Value::Array(ids)))
        }
        other => Err(err(format!(
            "buffer {label:?}: unknown fold kind {other:?}"
        ))),
    }
}

// === High-level per-model partition (for the adapter + tests) =============

/// Annotated-node counts by derived class — the golden `class_summary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassSummary {
    /// `CONST` nodes.
    pub const_: u64,
    /// `DISCRETE` nodes.
    pub discrete: u64,
    /// `CONTINUOUS` nodes.
    pub continuous: u64,
}

impl ClassSummary {
    fn bump(&mut self, c: Cadence) {
        match c {
            Cadence::Const => self.const_ += 1,
            Cadence::Discrete => self.discrete += 1,
            Cadence::Continuous => self.continuous += 1,
        }
    }

    /// The `{"const":_, "discrete":_, "continuous":_}` wire form.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "const": self.const_,
            "discrete": self.discrete,
            "continuous": self.continuous,
        })
    }
}

/// A materialization point: where the frontier cut fires (§5.7.4). Either an
/// `expr_edge` cadence drop inside a hot/per-event RHS, or an `output_buffer` —
/// a top-level CONST equation whose entire output folds into the artifact.
#[derive(Debug, Clone)]
pub struct MaterializationPoint {
    /// A human label (the node `id` or LHS target), if derivable.
    pub label: Option<String>,
    /// `"expr_edge"` or `"output_buffer"`.
    pub kind: &'static str,
    /// The cadence drop, e.g. `"const->continuous"` / `"const->artifact"`.
    pub threshold: String,
}

/// The partition of one model: the class summary, the materialization-point set,
/// and the hot-tree / per-event-handler emptiness (§5.7.5 three execution
/// outputs). Guards (§5.7.6) are checked during [`partition_model`]; a violation
/// is an `Err`.
#[derive(Debug, Clone)]
pub struct Partition {
    /// Annotated-node class counts.
    pub class_summary: ClassSummary,
    /// Where the frontier cut fires.
    pub materialization_points: Vec<MaterializationPoint>,
    /// `true` iff no equation contributes a per-step (`CONTINUOUS`) term.
    pub hot_tree_empty: bool,
    /// `true` iff nothing is event-driven (`DISCRETE`).
    pub event_handler_empty: bool,
}

/// Best-effort label for a top-level output buffer: the producing node `id`, or
/// the LHS target variable name.
fn output_label(eq: &Value, rhs: &Map<String, Value>) -> Option<String> {
    if let Some(id) = rhs.get("id").and_then(|v| v.as_str()) {
        return Some(id.to_string());
    }
    // LHS `index(var, …)` → the target variable name.
    let lhs = eq.get("lhs")?;
    let args = lhs.get("args").and_then(|v| v.as_array())?;
    args.first().and_then(|v| v.as_str()).map(str::to_string)
}

/// Does this equation write an ARRAY? A materialization point is a buffer, so a
/// scalar-valued equation is not one (§5.7.4). The test is the LHS target's
/// DECLARED shape: an equation writing `edge_exists[e]` over `["edges"]` is a
/// buffer; one writing the scalar `geom` is a literal fold.
fn lhs_target_is_arrayed(eq: &Value, model: &Value) -> bool {
    let Some(lhs) = eq.get("lhs") else {
        return false;
    };
    let target = match lhs {
        Value::String(name) => Some(name.as_str()),
        _ => lhs
            .get("args")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str()),
    };
    let Some(target) = target else {
        // An anonymous / expression LHS: keep the pre-1.0.0 behaviour and treat
        // the output as a buffer.
        return true;
    };
    model
        .get("variables")
        .and_then(|v| v.get(target))
        .and_then(|v| v.get("shape"))
        .and_then(|v| v.as_array())
        .is_some_and(|s| !s.is_empty())
}

/// Attach the document's top-level `data_sources` and `index_sets` to a model
/// object so the model-scoped passes see them. The loader-seeded cadence
/// refinement (§5.7.2) resolves a `discrete` variable's `data_ingest` source
/// loader (DISCRETE if it has `temporal`, else CONST); the acyclic-index-set
/// guard ([`assert_acyclic_index_sets`]) resolves derived-set `from_faq` edges.
/// The `index_sets` registry is document-scoped (a single registry shared by
/// all models, a sibling of `models`), so it is merged down here.
/// Returns a clone of `model` with the two registries inserted; a registry the
/// document does not declare — or that the model already carries — is left
/// unchanged.
pub fn model_with_loaders(model: &Value, doc: &Value) -> Value {
    let mut model = model.clone();
    if let Value::Object(map) = &mut model {
        if let Some(loaders) = doc.get("data_sources") {
            map.entry("data_sources".to_string())
                .or_insert_with(|| loaders.clone());
        }
        if let Some(index_sets) = doc.get("index_sets") {
            map.entry("index_sets".to_string())
                .or_insert_with(|| index_sets.clone());
        }
    }
    model
}

/// Run the cadence-partition pass over one model: classify every annotated node,
/// derive the materialization frontier (both thresholds), check the guards
/// (expect-cadence agreement, no `CONTINUOUS` relational, acyclic `≤DISCRETE`
/// graph), and report the three execution outputs' emptiness. The model is the
/// inner `models.<name>` object (use [`model_with_loaders`] to attach the
/// document's `data_sources` first when the model reads loader-seeded variables).
pub fn partition_model(model: &Value) -> Result<Partition, CadenceError> {
    // A model as written may spell its references `apply_expression_template`
    // (esm-spec §9.6.12): it is read as a load reads it.
    let read;
    let model = match crate::old_spellings::read_silently(model) {
        Some(v) => {
            read = v;
            &read
        }
        None => model,
    };
    let empty = Vec::new();
    let equations = model
        .get("equations")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);

    // ONE context for the whole pass: the §6.3.1 classification, the observed
    // definitions it resolves through, and the memo those recursions share.
    let mut ctx = Ctx::new(model)?;

    // Guard 3 (author assertions) — collect all mismatches, fail if any.
    let mut problems = Vec::new();
    for eq in equations {
        if let Some(rhs) = eq.get("rhs") {
            let loops = left_hand_loops(eq);
            ctx.check_expect_cadence(rhs, &loops, &mut problems)?;
        }
    }
    if !problems.is_empty() {
        return Err(err(problems.join("; ")));
    }

    // Guard 2 (no CONTINUOUS relational on the hot path) + guard 1 (acyclic).
    for eq in equations {
        if let Some(rhs) = eq.get("rhs") {
            let loops = left_hand_loops(eq);
            ctx.assert_no_continuous_relational(rhs, &loops)?;
        }
    }
    assert_acyclic_index_sets(model)?;

    let mut class_summary = ClassSummary::default();
    let mut materialization_points = Vec::new();
    let mut hot_tree_empty = true;

    for eq in equations {
        let Some(rhs) = eq.get("rhs") else { continue };
        let Value::Object(rhs_map) = rhs else {
            continue;
        };

        let loops = left_hand_loops(eq);
        ctx.tally_classes(rhs, &loops, &mut class_summary)?;
        if ctx.has_continuous(rhs, &loops)? {
            hot_tree_empty = false;
        }

        // expr-edge frontier (cadence drops inside the RHS). Empty for a CONST
        // root — there is nothing below `const`.
        let mut edges = Vec::new();
        ctx.materialization_frontier(rhs, &loops, &mut edges)?;
        for e in edges {
            materialization_points.push(MaterializationPoint {
                label: e.op.clone(),
                kind: "expr_edge",
                threshold: e.threshold,
            });
        }

        // A top-level CONST equation folds entirely into the artifact: its
        // output is a `const->artifact` BUFFER (§5.7.5 output 1). DISCRETE /
        // CONTINUOUS roots are the per-event handler / hot tree, handled by the
        // expr-edge frontier above.
        //
        // A buffer is an ARRAY. A CONST equation defining a SCALAR — a
        // state-free observed like `geom = dx*dx` — inlines as a literal
        // instead, exactly as §5.7.4 says a bare scalar-constant leaf does; it
        // is a fold, not a materialization point.
        if lhs_target_is_arrayed(eq, model) && ctx.classify(rhs, &loops)? == Cadence::Const {
            materialization_points.push(MaterializationPoint {
                label: output_label(eq, rhs_map),
                kind: "output_buffer",
                threshold: "const->artifact".to_string(),
            });
        }
    }

    // The per-event handler exists to recompute the buffers cut at the DISCRETE
    // threshold (§5.7.5 output 2), so it is empty iff no materialization point
    // fires there.
    //
    // A DISCRETE-classified node alone is NOT enough. `observed_leaf_seeds`
    // pins this: its `k_scaled` observed classifies DISCRETE (it reads a
    // discrete parameter) but never feeds a higher-cadence parent, so there is
    // no buffer for a handler to refill and nothing for it to do.
    let event_handler_empty = !materialization_points
        .iter()
        .any(|m| m.threshold.starts_with("discrete"));

    Ok(Partition {
        class_summary,
        materialization_points,
        hot_tree_empty,
        event_handler_empty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MIXED: &str = include_str!("../../../tests/valid/cadence/mixed_stencil.esm");
    const TOPOLOGY: &str = include_str!("../../../tests/valid/cadence/pure_topology.esm");
    const POINTWISE: &str = include_str!("../../../tests/valid/cadence/pure_pointwise.esm");

    fn model(fixture: &str, name: &str) -> Value {
        let doc: Value = serde_json::from_str(fixture).expect("fixture parses");
        doc["models"][name].clone()
    }

    fn thresholds(p: &Partition) -> Vec<String> {
        let mut t: Vec<String> = p
            .materialization_points
            .iter()
            .map(|m| m.threshold.clone())
            .collect();
        t.sort();
        t
    }

    #[test]
    fn mixed_stencil_classes_and_frontier() {
        let m = model(MIXED, "MixedStencilDiffusion");
        let p = partition_model(&m).expect("partition");
        assert_eq!(
            p.class_summary,
            ClassSummary {
                const_: 2,
                discrete: 1,
                continuous: 6
            }
        );
        // The gather splits: nbr + coeff fold at CONST->CONTINUOUS, Kdiff
        // materialises at DISCRETE->CONTINUOUS.
        assert_eq!(
            thresholds(&p),
            vec![
                "const->continuous",
                "const->continuous",
                "discrete->continuous"
            ]
        );
        assert!(!p.hot_tree_empty);
        assert!(!p.event_handler_empty);
    }

    #[test]
    fn pure_topology_all_const_empty_hot_tree() {
        let m = model(TOPOLOGY, "PureTopologyEdges");
        let p = partition_model(&m).expect("partition");
        assert_eq!(
            p.class_summary,
            ClassSummary {
                const_: 4,
                discrete: 0,
                continuous: 0
            }
        );
        assert_eq!(thresholds(&p), vec!["const->artifact", "const->artifact"]);
        assert!(p.hot_tree_empty);
        assert!(p.event_handler_empty);
    }

    #[test]
    fn pure_pointwise_all_continuous_no_materialization() {
        let m = model(POINTWISE, "PurePointwiseForcing");
        let p = partition_model(&m).expect("partition");
        assert_eq!(
            p.class_summary,
            ClassSummary {
                const_: 0,
                discrete: 0,
                continuous: 6
            }
        );
        assert!(p.materialization_points.is_empty());
        assert!(!p.hot_tree_empty);
        assert!(p.event_handler_empty);
    }

    #[test]
    fn gather_split_is_independent_of_the_array() {
        // index(u, index(nbr,i,k)): outer load CONTINUOUS, inner topology CONST.
        let m = model(MIXED, "MixedStencilDiffusion");
        let outer = json!({
            "op": "index",
            "args": ["u", {"op": "index", "args": ["nbr", "i", "k"]}]
        });
        let inner = json!({"op": "index", "args": ["nbr", "i", "k"]});
        assert_eq!(classify(&outer, &m).unwrap(), Cadence::Continuous);
        assert_eq!(classify(&inner, &m).unwrap(), Cadence::Const);
    }

    #[test]
    fn loader_temporal_seeds_discrete_no_temporal_seeds_const() {
        // §5.7.2 / RFC pure-io-data-loaders §4.6: a discrete variable fed by a
        // `data_ingest` refresh resolves through its source loader's `temporal`
        // block — DISCRETE when the loader is time-varying, CONST (folds at bind)
        // when it is not. The SAME variable declaration; only the loader differs.
        let variables = json!({
            "c": {"type": "unknown", "shape": ["cells"]},
            "bc": {"type": "parameter", "shape": ["cells"],
                         "update": {"kind": "data", "source": "bc_loader", "from": {"file_variable": "F"}}}
        });
        let bc = json!({"op": "index", "args": ["bc", "i"]});

        // Loader WITH temporal → DISCRETE (refreshes on each ingest).
        let with_temporal = json!({
            "variables": variables.clone(),
            "data_sources": {"bc_loader": {"kind": "grid", "temporal": {"frequency": "PT6H"}}}
        });
        assert_eq!(classify(&bc, &with_temporal).unwrap(), Cadence::Discrete);

        // Loader WITHOUT temporal → CONST (non-time-varying, folds at bind).
        let no_temporal = json!({
            "variables": variables.clone(),
            "data_sources": {"bc_loader": {"kind": "static"}}
        });
        assert_eq!(classify(&bc, &no_temporal).unwrap(), Cadence::Const);

        // No loaders attached / unresolvable source → keeps the declared DISCRETE
        // seed (the conservative default).
        let bare = json!({ "variables": variables });
        assert_eq!(classify(&bc, &bare).unwrap(), Cadence::Discrete);
    }

    #[test]
    fn model_with_loaders_attaches_top_level_loaders() {
        let doc = json!({
            "models": {"M": {"variables": {}, "equations": []}},
            "data_sources": {"bc_loader": {"kind": "static"}}
        });
        let model = model_with_loaders(&doc["models"]["M"], &doc);
        assert!(
            model
                .get("data_sources")
                .and_then(|l| l.get("bc_loader"))
                .is_some()
        );
        // A document with no loaders leaves the model untouched.
        let doc2 = json!({ "models": {"M": {"variables": {}}} });
        let model2 = model_with_loaders(&doc2["models"]["M"], &doc2);
        assert!(model2.get("data_sources").is_none());
    }

    #[test]
    fn const_folds_are_byte_identical_to_golden() {
        // mixed_stencil: nbr_idx (to_zero_based), coeff (identity).
        let nbr = json!([[2, 4, 1], [3, 1, 2], [4, 2, 3], [1, 3, 4]]);
        let coeff = json!([[1, 1, 0], [1, 1, 0], [1, 1, 0], [1, 1, 0]]);
        let inputs = json!({ "nbr": nbr, "coeff": coeff });
        assert_eq!(
            compute_fold(
                "nbr_idx",
                &json!({"fold": "to_zero_based", "array": "nbr"}),
                &inputs
            )
            .unwrap(),
            "[[1,3,0],[2,0,1],[3,1,2],[0,2,3]]"
        );
        assert_eq!(
            compute_fold("coeff", &json!({"fold": "identity"}), &inputs).unwrap(),
            "[[1,1,0],[1,1,0],[1,1,0],[1,1,0]]"
        );

        // pure_topology: edges (edge_enumeration), edge_dense_id (rank).
        let topo = json!({
            "face_lo": [[1, 2, 3], [3, 2, 4]],
            "face_hi": [[2, 3, 1], [2, 4, 3]],
            "skolem": "undirected"
        });
        assert_eq!(
            compute_fold("edges", &json!({"fold": "edge_enumeration"}), &topo).unwrap(),
            "[[1,2],[1,3],[2,3],[2,4],[3,4]]"
        );
        assert_eq!(
            compute_fold("edge_dense_id", &json!({"fold": "rank"}), &topo).unwrap(),
            "[0,1,2,3,4]"
        );
    }

    #[test]
    fn guards_pass_on_the_good_fixtures() {
        for (fx, name) in [
            (MIXED, "MixedStencilDiffusion"),
            (TOPOLOGY, "PureTopologyEdges"),
            (POINTWISE, "PurePointwiseForcing"),
        ] {
            let m = model(fx, name);
            // partition_model runs every guard; a false positive would Err here.
            partition_model(&m).expect("guards must not reject a valid fixture");
        }
    }

    // --- Negative controls (mirror run-cadence-conformance.py _negative_controls) ---

    #[test]
    fn neg_wrong_expect_cadence_is_flagged() {
        // Flip the CONST coeff gather to `continuous`: the derived class (const)
        // now disagrees with the assertion.
        let mut m = model(MIXED, "MixedStencilDiffusion");
        let coeff_node = &mut m["equations"][0]["rhs"]["expr"]["args"][1]["args"][0];
        assert_eq!(coeff_node["expect_cadence"], json!("const"));
        coeff_node["expect_cadence"] = json!("continuous");
        let mut problems = Vec::new();
        check_expect_cadence(&m["equations"][0]["rhs"], &m, &mut problems).unwrap();
        assert!(
            !problems.is_empty(),
            "a wrong expect_cadence must be flagged"
        );
    }

    #[test]
    fn neg_continuous_relational_is_rejected() {
        // A distinct aggregate whose key reads state `u` classifies CONTINUOUS.
        let bad = json!({
            "variables": {"u": {"type": "unknown"}, "lo": {"type": "parameter"}},
            "index_sets": {"faces": {"kind": "interval", "size": 4}},
            "equations": [{
                "lhs": {"op": "index", "args": ["edge_exists", "e"]},
                "rhs": {
                    "op": "faq", "distinct": true, "semiring": "bool_and_or",
                    "output_idx": ["e"], "ranges": {"f": {"from": "faces"}},
                    "key": {"op": "index", "args": ["u", "f"]},
                    "expr": {"op": "true", "args": []}
                }
            }]
        });
        let rhs = &bad["equations"][0]["rhs"];
        assert!(
            assert_no_continuous_relational(rhs, &bad).is_err(),
            "guard 2 must reject a state-dependent distinct"
        );
    }

    #[test]
    fn neg_from_faq_cycle_is_rejected() {
        let cyclic = json!({
            "variables": {},
            "index_sets": {
                "setA": {"kind": "derived", "from_faq": "nodeA"},
                "setB": {"kind": "derived", "from_faq": "nodeB"}
            },
            "equations": [
                {"lhs": {"op": "index", "args": ["a", "x"]},
                 "rhs": {"op": "faq", "id": "nodeA", "distinct": true,
                         "semiring": "bool_and_or", "output_idx": ["x"],
                         "ranges": {"y": {"from": "setB"}},
                         "expr": {"op": "true", "args": []}}},
                {"lhs": {"op": "index", "args": ["b", "x"]},
                 "rhs": {"op": "faq", "id": "nodeB", "distinct": true,
                         "semiring": "bool_and_or", "output_idx": ["x"],
                         "ranges": {"y": {"from": "setA"}},
                         "expr": {"op": "true", "args": []}}}
            ]
        });
        assert!(
            assert_acyclic_index_sets(&cyclic).is_err(),
            "guard 1 must reject a from_faq cycle"
        );
    }

    #[test]
    fn neg_float_topology_key_is_rejected() {
        let topo = json!({"face_lo": [[1.5]], "face_hi": [[2]], "skolem": "undirected"});
        assert!(
            compute_fold("edges", &json!({"fold": "edge_enumeration"}), &topo).is_err(),
            "a float topology key must be rejected (§5.5 rule 1)"
        );
    }
}
