//! Build-time value-equality (`join.on`) resolution for `faq` /
//! `faq` nodes — the M2 core of RFC `semiring-faq-unified-ir` §5.3, under
//! the cross-binding determinism contract of §5.7 / `CONFORMANCE_SPEC.md` §5.5.
//!
//! `join.on` adds combination of factors by **value equality of key columns**
//! (an inner equi-join), subsuming ESI `join` and making connectivity gathers
//! first-class instead of a positional einsum on a shared index. The relational
//! semantics are fixed, not implementation-defined (§5.3):
//!
//! - **Inner only.** A combined ⊗-product term exists only for index
//!   combinations whose key columns are equal on *every* listed pair. An
//!   unmatched row contributes nothing — the additive identity `0̄` (§5.1) — so
//!   it adds zero to a `sum_product` aggregate and leaves a `min_sum` at `+∞`.
//! - **Many-to-many is defined.** A key occurring `m` times left and `n` times
//!   right yields all `m·n` combined tuples, each one ⊗-term into the enclosing
//!   ⊕-reduction. This is categorical disaggregation (ESI), specified — not an
//!   error to guard against.
//! - **Exact-equality keys only.** Keys are integer IDs or categorical members
//!   (strings compared by Unicode code point). **Floats are forbidden in keys**
//!   ([`JoinKey::from_json`] rejects them), for the same reason floats are
//!   forbidden in Skolem keys: equality is not portable across bindings.
//! - **Null / missing keys.** A null/absent key column makes a row unmatchable
//!   (it joins to nothing → `0̄`); nulls never compare equal, not even to each
//!   other. Emitting `null` *into* a key column is a build-time error.
//!
//! **Determinism (§5.7 rule 5).** Hashing may bucket only; the emitted result
//! MUST be **sorted by the canonical key**, never hash-iteration / first-seen
//! order. Codes here are assigned by rank in the sorted union of a key pair's
//! distinct values ([`JoinKey`] total order), so the equality classes are
//! independent of input order, duplicates, and declared member order. The ⊕ used
//! to combine matched terms is associative + commutative for every registry
//! semiring, so input and parallel order cannot change a reduced value. (The
//! runtime value-equality equi-join / group-by kernel proper lives in
//! [`crate::relational`]; this module lowers a build-time `join.on` to a coded
//! `filter` gate.)
//!
//! **Build-time, same artifact.** Like [`crate::faq::resolve_aggregate_ranges`],
//! [`resolve_aggregate_joins`] runs once on an owned model — **before** range
//! resolution, while each range still carries its `{ "from": <index set> }`
//! linkage — and classifies every `[left, right]` key pair:
//!
//! - **Degenerate positional (no-op).** Both keys resolve to the *same* loop
//!   symbol — e.g. `["src", "sourceType"]`, where `sourceType` is the set `src`
//!   draws `{from}` (the common dense-categorical disaggregation, §7.2). The
//!   dense einsum already combines those factors positionally, so resolution is
//!   a structural no-op and evaluation stays byte-identical to the no-join form.
//! - **Data-derived value-equality.** The keys resolve to two *distinct* loop
//!   symbols — `["i", "j"]` over two categorical sets with duplicate members, or
//!   a pair of genuine **data columns** (`["srcTypeID", "tgtTypeID"]`, each a
//!   declared 1-D variable whose shape index set names one of the node's
//!   ranges — the MOVES/NONROAD shape, and the normal case). Resolution is
//!   TWO-SIDED:
//!   * a member-value-equality predicate is ANDed into the node's `filter`, so
//!     every evaluation path — the reference evaluator's whole-array and
//!     per-cell walks, the tape — stays correct with no new value-equality
//!     path of its own. For a loop-symbol pair the two sides are dense-coded
//!     by rank in the sorted union of their distinct values (same equality
//!     classes, independent of declared member order); for a data column the predicate reads the column directly
//!     (`index(col, sym)`).
//!   * an [`OnGate`] — the resolved key columns and the two loop symbols — is
//!     ATTACHED to the surviving `join` clause so the evaluator can build the
//!     match set once and let it **DRIVE enumeration**, exactly as a
//!     `join.overlap` gate does (CONFORMANCE_SPEC.md §5.5.8). Without it the
//!     contraction is an `O(N·M)` nested loop that merely *tests* equality; with
//!     it the cost is `O(|matches|·∏ungated)`. The filter is then a redundant
//!     re-check on the driven leaves — the same relationship §5.5.6 gives the
//!     overlap gate's narrow phase — which is what makes the driver a pure
//!     optimisation, verifiable by differential testing against the undriven
//!     path.
//! - **Unresolvable.** The `left` key names neither a loop symbol of this node,
//!   nor an index set one of its ranges draws from, nor a declared 1-D variable
//!   over such an index set; rejected with a clear error rather than silently
//!   mis-combined.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::compile_error::CompileError;
use crate::dependency::Reads;
use crate::faq::is_faq_op;
use crate::types::{Expr, ExpressionNode, IndexSet, JoinClause, Model, RangeSpec};

/// The code an overlap join's envelope refusal carries (Julia's
/// `E_TREEWALK_JOIN_OVERLAP`; CONFORMANCE_SPEC §5.5.6).
pub(crate) const JOIN_OVERLAP: &str = "E_TREEWALK_JOIN_OVERLAP";

/// One component of a join / group-by key. Exact-equality types only (§5.3):
/// an integer ID or a categorical member. **Floats are forbidden in keys**
/// (§5.7 rule 1) — they never reach this enum; [`JoinKey::from_json`] rejects
/// them at the boundary.
///
/// The derived [`Ord`] **is** the normative total order (§5.5.1 rule 1):
/// integers compare by value, strings by Rust `str` order which for valid UTF-8
/// is Unicode code-point order (equivalently UTF-8 byte order), *not* locale
/// collation — so `"B"` (U+0042) < `"Z"` (U+005A) < `"a"` (U+0061), which a
/// case-insensitive locale would wrongly interleave. The variant order pins the
/// cross-type tiebreak (`Int` before `Cat`); in practice a given key column is
/// homogeneous, but a defined total order must still be total.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JoinKey {
    /// An integer index / categorical-by-id key component.
    Int(i64),
    /// A categorical member, compared by Unicode code point (UTF-8 byte order).
    Cat(String),
}

/// Why a JSON value cannot be a join key (§5.3 / §5.7 rule 1).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum KeyError {
    /// A floating-point component — forbidden: equality is not portable across
    /// bindings (a `5.0` repr is platform-dependent). Carries the offending value.
    #[error("floating-point member {0} cannot be a join key")]
    Float(f64),
    /// A `null` / missing component emitted *into* a key column — a build-time
    /// error (§5.3: not silently dropped).
    #[error("null member cannot be a join key")]
    Null,
    /// A non-scalar (array / object) component, which cannot be an equality key.
    #[error("non-scalar member cannot be a join key")]
    NonScalar,
}

impl JoinKey {
    /// Project a JSON scalar into a [`JoinKey`], enforcing the §5.7 rule-1 key
    /// type discipline. Integers and strings pass; a JSON `null` is a
    /// build-time error ([`KeyError::Null`]); a genuine float is rejected
    /// ([`KeyError::Float`]) rather than silently bucketed on a
    /// platform-dependent representation. A JSON bool maps to `Int(0/1)` — a
    /// categorical 0/1 id, matching the reference primitives (Python treats
    /// `bool` as an `int` subclass).
    ///
    /// Note a JSON `5.0` (any number carrying a fractional/exponent token) is a
    /// float and is rejected, while `5` is an integer and yields `Int(5)` — the
    /// same integer-vs-float distinction the canonical number tokenizer draws.
    pub fn from_json(v: &Value) -> Result<JoinKey, KeyError> {
        match v {
            Value::Null => Err(KeyError::Null),
            Value::Bool(b) => Ok(JoinKey::Int(i64::from(*b))),
            Value::Number(n) => match n.as_i64() {
                Some(i) => Ok(JoinKey::Int(i)),
                // Not representable as an i64 ⇒ it is a float token (or an
                // out-of-range integer); either way it is not a portable
                // exact-equality key.
                None => Err(KeyError::Float(n.as_f64().unwrap_or(f64::NAN))),
            },
            Value::String(s) => Ok(JoinKey::Cat(s.clone())),
            Value::Array(_) | Value::Object(_) => Err(KeyError::NonScalar),
        }
    }
}

/// Where one side of a resolved `on` key pair gets its key VALUES.
///
/// The two arms are the two legible spellings of a join key (§5.3): an
/// **iterated index** whose values are the declared members of the index set it
/// draws from (known at build time), and a genuine **data column** — a declared
/// 1-D variable over that same index set, which is how MOVES/NONROAD spells
/// every join (one table's `sourceTypeID` column against another's). Encoding a
/// key column as a categorical index set whose members ARE the key values is a
/// workable fallback, but it transcribes data into the schema; the legible form
/// needs the column itself, so both are first-class here.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyColumn {
    /// Build-time constant key values: `positions[k]` is a value the loop symbol
    /// takes, and `values[k]` is that position's key. Positions are the symbol's
    /// own values (a categorical / index-set range is `1..=N`, a bare interval
    /// range `[lo, hi]` is `lo..=hi`), matching the enumeration bindings.
    Const {
        /// The loop symbol's values, ascending.
        positions: Vec<i64>,
        /// The key value at each position, in the same order.
        values: Vec<JoinKey>,
    },
    /// A declared 1-D data column read at evaluation time; position `p`
    /// (1-based) is `column[p]`. Kept as a NAME, not a value list: the column is
    /// data, not schema.
    Column(String),
}

/// A resolved value-equality (`on`) join gate: the two loop symbols the clause
/// gates and, per listed key pair, the key column that supplies each side's
/// values. The structural mirror of [`crate::types::OverlapClause`]'s
/// `sym_src` / `sym_tgt` (CONFORMANCE_SPEC.md §5.5.6 / §5.5.8), and like those it
/// is resolved at build time and is NOT part of the wire form.
/// When both sides use the same symbol, the resolved columns are retained for
/// validation and the filter handles row selection.
///
/// A multi-pair `on` clause (a **composite key**) resolving to the same symbol
/// pair collapses into ONE gate carrying one column per pair; the evaluator
/// combines them into one composite key, the tuple of the column values in
/// column order ([`crate::relational::Key::Tuple`]), so a `[["a1","b1"],["a2","b2"]]` clause matches iff BOTH pairs agree —
/// the inner-join semantics of §5.3, not two independent gates.
#[derive(Debug, Clone, PartialEq)]
pub struct OnGate {
    /// A process-unique id, so the evaluator can memoize this gate's match set
    /// without hashing its (potentially large) key columns on every lookup.
    pub id: u64,
    /// The loop symbol the LEFT key columns run over.
    pub sym_l: String,
    /// The loop symbol the RIGHT key columns run over.
    pub sym_r: String,
    /// One left-side key column per listed key pair.
    pub cols_l: Vec<KeyColumn>,
    /// One right-side key column per listed key pair, positionally paired with
    /// [`Self::cols_l`].
    pub cols_r: Vec<KeyColumn>,
}

impl OnGate {
    /// The names of this gate's DATA key columns, left then right. A
    /// [`KeyColumn::Const`] carries values rather than a reference and is
    /// skipped.
    pub(crate) fn data_column_names(&self) -> impl Iterator<Item = &String> {
        self.cols_l
            .iter()
            .chain(&self.cols_r)
            .filter_map(|c| match c {
                KeyColumn::Column(name) => Some(name),
                KeyColumn::Const { .. } => None,
            })
    }

    /// This gate with every DATA-COLUMN name rewritten by `f` — the resolved
    /// mirror of the namespacing / `variable_map` renaming a flattener applies
    /// to the wire-form `on` names (CONFORMANCE_SPEC.md §5.5.6 "Join names are
    /// REFERENCES"). A [`KeyColumn::Const`] carries values, not a reference, so
    /// it is left alone, as are the loop symbols (which the node BINDS).
    ///
    /// Resolution runs after flattening in the standard pipeline, so in practice
    /// this maps `None`; it exists so the two orders agree.
    pub fn map_column_names(&self, f: impl Fn(&String) -> String) -> OnGate {
        let map = |cols: &Vec<KeyColumn>| -> Vec<KeyColumn> {
            cols.iter()
                .map(|c| match c {
                    KeyColumn::Column(n) => KeyColumn::Column(f(n)),
                    other => other.clone(),
                })
                .collect()
        };
        OnGate {
            id: self.id,
            sym_l: self.sym_l.clone(),
            sym_r: self.sym_r.clone(),
            cols_l: map(&self.cols_l),
            cols_r: map(&self.cols_r),
        }
    }
}

impl JoinClause {
    /// This clause with `f` applied to every VARIABLE REFERENCE it carries as a
    /// plain string (CONFORMANCE_SPEC §5.5.6): each `on` key column, each
    /// `overlap` envelope factor, and the data-column names of a resolved
    /// `on_gate`. The clause's loop symbols (`syms`, `overlap.sym_src` /
    /// `sym_tgt`, the gate's two gated symbols) are binders of the node, not
    /// references, and are kept as they are.
    pub(crate) fn map_reference_names(&self, f: impl Fn(&String) -> String) -> JoinClause {
        JoinClause {
            on: self.on.iter().map(|[l, r]| [f(l), f(r)]).collect(),
            syms: self.syms.clone(),
            overlap: self.overlap.as_ref().map(|ov| crate::types::OverlapClause {
                src_env: ov.src_env.iter().map(&f).collect(),
                tgt_env: ov.tgt_env.iter().map(&f).collect(),
                eps: ov.eps,
                sym_src: ov.sym_src.clone(),
                sym_tgt: ov.sym_tgt.clone(),
            }),
            on_gate: self.on_gate.as_ref().map(|g| g.map_column_names(&f)),
        }
    }
}

/// Source of [`OnGate::id`]. A gate is resolved once per node per build, and the
/// id only ever has to distinguish gates *within* one process's evaluator cache.
static NEXT_GATE_ID: AtomicU64 = AtomicU64::new(1);

fn next_gate_id() -> u64 {
    NEXT_GATE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Resolve every `join.on` clause in `model` (RFC §5.3), in place. Call once on
/// an owned model **before** [`crate::faq::resolve_aggregate_ranges`], so
/// each aggregate range still carries its `{ "from": <index set> }` linkage and
/// the join key columns' member values can be read. The `index_sets`
/// registry is document-scoped (one registry shared by all models), so it is
/// passed in explicitly.
///
/// Each `[left, right]` key pair is classified (see the module docs): a pair
/// resolving to one loop symbol is a positional no-op, a pair over two distinct
/// loop symbols is lowered into a member-value-equality `filter`, and a pair
/// whose `left` names no loop symbol is an unsupported data-column join.
pub fn resolve_aggregate_joins(
    model: &mut Model,
    index_sets: &HashMap<String, IndexSet>,
    declared_shapes: impl FnOnce(&Model) -> HashMap<String, Vec<String>>,
) -> Result<(), CompileError> {
    if !model_contains_join(model) {
        return Ok(());
    }
    let var_shapes = &declared_shapes(model);
    for eq in &mut model.equations {
        resolve_expr_joins(&mut eq.lhs, index_sets, var_shapes)?;
        resolve_expr_joins(&mut eq.rhs, index_sets, var_shapes)?;
    }
    if let Some(init_eqs) = &mut model.initialization_equations {
        for eq in init_eqs {
            resolve_expr_joins(&mut eq.lhs, index_sets, var_shapes)?;
            resolve_expr_joins(&mut eq.rhs, index_sets, var_shapes)?;
        }
    }
    // Parameter-update expressions are the only Expressions still carried on a
    // variable from esm 1.0.0; an unknown's definition is an equation, lowered
    // above.
    for var in model.variables.values_mut() {
        var.try_for_each_expression_mut(&mut |expr| {
            resolve_expr_joins(expr, index_sets, var_shapes)
        })?;
    }
    Ok(())
}

/// Resolve every `join` clause in ONE expression tree (the per-expression door
/// into the same lowering [`resolve_aggregate_joins`] applies model-wide).
///
/// The build-time observed pipeline (`crate::prepare`) evaluates each observed's
/// defining expression directly rather than compiling a model, so it has no
/// `Model` to hand to [`resolve_aggregate_joins`] — but it needs the identical
/// resolution, and for the identical reason the overlap pass runs there: the
/// ranges still carry their `{ "from": <index set> }` linkage here, and
/// `eval_observed` erases it on its own clone. Without this an observed's
/// `join.on` reached the evaluator unresolved, contributing NEITHER the
/// equality `filter` nor the gate — i.e. an unfiltered full product.
pub fn resolve_expr_joins(
    expr: &mut Expr,
    index_sets: &HashMap<String, IndexSet>,
    var_shapes: &HashMap<String, Vec<String>>,
) -> Result<(), CompileError> {
    resolve_overlap_syms_expr(expr, var_shapes)?;
    lower_expr_joins(expr, index_sets, var_shapes)
}

/// `true` iff any node in `e`'s subtree carries a `join` clause. The
/// sharing-aware gate for [`lower_expr_joins`]: after load-time interning
/// (`crate::intern`) operator payloads are shared `Arc`s, and a mutable
/// descent copy-on-write splits every node it touches — so a join-free
/// subtree (every subtree of a §9.7-expanded discretization) must be left
/// alone entirely, not walked mutably.
/// Whether any expression of `model` [`resolve_aggregate_joins`] lowers
/// carries a `join` clause.
fn model_contains_join(model: &Model) -> bool {
    let eqs = model
        .equations
        .iter()
        .chain(model.initialization_equations.iter().flatten());
    let mut found = false;
    for eq in eqs {
        found = found || contains_join(&eq.lhs) || contains_join(&eq.rhs);
    }
    for var in model.variables.values() {
        var.for_each_expression(&mut |expr| found = found || contains_join(expr));
    }
    found
}

fn contains_join(e: &Expr) -> bool {
    match e {
        Expr::Operator(node) => node.join.is_some() || node.any_child(&mut contains_join),
        _ => false,
    }
}

/// Recursively lower `join` clauses on a node and all its children.
fn lower_expr_joins(
    expr: &mut Expr,
    index_sets: &HashMap<String, IndexSet>,
    var_shapes: &HashMap<String, Vec<String>>,
) -> Result<(), CompileError> {
    // Sharing-aware gate: only branches actually containing a `join` clause
    // are descended (and thereby copy-on-write split); see `contains_join`.
    if !contains_join(expr) {
        return Ok(());
    }
    let Some(node) = expr.node_mut() else {
        return Ok(());
    };

    if node.join.is_some() {
        lower_node_joins(node, index_sets, var_shapes)?;
    }

    // Recurse into every expression-bearing child via the canonical walker
    // (args, lower, upper, expr, filter, values, axes, key, bindings) so a
    // `join`-bearing aggregate nested in a grouping `key` or a template
    // `bindings` value is lowered too — not just the hand-picked subset this
    // used to enumerate (bug D: `key`/`bindings` were skipped, leaving a `join`
    // clause in the typed IR). The first lowering error propagates.
    node.try_for_each_child_mut(&mut |child| lower_expr_joins(child, index_sets, var_shapes))
}

/// Classify and lower one aggregate node's join clauses (see the module docs):
/// each data-derived pair becomes a member-value-equality predicate ANDed into
/// the node `filter` **and** contributes to an [`OnGate`] retained on the node
/// for the evaluator to drive enumeration from; positional pairs are dropped as
/// no-ops.
fn lower_node_joins(
    node: &mut ExpressionNode,
    index_sets: &HashMap<String, IndexSet>,
    var_shapes: &HashMap<String, Vec<String>>,
) -> Result<(), CompileError> {
    if !is_faq_op(&node.op) {
        return Err(CompileError::build_err(format!(
            "`join` is only valid on an aggregate/faq node, but appears on op '{}' \
             (RFC semiring-faq-unified-ir §5.3)",
            node.op
        )));
    }

    let joins = node.join.take().unwrap_or_default();
    // The ranges as authored: a stepped range's key VALUES are its stepped
    // values, while the predicate and the gate below are written over the
    // positions its symbol counts once lowered (see `key_column`).
    let ranges = node.ranges.clone().unwrap_or_default();
    crate::faq::lower_stepped_ranges(node)?;
    // The node's canonical range order — `output_idx` first, then the contracted
    // symbols ascending. It is what orders the candidates of an ambiguous axis
    // (§5.5.8 "Two ranges over one index set").
    let order = canonical_range_order(node.output_idx.as_deref().unwrap_or(&[]), &ranges);

    // The loop symbols in scope (an aggregate's output indices also appear as
    // range keys). A join key naming one of these is positional on that symbol.
    let declared: HashSet<&str> = ranges.keys().map(String::as_str).collect();
    // index-set name -> the loop symbol(s) drawing `{from}` it, so a clause may
    // name the dimension (`"sourceType"`) instead of the loop symbol (`"src"`).
    // Ordered canonically, so a set drawn by SEVERAL symbols hands out its
    // candidates in the one order every binding computes.
    let set_to_syms = set_to_syms_ordered(&ranges, &order);

    let mut conjuncts: Vec<Expr> = Vec::new();
    // A spatial OVERLAP gate (CONFORMANCE_SPEC §5.5.6) is NOT lowered to a
    // filter and is NOT dropped: since the gate DRIVES enumeration on any
    // aggregate — an ordinary dense reduction as much as a `distinct` producer
    // — the clause has to survive lowering so the evaluator can build its
    // broad-phase candidate set and walk one candidate partner list per output
    // cell instead of the full product. (It used to be dropped here as a
    // numerically-inert no-op, which was true of the RESULT but left the COST
    // at `O(∏ranges)`.) Carried through verbatim, with the range symbols
    // the overlap resolver resolved still attached.
    //
    // A value-equality `on` gate (§5.5.8) survives for exactly the same reason,
    // additionally carrying the [`OnGate`] resolved below. Unlike the overlap
    // broad phase it is EXACT rather than conservative, so the coded `filter`
    // predicate is emitted as well: every path that does not consult the gate
    // (the reference evaluator's whole-array walk, the tape, the compiled
    // RHS loop) then still computes the same answer, and the driven path's
    // answer is verifiably identical to the undriven one.
    let mut kept: Vec<JoinClause> = Vec::new();
    for clause in &joins {
        if clause.overlap.is_some() {
            kept.push(clause.clone());
            continue;
        }
        if clause.on.is_empty() {
            return Err(CompileError::build_err(
                "`join` clause has an empty `on` list; at least one [left, right] \
                 key-column pair is required (RFC semiring-faq-unified-ir §5.3)",
            ));
        }
        // An explicit `syms` names the two range symbols this clause's pairs are
        // read at (§5.5.8 "Two ranges over one index set"). It is the author's
        // answer to the one question a pair of column names cannot settle, so it
        // is validated here rather than deferred: a symbol the node does not
        // bind would otherwise resolve every pair to nothing at all.
        let (pick_l, pick_r) = match &clause.syms {
            Some([sl, sr]) => {
                for s in [sl, sr] {
                    if !declared.contains(s.as_str()) {
                        let mut symbols: Vec<&str> = declared.iter().copied().collect();
                        symbols.sort_unstable();
                        return Err(CompileError::build_err(format!(
                            "`join.syms` names '{s}', which is not a range symbol of this \
                             aggregate ({symbols:?}); both entries must name one of its \
                             `ranges` (CONFORMANCE_SPEC §5.5.8)"
                        )));
                    }
                }
                (Pick::Named(sl.as_str()), Pick::Named(sr.as_str()))
            }
            None => (Pick::Left, Pick::Right),
        };
        // Resolved key pairs, grouped by the SYMBOL PAIR they gate: several
        // `on` entries over the same two loop symbols are ONE composite-key
        // gate (all pairs must agree), not several independent ones.
        let mut groups: Vec<(String, String, Vec<KeyColumn>, Vec<KeyColumn>)> = Vec::new();
        for pair in &clause.on {
            let left = pair[0].as_str();
            let right = pair[1].as_str();

            // The left key drives matching; it must resolve to one of this
            // node's loop symbols, either by naming it (or the index set it
            // draws from) or by naming a 1-D data column over that index set.
            let l = resolve_side(
                left,
                &declared,
                &set_to_syms,
                &ranges,
                index_sets,
                var_shapes,
                pick_l,
            )?
            .ok_or_else(|| CompileError::UnsupportedFeatureError {
                feature: "value-equality join over data-derived columns".to_string(),
                message: format!(
                    "join key column '{left}' does not resolve to a loop index of this \
                         aggregate ({declared:?}): it names neither a range symbol, nor an index \
                         set one of those ranges draws from, nor a declared 1-D data column over \
                         such an index set (RFC semiring-faq-unified-ir §5.3)"
                ),
            })?;

            // An unresolved legacy positional key leaves the pair unchanged.
            // A declared column with an unranged axis is rejected by resolve_side.
            let Some(r) = resolve_side(
                right,
                &declared,
                &set_to_syms,
                &ranges,
                index_sets,
                var_shapes,
                pick_r,
            )?
            else {
                continue;
            };
            // Same symbol AND the same key column ⇒ the pair compares a column
            // with itself: trivially true, a structural no-op (the common dense
            // categorical disaggregation, §7.2).
            if l.sym == r.sym && l.col == r.col {
                continue;
            }

            // Value-equality: admit `(sym_l, sym_r)` iff the key columns carry
            // equal values. Lowered to a predicate the evaluator gates on like
            // any other `filter` …
            conjuncts.push(equality_predicate(&l, &r)?);

            // … and recorded for declared-key validation. Only pairs over
            // distinct symbols can also drive enumeration.
            let slot = groups
                .iter_mut()
                .find(|(a, b, _, _)| (*a == l.sym && *b == r.sym) || (*a == r.sym && *b == l.sym));
            match slot {
                // Pairs spelled in the opposite orientation still belong to
                // the same gate; swap the columns into the group's order.
                Some((a, _, cl, cr)) if *a == r.sym => {
                    cl.push(r.col);
                    cr.push(l.col);
                }
                Some((_, _, cl, cr)) => {
                    cl.push(l.col);
                    cr.push(r.col);
                }
                None => groups.push((l.sym, r.sym, vec![l.col], vec![r.col])),
            }
        }
        for (sym_l, sym_r, cols_l, cols_r) in groups {
            kept.push(JoinClause {
                // The wire form is preserved verbatim — resolution is additive.
                on: clause.on.clone(),
                syms: clause.syms.clone(),
                overlap: None,
                on_gate: Some(OnGate {
                    id: next_gate_id(),
                    sym_l,
                    sym_r,
                    cols_l,
                    cols_r,
                }),
            });
        }
    }

    if !conjuncts.is_empty() {
        // Each gate is 0/1, so a product is their conjunction; fold in any
        // pre-existing filter so a combination survives only if every gate and
        // the original predicate hold.
        if let Some(existing) = node.filter.take() {
            conjuncts.push(*existing);
        }
        let pred = if conjuncts.len() == 1 {
            conjuncts.pop().unwrap()
        } else {
            Expr::operator(ExpressionNode {
                op: "*".into(),
                args: conjuncts,
                ..Default::default()
            })
        };
        node.filter = Some(Box::new(pred));
    }
    if !kept.is_empty() {
        merge_same_pair_gates(&mut kept);
        node.join = Some(kept);
    }

    Ok(())
}

/// Merge `on` gates that gate the SAME two loop symbols into one composite-key
/// gate, across clauses as [`lower_node_joins`] already does within one.
///
/// Two clauses `{on: [[a,x],[b,y]]}` and `{on: [[c,z]]}` over the same symbol
/// pair admit a pair iff all three keys agree: one composite key, exactly. Kept
/// apart, each is priced and built as its own gate, and the planner's reach
/// estimate treats the two symbols as independently narrowed by the first, so
/// a second, low-selectivity clause on the same pair is materialised and
/// sorted -- O(|L| x |R| / distinct keys) pairs -- rather than declined.
/// Merged, it is one gate whose match count is the conjunction's.
///
/// Only the RESOLVED gates merge: the later clause's columns are appended to
/// the earlier clause's [`OnGate`], and the later clause keeps its authored
/// `on` list with no gate of its own. The join list itself -- every clause,
/// every `on` pair -- is left exactly as resolution produced it, and every
/// equality stays a conjunct of the node's `filter` either way.
///
/// Only clauses with the same `syms`, and only gates whose key columns are all
/// DATA columns, merge. A [`KeyColumn::Const`] key is driven on exact integer
/// or categorical values over the symbol's own positions, a data column over
/// `1..=N` and, when it is not exact integers, on its float bits; a composite of
/// the two can be undrivable where each alone was not, so such a gate stays
/// on its own. Overlap clauses and gates over other symbol pairs are untouched.
fn merge_same_pair_gates(kept: &mut [JoinClause]) {
    let all_data = |g: &OnGate| {
        g.cols_l
            .iter()
            .chain(g.cols_r.iter())
            .all(|c| matches!(c, KeyColumn::Column(_)))
    };
    for i in 1..kept.len() {
        let (head, tail) = kept.split_at_mut(i);
        let clause = &mut tail[0];
        let Some(g) = clause.on_gate.as_ref().filter(|g| all_data(g)) else {
            continue;
        };
        let slot = head.iter_mut().find(|m| {
            m.syms == clause.syms
                && m.on_gate.as_ref().is_some_and(|h| {
                    all_data(h)
                        && ((h.sym_l == g.sym_l && h.sym_r == g.sym_r)
                            || (h.sym_l == g.sym_r && h.sym_r == g.sym_l))
                })
        });
        let Some(m) = slot else {
            continue;
        };
        let g = clause.on_gate.take().expect("matched on its gate");
        let h = m.on_gate.as_mut().expect("matched on its gate");
        if h.sym_l == g.sym_l {
            h.cols_l.extend(g.cols_l);
            h.cols_r.extend(g.cols_r);
        } else {
            h.cols_l.extend(g.cols_r);
            h.cols_r.extend(g.cols_l);
        }
    }
}

/// One side of an `on` key pair, resolved to the loop symbol it gates and the
/// column supplying that symbol's key values.
#[derive(Debug, Clone, PartialEq)]
struct ResolvedSide {
    sym: String,
    col: KeyColumn,
}

/// Which range symbol a key is read at when its axis is drawn by more than one
/// of the node's ranges — the SELF-JOIN disambiguation of CONFORMANCE_SPEC
/// §5.5.8. Irrelevant when the axis has a single candidate, which is every
/// join between two distinct relations.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pick<'a> {
    /// The clause said so, in `join.syms`.
    Named(&'a str),
    /// The LEFT key of a pair: the EARLIER candidate in canonical range order.
    Left,
    /// The RIGHT key of a pair: the LATER candidate.
    Right,
}

/// WHICH resolution step is asking, which decides whether the DEFAULT side
/// assignment ([`Pick::Left`] / [`Pick::Right`]) applies at all.
///
/// The two steps face different ambiguities, and only one of them is a gap in
/// the format:
///
/// * [`Via::Binder`] — the key names an INDEX SET (§5.5.8 precedence step 1).
///   An author who meant a particular side can already say so by naming the
///   RANGE SYMBOL instead, which is exactly what the historic diagnostic
///   advises, so an ambiguous set stays an error however many candidates it
///   has. Only an explicit `join.syms` resolves it.
/// * [`Via::ColumnAxis`] — the key names a DATA COLUMN and the symbol comes
///   from the column's declared axis (step 2). Here there is nothing else the
///   author can write: the pair holds column names and the axis is a property
///   of the column, not of the clause. This is the self-join case, and the one
///   the default assignment exists for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Via {
    /// The key named a range symbol or an index set.
    Binder,
    /// The symbol came from a data column's (or envelope factor's) 1-D axis.
    ColumnAxis,
}

/// A node's canonical range order: the `output_idx` symbols that are ranges, in
/// the order `output_idx` lists them, then the contracted symbols ascending by
/// name.
///
/// This is not a new order — it is the enumeration order every executing
/// binding already walks (`simulate_array::eval` builds its contracted
/// dimensions from `ranges.keys()` minus `output_idx`, sorted), and the order
/// §5.5.8's partner-restricted drive shape means by "the LATER of the two gated
/// axes". Reusing it is what makes the default side assignment a pure function
/// of the document rather than of a hash iteration.
fn canonical_range_order(
    output_idx: &[String],
    ranges: &HashMap<String, RangeSpec>,
) -> Vec<String> {
    let mut out: Vec<String> = output_idx
        .iter()
        .filter(|n| ranges.contains_key(n.as_str()))
        .cloned()
        .collect();
    let mut rest: Vec<String> = ranges
        .keys()
        .filter(|k| !out.iter().any(|n| n == *k))
        .cloned()
        .collect();
    rest.sort_unstable();
    out.append(&mut rest);
    out
}

/// index-set name → the range symbols drawing `{from}` it, each list in
/// canonical range order (see [`canonical_range_order`]).
///
/// The list is one element long for every join between two distinct relations.
/// It is longer exactly when the node draws one index set twice — the
/// prefix-scan shape §4.3.1 of the spec already documents, and the shape a
/// self-join needs — and then its ORDER is what [`Pick::Left`] / [`Pick::Right`]
/// select from.
fn set_to_syms_ordered<'a>(
    ranges: &'a HashMap<String, RangeSpec>,
    order: &[String],
) -> HashMap<&'a str, Vec<&'a str>> {
    let rank = |s: &str| order.iter().position(|o| o == s).unwrap_or(usize::MAX);
    let mut map: HashMap<&str, Vec<&str>> = HashMap::new();
    for (sym, spec) in ranges {
        if let RangeSpec::IndexSetRef { from, .. } = spec {
            map.entry(from.as_str()).or_default().push(sym);
        }
    }
    for syms in map.values_mut() {
        syms.sort_by_key(|s| rank(s));
    }
    map
}

/// Resolve one `on` key column (RFC §5.3), in the normative precedence order of
/// CONFORMANCE_SPEC.md §5.5.6 ("binders shadow declarations"):
///
/// 1. a **loop symbol** of this node — or the index set one of its ranges draws
///    from — whose key values are the set's declared members / the interval's
///    integer IDs, known at build time;
/// 2. otherwise a **data column**: a declared 1-D variable whose single shape
///    index set names one of this node's ranges. This is the MOVES/NONROAD
///    shape (one table's `sourceTypeID` column against another's) and the
///    normal case for a relational port, not an exotic one.
///
/// `None` when it resolves to neither; the caller decides whether that is the
/// degenerate positional no-op (right key) or an error (left key).
///
/// `pick` settles the one case an axis lookup cannot: an index set drawn by
/// SEVERAL of this node's ranges (§5.5.8 "Two ranges over one index set").
fn resolve_side(
    key: &str,
    declared: &HashSet<&str>,
    set_to_syms: &HashMap<&str, Vec<&str>>,
    ranges: &HashMap<String, RangeSpec>,
    index_sets: &HashMap<String, IndexSet>,
    var_shapes: &HashMap<String, Vec<String>>,
    pick: Pick,
) -> Result<Option<ResolvedSide>, CompileError> {
    if let Some(sym) = resolve_key(key, declared, set_to_syms, pick, Via::Binder)? {
        refuse_unkeyed_range(key, &sym, ranges, index_sets)?;
        let (positions, values) = key_column(&sym, ranges, index_sets)?;
        return Ok(Some(ResolvedSide {
            sym,
            col: KeyColumn::Const { positions, values },
        }));
    }
    if let Some(shape) = var_shapes.get(key)
        && shape.len() != 1
    {
        return Err(CompileError::UnsupportedFeatureError {
            feature: "value-equality join over data-derived columns".to_string(),
            message: format!(
                "join key column '{key}' has rank {}; `join.on` requires a 1-D data column \
                 (RFC semiring-faq-unified-ir §5.3)",
                shape.len()
            ),
        });
    }
    if let Some(shape) = var_shapes.get(key)
        && let [axis] = shape.as_slice()
    {
        let sym =
            resolve_key(axis, declared, set_to_syms, pick, Via::ColumnAxis)?.ok_or_else(|| {
                let mut sets: Vec<_> = set_to_syms.keys().copied().collect();
                sets.sort_unstable();
                CompileError::UnsupportedFeatureError {
                    feature: "value-equality join over data-derived columns".to_string(),
                    message: format!(
                        "join key column '{key}' has axis '{axis}', which no range of this \
                         aggregate draws from (ranged index sets: {sets:?}; \
                         RFC semiring-faq-unified-ir §5.3)"
                    ),
                }
            })?;
        return Ok(Some(ResolvedSide {
            sym,
            col: KeyColumn::Column(key.to_string()),
        }));
    }
    Ok(None)
}

/// Refuse (`join_key_kind`, CONFORMANCE_SPEC §5.5.8) a DIRECT key — the range
/// symbol `sym` or the index set it draws — when that range draws a RAGGED or
/// DERIVED index set. A ragged position repeats across parent rows and a
/// derived position is not its member, so neither has one agreed key value per
/// position. A data column over such a range (a derived set's `member_factor`)
/// is not refused: it compares its stored values. `validate()` reports the same code at load
/// (`structural::check_join_key_kinds`); this is the build's copy of it.
fn refuse_unkeyed_range(
    key: &str,
    sym: &str,
    ranges: &HashMap<String, RangeSpec>,
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(), CompileError> {
    let (set_name, kind) = match ranges.get(sym) {
        Some(RangeSpec::IndexSetRef { from, .. }) => match index_sets.get(from.as_str()) {
            Some(set) if matches!(set.kind.as_str(), "ragged" | "derived") => {
                (from.as_str(), set.kind.as_str())
            }
            _ => return Ok(()),
        },
        Some(RangeSpec::RaggedDyn { .. }) => (sym, "ragged"),
        Some(RangeSpec::DerivedDyn { .. }) => (sym, "derived"),
        _ => return Ok(()),
    };
    Err(CompileError::coded_build_err(
        crate::diagnostic::codes::JOIN_KEY_KIND,
        format!(
            "join_key_kind: join key '{key}' is read at range '{sym}' over {kind} index set \
             '{set_name}', which has no agreed key value per position; write the equality as a \
             filter (`index(<member factor>, {sym}) == <other symbol>`) or key on a declared \
             data column (CONFORMANCE_SPEC §5.5.8)"
        ),
    ))
}

/// The `filter` predicate for one resolved key pair: `<left key> == <right key>`.
///
/// Two **constant** columns are dense-CODED against each other first — each
/// value replaced by its rank in the sorted union of the pair's distinct values
/// ([`encode_columns`]) — which is what lets categorical *string* members be
/// compared by a purely numeric evaluator, and makes the equality classes
/// independent of declared member order. As soon as one side is a data column
/// there is no build-time value set to code against, so both sides are compared
/// on their RAW values: a data column reads `index(col, sym)`, and a constant
/// column becomes a constant table of its integer IDs.
fn equality_predicate(l: &ResolvedSide, r: &ResolvedSide) -> Result<Expr, CompileError> {
    let (le, re) = match (&l.col, &r.col) {
        (
            KeyColumn::Const {
                positions: pl,
                values: vl,
            },
            KeyColumn::Const {
                positions: pr,
                values: vr,
            },
        ) => {
            let (cl, cr) = encode_columns(vl, vr);
            (code_lookup(pl, &cl, &l.sym), code_lookup(pr, &cr, &r.sym))
        }
        _ => (raw_key_expr(l)?, raw_key_expr(r)?),
    };
    // Evaluated EXACTLY, never at the document's working precision: a join key
    // is an exact-equality value (§5.5.8), and a binary32 `==` calls two keys
    // 5 apart equal at NONROAD SCC magnitudes. Without this the `filter` and
    // the gate test different equalities, and §5.5.8's "declining to drive
    // costs time, never correctness" is false — see
    // [`crate::precision_infer::mark_exact_key_comparison`].
    Ok(crate::precision_infer::mark_exact_key_comparison(
        Expr::operator(ExpressionNode {
            op: "==".into(),
            args: vec![le, re],
            ..Default::default()
        }),
    ))
}

/// One side of a raw (uncoded) key comparison — see [`equality_predicate`].
fn raw_key_expr(s: &ResolvedSide) -> Result<Expr, CompileError> {
    match &s.col {
        KeyColumn::Column(name) => Ok(Expr::operator(ExpressionNode {
            op: "index".into(),
            args: vec![Expr::Variable(name.clone()), Expr::Variable(s.sym.clone())],
            ..Default::default()
        })),
        KeyColumn::Const { positions, values } => {
            let ints = values
                .iter()
                .map(|v| match v {
                    JoinKey::Int(i) => Ok(*i),
                    JoinKey::Cat(c) => Err(CompileError::UnsupportedFeatureError {
                        feature: "value-equality join of a categorical member column against a \
                                  numeric data column"
                            .to_string(),
                        message: format!(
                            "join key '{}' carries the categorical member '{c}', but the other \
                             side of the pair is a numeric data column; an index-set member \
                             column equi-joined against a data column must carry integer IDs \
                             (RFC semiring-faq-unified-ir §5.3 / §5.7 rule 1)",
                            s.sym
                        ),
                    }),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(code_lookup(positions, &ints, &s.sym))
        }
    }
}

/// Validate every factor on one side of an overlap clause and return its
/// common position axis (§5.5.6). A ring stack uses its first axis just as
/// point and rectangle columns use their only axis.
fn overlap_position_axis<'a>(
    env: &[String],
    side: &str,
    shape_of: impl Fn(&str) -> Option<&'a [String]>,
) -> Result<&'a str, String> {
    let Some(rank) = crate::broad_phase::overlap_env_rank(env.len()) else {
        return Err(format!(
            "overlap join `{side}` must name 1 (ring), 2 (point), or 4 (rectangle) factors; got {}",
            env.len()
        ));
    };
    let mut axis = None;
    for name in env {
        let shape = shape_of(name).ok_or_else(|| {
            format!("overlap join `{side}` factor `{name}` has no declared shape")
        })?;
        if shape.len() != rank {
            return Err(format!(
                "overlap join `{side}` factor `{name}` must have rank {rank} for a {}-name list; its declared shape is {shape:?}",
                env.len()
            ));
        }
        let expected = *axis.get_or_insert(shape[0].as_str());
        if expected != shape[0] {
            return Err(format!(
                "overlap join `{side}` factor `{name}` uses position axis `{}`; expected `{expected}`",
                shape[0]
            ));
        }
    }
    Ok(axis.expect("an overlap envelope has at least one factor"))
}

/// Every declared variable's shape (index-set names), `shape: []` included,
/// for join resolution. Mirrors the Julia `_declared_var_shapes`.
/// A build reads the same map from its shape table
/// ([`crate::simulate_array::ShapeTable::declared_map`]).
pub fn declared_var_shapes(model: &Model) -> HashMap<String, Vec<String>> {
    model
        .variables
        .iter()
        .filter_map(|(n, v)| v.shape.as_ref().map(|s| (n.clone(), s.clone())))
        .collect()
}

/// Resolve spatial gates while named range references are still available.
fn resolve_overlap_syms_expr(
    expr: &mut Expr,
    var_shapes: &HashMap<String, Vec<String>>,
) -> Result<(), CompileError> {
    // Avoid splitting shared payloads of join-free expressions.
    if !contains_join(expr) {
        return Ok(());
    }
    let Some(node) = expr.node_mut() else {
        return Ok(());
    };
    if let Some(joins) = &mut node.join {
        for ov in joins
            .iter_mut()
            .filter_map(|clause| clause.overlap.as_mut())
        {
            let (src, tgt) = overlap_symbols(
                ov,
                node.output_idx.as_deref().unwrap_or_default(),
                node.ranges.as_ref(),
                |n| var_shapes.get(n).map(Vec::as_slice),
            )
            .map_err(|detail| {
                CompileError::coded_build_err(JOIN_OVERLAP, format!("{JOIN_OVERLAP}: {detail}"))
            })?;
            ov.sym_src = Some(src);
            ov.sym_tgt = Some(tgt);
        }
    }
    node.try_for_each_child_mut(&mut |child| resolve_overlap_syms_expr(child, var_shapes))
}

/// Resolve the symbols before the range lowering erases the named axes.
/// Canonical range order assigns the two sides when one range's index set is
/// drawn twice.
pub(crate) fn overlap_symbols<'a>(
    clause: &crate::types::OverlapClause,
    output: &[String],
    ranges: Option<&HashMap<String, RangeSpec>>,
    shape_of: impl Fn(&str) -> Option<&'a [String]>,
) -> Result<(String, String), String> {
    let src = overlap_position_axis(&clause.src_env, "src_env", &shape_of)?;
    let tgt = overlap_position_axis(&clause.tgt_env, "tgt_env", shape_of)?;
    let set_to_syms = ranges
        .map(|ranges| set_to_syms_ordered(ranges, &canonical_range_order(output, ranges)))
        .unwrap_or_default();
    let resolve = |axis, side, pick| match set_to_syms.get(axis).map(Vec::as_slice) {
        Some([only]) => Ok((*only).to_string()),
        Some([left, right]) => Ok(if pick == 0 { *left } else { *right }.to_string()),
        Some(symbols) => Err(format!(
            "overlap join `{side}` position axis `{axis}` is drawn by ambiguous ranges {symbols:?}"
        )),
        None => Err(format!(
            "overlap join `{side}`: no range draws position axis `{axis}`"
        )),
    };
    Ok((resolve(src, "src_env", 0)?, resolve(tgt, "tgt_env", 1)?))
}

/// Resolve a join key to the loop symbol it denotes. A binder can name a
/// declared range symbol directly. A column axis must match an index set drawn
/// by a range, even if a range symbol has the same spelling as the set.
/// `Ok(None)` if it resolves to no loop symbol at all.
///
/// **When the index set is drawn by SEVERAL of the node's ranges** — a relation
/// joined to itself — the axis alone does not say which symbol, and `pick`
/// does (§5.5.8):
///
/// * [`Pick::Named`] takes the symbol `join.syms` named, and errors if that
///   symbol does not draw this axis.
/// * [`Pick::Left`] / [`Pick::Right`] take the first / second candidate in
///   canonical range order, and are defined only for TWO candidates. Three or
///   more is an error naming them and pointing at `syms`: taking two of three
///   would be a guess, and a guess here yields a plausible wrong number instead
///   of a failure.
fn resolve_key(
    key: &str,
    declared: &HashSet<&str>,
    set_to_syms: &HashMap<&str, Vec<&str>>,
    pick: Pick,
    via: Via,
) -> Result<Option<String>, CompileError> {
    if via == Via::Binder && declared.contains(key) {
        // A key naming a range symbol OUTRIGHT is already unambiguous; `syms`
        // may not contradict it.
        if let Pick::Named(want) = pick
            && want != key
        {
            return Err(CompileError::build_err(format!(
                "join key '{key}' names a range symbol of this aggregate, but this clause's \
                 `join.syms` puts that side on '{want}'; a key naming a range symbol must name \
                 its own side's (CONFORMANCE_SPEC §5.5.8)"
            )));
        }
        return Ok(Some(key.to_string()));
    }
    let Some(syms) = set_to_syms.get(key) else {
        return Ok(None);
    };
    match pick {
        Pick::Named(want) => {
            if syms.contains(&want) {
                Ok(Some(want.to_string()))
            } else {
                Err(CompileError::build_err(format!(
                    "this clause's `join.syms` puts a side on range symbol '{want}', but the key \
                     resolving through index set '{key}' is read at one of {syms:?} — '{want}' \
                     does not draw that index set (CONFORMANCE_SPEC §5.5.8)"
                )))
            }
        }
        Pick::Left | Pick::Right => match syms.len() {
            0 => Ok(None),
            // The ordinary join of two distinct relations: one candidate, and
            // both sides of a pair resolve to it independently of `pick`.
            1 => Ok(Some(syms[0].to_string())),
            // A key that NAMES the index set can already say which side it
            // means by naming the range symbol instead, so the default
            // assignment does not apply and the historic rejection stands.
            _ if via == Via::Binder => Err(CompileError::build_err(format!(
                "join key '{key}' names an index set bound by multiple range symbols \
                 {syms:?}; reference the range symbol directly, or name this clause's two \
                 sides with `join.syms` (RFC semiring-faq-unified-ir §5.3 / \
                 CONFORMANCE_SPEC §5.5.8)"
            ))),
            2 => Ok(Some(
                syms[usize::from(matches!(pick, Pick::Right))].to_string(),
            )),
            _ => Err(CompileError::build_err(format!(
                "index set '{key}' is drawn by {} range symbols of this aggregate ({syms:?}), so \
                 which one a key column over it is read at is not determined; name the two sides \
                 explicitly with this clause's `join.syms` (CONFORMANCE_SPEC §5.5.8 \"Two ranges \
                 over one index set\")",
                syms.len()
            ))),
        },
    }
}

/// The 1-based positions and per-position key values of a loop symbol's key
/// column (RFC §5.3). A categorical range contributes its declared members
/// (validated as exact-equality keys); an interval range — or a bare dense
/// integer interval — contributes the integer index itself; a stepped range
/// contributes its stepped values, at the positions
/// [`crate::faq::lower_stepped_ranges`] has its symbol count.
fn key_column(
    sym: &str,
    ranges: &HashMap<String, RangeSpec>,
    index_sets: &HashMap<String, IndexSet>,
) -> Result<(Vec<i64>, Vec<JoinKey>), CompileError> {
    match ranges.get(sym) {
        Some(RangeSpec::IndexSetRef { from, of }) => {
            if of.as_ref().is_some_and(|p| !p.is_empty()) {
                return Err(CompileError::UnsupportedFeatureError {
                    feature: "value-equality join over a ragged key column".to_string(),
                    message: format!(
                        "join key '{sym}' references index set '{from}' with a dependent `of` \
                         (ragged) binding; equi-join keys must be dense interval / categorical \
                         columns (RFC semiring-faq-unified-ir §5.3)"
                    ),
                });
            }
            let set = index_sets.get(from.as_str()).ok_or_else(|| {
                CompileError::build_err(format!(
                    "join key '{sym}' references index set '{from}', which is not declared \
                             in the document `index_sets` registry (RFC semiring-faq-unified-ir §5.3)"
                ))
            })?;
            match set.kind.as_str() {
                "categorical" => {
                    let members = set.members.as_ref().ok_or_else(|| {
                        CompileError::build_err(format!(
                            "categorical index set '{from}' (join key '{sym}') has no `members`"
                        ))
                    })?;
                    let positions: Vec<i64> = (1..=members.len() as i64).collect();
                    let vals = members
                        .iter()
                        .map(|m| join_key_member(m, from))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok((positions, vals))
                }
                "interval" => {
                    let size = set.size.ok_or_else(|| {
                        CompileError::build_err(format!(
                            "interval index set '{from}' (join key '{sym}') has no `size`"
                        ))
                    })?;
                    let positions: Vec<i64> = (1..=size).collect();
                    let vals = positions.iter().map(|p| JoinKey::Int(*p)).collect();
                    Ok((positions, vals))
                }
                other => Err(CompileError::UnsupportedFeatureError {
                    feature: "value-equality join over a non-enumerable key column".to_string(),
                    message: format!(
                        "join key '{sym}' references index set '{from}' of kind '{other}'; only \
                         interval (integer IDs) and categorical members can be equi-joined (RFC \
                         semiring-faq-unified-ir §5.3)"
                    ),
                }),
            }
        }
        Some(RangeSpec::Interval([lo, hi])) => {
            let positions: Vec<i64> = (*lo..=*hi).collect();
            let vals = positions.iter().map(|p| JoinKey::Int(*p)).collect();
            Ok((positions, vals))
        }
        Some(RangeSpec::Strided(range)) => {
            let range = crate::types::SteppedRange::from(*range);
            let values: Vec<i64> = range
                .values()
                .ok_or_else(|| crate::faq::unsteppable_range(sym, &range))?
                .collect();
            let positions = match range.unit_interval() {
                Some(_) => values.clone(),
                None => (1..=values.len() as i64).collect(),
            };
            Ok((positions, values.into_iter().map(JoinKey::Int).collect()))
        }
        // A resolved ragged column is per-parent dynamic, so its key values are
        // not a single enumerable set — the same restriction as the unresolved
        // `IndexSetRef`-with-`of` case above. Join resolution runs before range
        // resolution, so this is defensive: a join key is still an `IndexSetRef`
        // here in practice.
        Some(RangeSpec::RaggedDyn { .. }) => Err(CompileError::UnsupportedFeatureError {
            feature: "value-equality join over a ragged key column".to_string(),
            message: format!(
                "join key '{sym}' is a ragged (per-parent dynamic) column; equi-join keys must be \
                 dense interval / categorical columns (RFC semiring-faq-unified-ir §5.3)"
            ),
        }),
        // A resolved derived column's extent is materialized per-eval by its FAQ
        // producer, so its key values are not a single enumerable set — the same
        // restriction as the ragged case above. Defensive: join resolution runs
        // before range resolution, so a join key is still an `IndexSetRef` here.
        Some(RangeSpec::DerivedDyn { .. }) => Err(CompileError::UnsupportedFeatureError {
            feature: "value-equality join over a derived key column".to_string(),
            message: format!(
                "join key '{sym}' is a derived (FAQ-materialized, data-dependent) column; equi-join \
                 keys must be dense interval / categorical columns (RFC semiring-faq-unified-ir §5.3)"
            ),
        }),
        Some(RangeSpec::Symbolic(_)) => Err(CompileError::build_err(format!(
            "join key '{sym}' ranges over bounds named by operator parameters, which only a \
             definition body spells"
        ))),
        None => Err(CompileError::build_err(format!(
            "join key '{sym}' has no declared range on this aggregate"
        ))),
    }
}

/// Validate one categorical member used as a join key and project it to a
/// [`JoinKey`] (RFC §5.3 / §5.7 rule 1): integer IDs and string members pass;
/// floats and nulls are build-time errors (equality is not portable).
fn join_key_member(m: &Value, set_name: &str) -> Result<JoinKey, CompileError> {
    JoinKey::from_json(m).map_err(|e| {
        let why = match e {
            KeyError::Float(f) => format!("floating-point member {f}"),
            KeyError::Null => "null member".to_string(),
            KeyError::NonScalar => "non-scalar member".to_string(),
        };
        CompileError::build_err(format!(
            "{why} in join key index set '{set_name}': join keys must be integer IDs or \
             categorical members — floats / nulls are forbidden (equality is not portable \
             across bindings; RFC semiring-faq-unified-ir §5.3 / §5.7 rule 1)"
        ))
    })
}

/// Assign each key value an integer code by its rank in the sorted union of the
/// two columns' distinct values ([`JoinKey`] total order, §5.7 rule 1): equal
/// values get equal codes across both columns, so code equality is exactly
/// member-value equality. This is the dense-coding form of a bucket-and-probe
/// equi-join and yields the same equality classes, independent of the
/// declared member order (the permuted-fixture determinism property). Codes
/// start at 1.
fn encode_columns(vals_l: &[JoinKey], vals_r: &[JoinKey]) -> (Vec<i64>, Vec<i64>) {
    let mut union: BTreeSet<JoinKey> = BTreeSet::new();
    for v in vals_l.iter().chain(vals_r.iter()) {
        union.insert(v.clone());
    }
    let codes: BTreeMap<JoinKey, i64> = union
        .into_iter()
        .enumerate()
        .map(|(i, k)| (k, i as i64 + 1))
        .collect();
    let map = |vals: &[JoinKey]| -> Vec<i64> { vals.iter().map(|k| codes[k]).collect() };
    (map(vals_l), map(vals_r))
}

/// Build a gather from a constant table of per-position key codes. Every key
/// column occupies a contiguous interval of positions after range lowering.
fn code_lookup(positions: &[i64], codes: &[i64], sym: &str) -> Expr {
    let start = positions.first().copied().unwrap_or(1);
    let table = Expr::operator(ExpressionNode {
        op: "const".into(),
        value: Some(crate::ConstValue::from_json(serde_json::json!(codes))),
        ..Default::default()
    });
    let mut subscript = Expr::Variable(sym.to_string());
    if start != 1 {
        subscript = Expr::operator(ExpressionNode {
            op: "+".into(),
            args: vec![
                Expr::operator(ExpressionNode {
                    op: "-".into(),
                    args: vec![subscript, Expr::Integer(start)],
                    ..Default::default()
                }),
                Expr::Integer(1),
            ],
            ..Default::default()
        });
    }
    Expr::operator(ExpressionNode {
        op: "index".into(),
        args: vec![table, subscript],
        ..Default::default()
    })
}

/// Every name read, directly or through the observeds they are defined by, by
/// the KEY COLUMNS of the `on` joins in `roots` (CONFORMANCE_SPEC §5.5.8) and
/// by the ENVELOPE FACTORS of their `overlap` joins (§5.5.6), which carry the
/// same build-time requirement.
///
/// A scalar parameter among them is build-time data: its value decides the
/// match set, which is built once, so the build bakes it and a later
/// substitution of it is refused rather than served stale. (A cell ring
/// computed from a grid's origin and spacing parameters is the overlap case.)
/// `extra_factors` are envelope and key column names from separated derivative gates.
/// `definition` gives an observed's defining expression; a name with none is
/// a leaf.
pub(crate) fn join_key_cone<'e>(
    roots: impl IntoIterator<Item = &'e Expr>,
    extra_factors: impl IntoIterator<Item = &'e String>,
    definition: impl Fn(&str) -> Option<&'e Expr>,
) -> HashSet<String> {
    let mut frontier: Vec<String> = roots
        .into_iter()
        .flat_map(|r| Reads::of(r).join_names)
        .chain(extra_factors.into_iter().cloned())
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(name) = frontier.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if let Some(def) = definition(&name) {
            frontier.extend(Reads::of(def).all().cloned());
        }
    }
    seen
}

/// The scalar parameters of every model in `models` that a join key column
/// or an overlap envelope factor reads, directly or through observeds
/// ([`join_key_cone`]), as `(model, parameter)` pairs sorted: the parameters
/// a build bakes. A data-fed parameter (one with an `update`) is not one: its
/// values arrive from a provider.
///
/// The cone crosses components. In an unflattened document a join in one
/// model can name a factor another model defines — `Regrid`'s gate naming
/// `Grid.src_poly` — and that factor's rings read `Grid`'s own parameters by
/// their bare names. So every name is followed in the scope of the model that
/// wrote it: a bare name a model declares is that model's, and a dotted name
/// whose head is another model is that model's.
pub(crate) fn join_key_parameters(
    models: &indexmap::IndexMap<String, Model>,
) -> Vec<(String, String)> {
    let mut defs: HashMap<&str, std::collections::BTreeMap<String, Expr>> = models
        .iter()
        .map(|(m, model)| {
            (
                m.as_str(),
                crate::classification::observed_definitions(model),
            )
        })
        .collect();
    // A document may name a model's own unknown under the model's prefix on
    // the left-hand side (`M.k ~ …` in `M`, as EarthSciIntegrator's derived
    // documents write every name): that equation defines `k` all the same,
    // and the build reads it so (the tape's join-key cone is taken from the
    // flattened rules).
    for (m, model) in models {
        let own = defs.get_mut(m.as_str()).expect("one entry per model");
        for eq in &model.equations {
            let crate::classification::LhsFormRef::Bare(name) =
                crate::classification::lhs_form_ref(&eq.lhs)
            else {
                continue;
            };
            let Some(v) = name
                .strip_prefix(m.as_str())
                .and_then(|r| r.strip_prefix('.'))
            else {
                continue;
            };
            if model
                .variables
                .get(v)
                .is_some_and(|x| x.var_type == crate::types::VariableType::Unknown)
            {
                own.entry(v.to_string()).or_insert_with(|| {
                    crate::binders::in_left_hand_frame(&eq.lhs, &eq.rhs).into_owned()
                });
            }
        }
    }
    // `name` as read inside model `scope`, as a `(model, variable)` pair, or
    // `None` for a name no model declares (a loop symbol, an index set).
    let resolve = |scope: &str, name: &str| -> Option<(String, String)> {
        if models[scope].variables.contains_key(name) {
            return Some((scope.to_string(), name.to_string()));
        }
        let (head, rest) = name.split_once('.')?;
        models
            .get(head)
            .filter(|m| m.variables.contains_key(rest))
            .map(|_| (head.to_string(), rest.to_string()))
    };
    let mut frontier: Vec<(String, String)> = Vec::new();
    for (m, model) in models {
        for eq in &model.equations {
            let names = Reads::of(&eq.rhs).join_names;
            frontier.extend(names.iter().filter_map(|n| resolve(m, n)));
        }
    }
    let mut seen: HashSet<(String, String)> = HashSet::new();
    while let Some(key) = frontier.pop() {
        if seen.contains(&key) {
            continue;
        }
        if let Some(def) = defs[key.0.as_str()].get(&key.1) {
            let reads = Reads::of(def);
            frontier.extend(reads.all().filter_map(|n| resolve(&key.0, n)));
        }
        seen.insert(key);
    }
    let mut out: Vec<(String, String)> = seen
        .into_iter()
        .filter(|(m, v)| {
            let var = &models[m.as_str()].variables[v.as_str()];
            var.var_type == crate::types::VariableType::Parameter
                && var.shape.as_ref().is_none_or(|s| s.is_empty())
                && var.update.is_none()
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ExpressionNode, JoinClause, RangeSpec};
    use std::collections::HashMap;

    // --- join_key_cone ------------------------------------------------------

    /// The cone walk visits each node once: a sum nested 64 deep (every
    /// equation chain a coupled column builds) must not cost 2^64 visits.
    #[test]
    fn join_key_cone_is_linear_in_nesting_depth() {
        let mut e = Expr::Variable("x".into());
        for _ in 0..64 {
            e = Expr::operator(ExpressionNode {
                op: "+".into(),
                args: vec![e, Expr::Number(1.0)],
                ..Default::default()
            });
        }
        assert!(join_key_cone([&e], [], |_| None).is_empty());
        let defs: HashMap<&str, &Expr> = [("k", &e)].into_iter().collect();
        let keyed = Expr::operator(ExpressionNode {
            op: "faq".into(),
            join: Some(vec![JoinClause {
                on: vec![["k".into(), "id".into()]],
                ..Default::default()
            }]),
            ..Default::default()
        });
        let cone = join_key_cone([&keyed], [], |n| defs.get(n).copied());
        assert!(cone.contains("k") && cone.contains("x"), "{cone:?}");
    }

    // --- JoinKey total order (§5.5.1 rule 1) -------------------------------

    #[test]
    fn int_keys_order_by_value() {
        assert!(JoinKey::Int(2) < JoinKey::Int(10));
        assert!(JoinKey::Int(-1) < JoinKey::Int(0));
        let mut v = vec![JoinKey::Int(10), JoinKey::Int(2), JoinKey::Int(-5)];
        v.sort();
        assert_eq!(v, vec![JoinKey::Int(-5), JoinKey::Int(2), JoinKey::Int(10)]);
    }

    #[test]
    fn string_keys_order_by_code_point_not_locale() {
        // The §5.5.1 worked example: code-point order is 'B'<'Z'<'a'. A
        // case-insensitive locale would interleave 'a' among the capitals —
        // which is forbidden.
        let mut v = vec![
            JoinKey::Cat("a".into()),
            JoinKey::Cat("Z".into()),
            JoinKey::Cat("B".into()),
        ];
        v.sort();
        assert_eq!(
            v,
            vec![
                JoinKey::Cat("B".into()),
                JoinKey::Cat("Z".into()),
                JoinKey::Cat("a".into()),
            ]
        );
    }

    #[test]
    fn cross_type_order_is_total_int_before_cat() {
        assert!(JoinKey::Int(999) < JoinKey::Cat("".into()));
        // And tuples compare lexicographically (Vec<JoinKey>: Ord).
        let a = vec![JoinKey::Int(1), JoinKey::Cat("x".into())];
        let b = vec![JoinKey::Int(1), JoinKey::Cat("y".into())];
        assert!(a < b);
    }

    // --- Key-type discipline / rejection (§5.7 rule 1) ---------------------

    #[test]
    fn from_json_accepts_int_and_string() {
        assert_eq!(
            JoinKey::from_json(&Value::from(5)).unwrap(),
            JoinKey::Int(5)
        );
        assert_eq!(
            JoinKey::from_json(&Value::from("onroad")).unwrap(),
            JoinKey::Cat("onroad".into())
        );
    }

    #[test]
    fn from_json_rejects_float_keys() {
        // A fractional float and an integral-valued float token both reject —
        // a float repr is not a portable exact-equality key.
        assert_eq!(
            JoinKey::from_json(&serde_json::json!(1.5)),
            Err(KeyError::Float(1.5))
        );
        assert_eq!(
            JoinKey::from_json(&serde_json::json!(5.0)),
            Err(KeyError::Float(5.0))
        );
    }

    #[test]
    fn from_json_rejects_null_in_key() {
        // Emitting null INTO a key column is a build-time error (§5.3).
        assert_eq!(JoinKey::from_json(&Value::Null), Err(KeyError::Null));
    }

    #[test]
    fn from_json_bool_is_categorical_int() {
        assert_eq!(
            JoinKey::from_json(&Value::from(true)).unwrap(),
            JoinKey::Int(1)
        );
        assert_eq!(
            JoinKey::from_json(&Value::from(false)).unwrap(),
            JoinKey::Int(0)
        );
    }

    // --- Key-column coding (the data-derived value-equality core) -----------

    #[test]
    fn encode_columns_equal_codes_for_equal_members() {
        // The m2m disaggregation columns: "coal" recurs (mult. 2) on each side.
        let l = vec![
            JoinKey::Cat("coal".into()),
            JoinKey::Cat("coal".into()),
            JoinKey::Cat("oil".into()),
        ];
        let r = vec![
            JoinKey::Cat("coal".into()),
            JoinKey::Cat("coal".into()),
            JoinKey::Cat("gas".into()),
        ];
        let (cl, cr) = encode_columns(&l, &r);
        // "coal" gets one code shared across both columns; oil/gas differ.
        assert_eq!(cl[0], cl[1], "both 'coal' on the left share a code");
        assert_eq!(cl[0], cr[0], "'coal' == 'coal' across columns");
        assert_eq!(cl[0], cr[1]);
        assert_ne!(cl[2], cr[2], "'oil' != 'gas'");
        assert_ne!(cl[0], cl[2], "'coal' != 'oil'");
        // The defined m·n cardinality: coal(2) × coal(2) = 4 admitted combos.
        let admitted = (0..3)
            .flat_map(|a| (0..3).map(move |b| (a, b)))
            .filter(|&(a, b)| cl[a] == cr[b])
            .count();
        assert_eq!(admitted, 4, "coal 2×2 matches; oil/gas unmatched");
    }

    #[test]
    fn encode_columns_is_independent_of_member_order() {
        // Permuting the declared member order leaves the equality classes (and so
        // the admitted-combination count) unchanged — the determinism property of
        // join_disaggregation_m2m_permuted.esm.
        let count = |l: &[JoinKey], r: &[JoinKey]| {
            let (cl, cr) = encode_columns(l, r);
            (0..l.len())
                .flat_map(|a| (0..r.len()).map(move |b| (a, b)))
                .filter(|&(a, b)| cl[a] == cr[b])
                .count()
        };
        let cat = |s: &str| JoinKey::Cat(s.into());
        let canonical = count(
            &[cat("coal"), cat("coal"), cat("oil")],
            &[cat("coal"), cat("coal"), cat("gas")],
        );
        let permuted = count(
            &[cat("oil"), cat("coal"), cat("coal")],
            &[cat("gas"), cat("coal"), cat("coal")],
        );
        assert_eq!(canonical, permuted, "value-equality is order-independent");
        assert_eq!(canonical, 4);
    }

    // --- Build-time resolution / lowering pass ------------------------------
    //
    // These exercise the per-node lowering directly (the public
    // `resolve_aggregate_joins(model)` walk is covered end-to-end by the
    // join_filter.esm integration test and the m2m conformance fixtures).

    /// A model with no declared variable shapes — the fixtures below key every
    /// join on a loop symbol, so no data column can resolve.
    fn no_shapes() -> HashMap<String, Vec<String>> {
        HashMap::new()
    }

    fn interval(size: i64) -> IndexSet {
        IndexSet {
            kind: "interval".into(),
            size: Some(size),
            records: None,
            members: None,
            from_faq: None,
            member_factor: None,
            of: None,
            offsets: None,
            values: None,
        }
    }

    fn categorical(members: &[&str]) -> IndexSet {
        IndexSet {
            kind: "categorical".into(),
            size: None,
            records: None,
            members: Some(members.iter().map(|m| Value::from(*m)).collect()),
            from_faq: None,
            member_factor: None,
            of: None,
            offsets: None,
            values: None,
        }
    }

    fn agg_with_join(joins: Vec<JoinClause>, ranges: Vec<&str>) -> Expr {
        let mut range_map = HashMap::new();
        for r in ranges {
            range_map.insert(r.to_string(), RangeSpec::Interval([1, 2]));
        }
        Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(range_map),
            output_idx: Some(vec![]),
            join: Some(joins),
            expr: Some(Box::new(Expr::Variable("x".into()))),
            args: vec![Expr::Variable("x".into())],
            ..Default::default()
        })
    }

    #[test]
    fn lowers_data_derived_join_to_member_equality_filter() {
        // `[["i","j"]]` over two distinct categorical sets is the data-derived
        // case: it must synthesize a member-equality `filter` and consume `join`.
        let mut range_map = HashMap::new();
        range_map.insert(
            "i".to_string(),
            RangeSpec::IndexSetRef {
                from: "sources".into(),
                of: None,
            },
        );
        range_map.insert(
            "j".to_string(),
            RangeSpec::IndexSetRef {
                from: "factors".into(),
                of: None,
            },
        );
        let mut expr = Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(range_map),
            output_idx: Some(vec![]),
            join: Some(vec![JoinClause {
                on: vec![["i".into(), "j".into()]],
                ..Default::default()
            }]),
            expr: Some(Box::new(Expr::Number(1.0))),
            ..Default::default()
        });
        let mut isets = HashMap::new();
        isets.insert("sources".to_string(), categorical(&["coal", "coal", "oil"]));
        isets.insert("factors".to_string(), categorical(&["coal", "coal", "gas"]));

        lower_expr_joins(&mut expr, &isets, &no_shapes()).unwrap();
        let Expr::Operator(node) = &expr else {
            panic!("expr is not an operator");
        };
        let filter = node
            .filter
            .as_ref()
            .expect("data-derived join adds a filter");
        let Expr::Operator(f) = filter.as_ref() else {
            panic!("filter is not an operator");
        };
        // The predicate is wrapped in the binary64 precision marker: a join key
        // is an EXACT-equality value (§5.5.8), so the comparison must not be
        // narrowed to the document's working precision (a binary32 `==` reports
        // two SCCs five apart equal, and the gate and the filter then test
        // different equalities — see `mark_exact_key_comparison`).
        assert_eq!(
            f.op,
            crate::precision_infer::MARKER_OP,
            "the lowered key comparison is marked exact"
        );
        assert_eq!(f.name.as_deref(), Some("Float64"));
        let Expr::Operator(f) = &f.args[0] else {
            panic!("marker wraps an operator");
        };
        assert_eq!(f.op, "==", "a single key pair lowers to one equality gate");
        // …and the clause SURVIVES carrying the resolved gate, so the evaluator
        // can drive enumeration from the match set (§5.5.8) instead of testing
        // the predicate over the full product.
        let gate = node
            .join
            .as_ref()
            .and_then(|j| j.first())
            .and_then(|c| c.on_gate.as_ref())
            .expect("data-derived join attaches a drivable gate");
        assert_eq!((gate.sym_l.as_str(), gate.sym_r.as_str()), ("i", "j"));
        assert_eq!(gate.cols_l.len(), 1, "one column per listed key pair");
        assert!(matches!(
            gate.cols_l[0],
            KeyColumn::Const { .. } | KeyColumn::Column(_)
        ));
    }

    #[test]
    fn stepped_join_predicates_gather_from_constant_tables() {
        let mut expr: Expr = serde_json::from_value(serde_json::json!({
            "op": "faq", "args": [], "output_idx": [], "ranges": {"i": [1, 2, 7], "j": [7, -2, 1]},
            "join": [{"on": [["i", "j"]]}], "expr": 1
        }))
        .unwrap();
        lower_expr_joins(&mut expr, &HashMap::new(), &no_shapes()).unwrap();
        let filter = expr.node_mut().unwrap().filter.as_deref_mut().unwrap();
        let marker = filter.node_mut().unwrap();
        let predicate = marker.args[0].node_mut().unwrap();
        for (gather, codes) in predicate.args.iter_mut().zip([[1, 2, 3, 4], [4, 3, 2, 1]]) {
            let gather = gather.node_mut().unwrap();
            assert_eq!(gather.op, "index");
            let table = gather.args[0].node_mut().unwrap();
            assert_eq!(table.op, "const");
            assert_eq!(
                *table.value.as_ref().unwrap().to_json(),
                serde_json::json!(codes)
            );
        }
    }

    #[test]
    fn accepts_degenerate_positional_join() {
        // key columns src/fuel resolve to their own loop symbols (the index-set
        // names name the same dimension) ⇒ positional no-op: no filter is
        // synthesized and the join is consumed.
        let join = vec![JoinClause {
            on: vec![
                ["src".into(), "sourceType".into()],
                ["fuel".into(), "fuelType".into()],
            ],
            ..Default::default()
        }];
        let mut expr = agg_with_join(join, vec!["src", "fuel"]);
        lower_expr_joins(&mut expr, &HashMap::new(), &no_shapes()).unwrap();
        let Expr::Operator(node) = &expr else {
            panic!("expr is not an operator");
        };
        assert!(node.join.is_none(), "resolved join must be consumed");
        assert!(
            node.filter.is_none(),
            "a degenerate positional join adds no filter"
        );
    }

    #[test]
    fn rejects_nonvector_join_columns_on_either_side() {
        for shape in [vec![], vec!["src".into(), "singleton".into()]] {
            let rank = shape.len();
            let shapes = HashMap::from([("row_key".into(), shape)]);
            for pair in [["row_key", "src"], ["src", "row_key"]] {
                let join = vec![JoinClause {
                    on: vec![pair.map(String::from)],
                    ..Default::default()
                }];
                let mut expr = agg_with_join(join, vec!["src", "fuel"]);
                let error = lower_expr_joins(&mut expr, &HashMap::new(), &shapes).unwrap_err();
                let message = error.to_string();
                assert!(
                    message.contains(&format!("'row_key' has rank {rank}")),
                    "{message}"
                );
                assert!(message.contains("requires a 1-D data column"), "{message}");
            }
        }
    }

    #[test]
    fn rejects_non_positional_join_as_unsupported() {
        // Left key column 'srcCol' resolves to no loop index ⇒ a join keyed on a
        // genuine data column ⇒ clear UnsupportedFeatureError.
        let join = vec![JoinClause {
            on: vec![["srcCol".into(), "sourceType".into()]],
            ..Default::default()
        }];
        let mut expr = agg_with_join(join, vec!["src", "fuel"]);
        let err = lower_expr_joins(&mut expr, &HashMap::new(), &no_shapes()).unwrap_err();
        match err {
            CompileError::UnsupportedFeatureError { feature, message } => {
                assert!(feature.contains("value-equality join"));
                assert!(message.contains("srcCol"));
            }
            other => panic!("expected UnsupportedFeatureError, got {other:?}"),
        }
    }

    #[test]
    fn rejects_right_join_column_over_an_unranged_set() {
        let join = vec![JoinClause {
            on: vec![["src".into(), "wrong_key".into()]],
            ..Default::default()
        }];
        let mut expr = agg_with_join(join, vec!["src", "fuel"]);
        let shapes = HashMap::from([("wrong_key".into(), vec!["another_relation".into()])]);
        let error = lower_expr_joins(&mut expr, &HashMap::new(), &shapes).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("'wrong_key'"), "{message}");
        assert!(message.contains("'another_relation'"), "{message}");
    }

    #[test]
    fn column_axis_uses_its_index_set_even_when_a_range_symbol_shadows_it() {
        let declared = HashSet::from(["Rows", "r"]);
        let by_set = HashMap::from([("Other", vec!["Rows"]), ("Rows", vec!["r"])]);
        assert_eq!(
            resolve_key(
                "Rows",
                &declared,
                &by_set,
                Pick::Named("r"),
                Via::ColumnAxis
            )
            .unwrap(),
            Some("r".into()),
        );
        assert_eq!(
            resolve_key("Rows", &declared, &by_set, Pick::Right, Via::Binder).unwrap(),
            Some("Rows".into()),
        );

        let join = vec![JoinClause {
            on: vec![["src".into(), "wrong_key".into()]],
            ..Default::default()
        }];
        let mut expr = agg_with_join(join, vec!["src", "Rows"]);
        let shapes = HashMap::from([("wrong_key".into(), vec!["Rows".into()])]);
        let error = lower_expr_joins(&mut expr, &HashMap::new(), &shapes).unwrap_err();
        assert!(error.to_string().contains("has axis 'Rows'"), "{error}");
    }

    #[test]
    fn rejects_empty_on_list() {
        let join = vec![JoinClause {
            on: vec![],
            ..Default::default()
        }];
        let mut expr = agg_with_join(join, vec!["src"]);
        assert!(lower_expr_joins(&mut expr, &HashMap::new(), &no_shapes()).is_err());
    }

    #[test]
    fn rejects_join_on_non_aggregate_op() {
        // A `join` smuggled onto a non-aggregate op is a build error.
        let mut bogus = Expr::operator(ExpressionNode {
            op: "+".into(),
            join: Some(vec![JoinClause {
                on: vec![["a".into(), "b".into()]],
                ..Default::default()
            }]),
            args: vec![Expr::Variable("x".into())],
            ..Default::default()
        });
        assert!(lower_expr_joins(&mut bogus, &HashMap::new(), &no_shapes()).is_err());
    }

    // -----------------------------------------------------------------
    // Two ranges over ONE index set: the self-join side assignment
    // (CONFORMANCE_SPEC §5.5.8). Numeric end-to-end coverage lives in
    // `tests/join_on_self_join.rs`; these pin the RESOLUTION itself, which
    // is where a wrong choice would become a plausible wrong number.
    // -----------------------------------------------------------------

    /// A self-join node: `out[a] = Σ_b payload[b]` over `on: [[lkey, rkey]]`,
    /// with every range in `ranges` drawing the one index set `rows`.
    fn self_join_expr(on: Vec<[String; 2]>, syms: Option<[String; 2]>, ranges: &[&str]) -> Expr {
        self_join_expr_out(on, syms, ranges, ranges[0])
    }

    /// [`self_join_expr`] with the OUTPUT symbol named explicitly, so a test can
    /// make it sort after the contracted one.
    fn self_join_expr_out(
        on: Vec<[String; 2]>,
        syms: Option<[String; 2]>,
        ranges: &[&str],
        out_sym: &str,
    ) -> Expr {
        let range_map: HashMap<String, RangeSpec> = ranges
            .iter()
            .map(|s| {
                (
                    (*s).to_string(),
                    RangeSpec::IndexSetRef {
                        from: "rows".into(),
                        of: None,
                    },
                )
            })
            .collect();
        Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(range_map),
            output_idx: Some(vec![out_sym.to_string()]),
            join: Some(vec![JoinClause {
                on,
                syms,
                ..Default::default()
            }]),
            expr: Some(Box::new(Expr::Variable("payload".into()))),
            ..Default::default()
        })
    }

    /// Two 1-D data columns over `rows`, the shape a self-join needs.
    fn self_join_shapes() -> HashMap<String, Vec<String>> {
        ["row_prior", "row_id", "payload"]
            .into_iter()
            .map(|n| (n.to_string(), vec!["rows".to_string()]))
            .collect()
    }

    fn rows_interval(size: i64) -> HashMap<String, IndexSet> {
        HashMap::from([("rows".to_string(), interval(size))])
    }

    fn gate_of(expr: &Expr) -> OnGate {
        let Expr::Operator(node) = expr else {
            panic!("not an operator");
        };
        node.join
            .as_ref()
            .and_then(|j| j.first())
            .and_then(|c| c.on_gate.clone())
            .expect("a resolved self-join attaches a drivable gate")
    }

    #[test]
    fn the_left_key_of_a_self_join_reads_at_the_output_symbol() {
        // `a` is the output index and `b` the contracted one, so canonical range
        // order is [a, b] and the LEFT key takes `a`. That is the orientation
        // "for each row, find the row whose id is my priorID" means; the other
        // one computes the NEXT row and is just as plausible a number.
        let mut expr = self_join_expr(
            vec![["row_prior".into(), "row_id".into()]],
            None,
            &["a", "b"],
        );
        lower_expr_joins(&mut expr, &rows_interval(5), &self_join_shapes()).unwrap();
        let g = gate_of(&expr);
        assert_eq!((g.sym_l.as_str(), g.sym_r.as_str()), ("a", "b"));
        assert_eq!(g.cols_l, vec![KeyColumn::Column("row_prior".into())]);
        assert_eq!(g.cols_r, vec![KeyColumn::Column("row_id".into())]);
    }

    #[test]
    fn the_default_order_does_not_depend_on_the_symbols_names() {
        // The grounded half of the rule is `output_idx`, not name order: rename
        // the output symbol to sort AFTER the contracted one and the assignment
        // must not move. (Sorting the candidates alone would flip it here, and
        // flipping it silently returns the next row instead of the previous.)
        let mut expr = self_join_expr_out(
            vec![["row_prior".into(), "row_id".into()]],
            None,
            &["z_out", "b"],
            "z_out",
        );
        lower_expr_joins(&mut expr, &rows_interval(5), &self_join_shapes()).unwrap();
        let g = gate_of(&expr);
        assert_eq!(
            (g.sym_l.as_str(), g.sym_r.as_str()),
            ("z_out", "b"),
            "the output symbol is the left side however its name sorts"
        );
    }

    #[test]
    fn explicit_syms_override_the_default_orientation() {
        let mut expr = self_join_expr(
            vec![["row_prior".into(), "row_id".into()]],
            Some(["b".into(), "a".into()]),
            &["a", "b"],
        );
        lower_expr_joins(&mut expr, &rows_interval(5), &self_join_shapes()).unwrap();
        let g = gate_of(&expr);
        assert_eq!((g.sym_l.as_str(), g.sym_r.as_str()), ("b", "a"));
    }

    #[test]
    fn a_third_range_over_the_same_index_set_is_refused_not_guessed() {
        let mut expr = self_join_expr(
            vec![["row_prior".into(), "row_id".into()]],
            None,
            &["a", "b", "c"],
        );
        let err = lower_expr_joins(&mut expr, &rows_interval(5), &self_join_shapes()).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("drawn by 3 range symbols"), "{msg}");
        assert!(msg.contains("join.syms"), "{msg}");
    }

    #[test]
    fn syms_naming_a_non_range_is_refused() {
        let mut expr = self_join_expr(
            vec![["row_prior".into(), "row_id".into()]],
            Some(["a".into(), "nope".into()]),
            &["a", "b"],
        );
        let err = lower_expr_joins(&mut expr, &rows_interval(5), &self_join_shapes()).unwrap_err();
        assert!(err.to_string().contains("'nope'"), "{err:?}");
    }

    #[test]
    fn a_join_between_two_distinct_relations_is_unaffected_by_the_side_rule() {
        // The regression guard: with one candidate per axis the default picks
        // are inert, so every existing document resolves exactly as before.
        let mut range_map = HashMap::new();
        range_map.insert(
            "l".to_string(),
            RangeSpec::IndexSetRef {
                from: "src".into(),
                of: None,
            },
        );
        range_map.insert(
            "r".to_string(),
            RangeSpec::IndexSetRef {
                from: "emf".into(),
                of: None,
            },
        );
        let mut expr = Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(range_map),
            output_idx: Some(vec![]),
            join: Some(vec![JoinClause {
                on: vec![["src_type".into(), "emf_type".into()]],
                ..Default::default()
            }]),
            expr: Some(Box::new(Expr::Number(1.0))),
            ..Default::default()
        });
        let shapes: HashMap<String, Vec<String>> = HashMap::from([
            ("src_type".to_string(), vec!["src".to_string()]),
            ("emf_type".to_string(), vec!["emf".to_string()]),
        ]);
        let isets = HashMap::from([
            ("src".to_string(), interval(4)),
            ("emf".to_string(), interval(3)),
        ]);
        lower_expr_joins(&mut expr, &isets, &shapes).unwrap();
        let g = gate_of(&expr);
        assert_eq!((g.sym_l.as_str(), g.sym_r.as_str()), ("l", "r"));
    }

    /// `out[i, j] = body` over `src_cells x tgt_cells`, gated by one overlap
    /// clause naming `src_env` / `tgt_env`.
    fn overlap_gated_expr(src_env: &[&str], tgt_env: &[&str]) -> Expr {
        let from = |set: &str| RangeSpec::IndexSetRef {
            from: set.into(),
            of: None,
        };
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(HashMap::from([
                ("i".to_string(), from("src_cells")),
                ("j".to_string(), from("tgt_cells")),
            ])),
            output_idx: Some(vec!["i".into(), "j".into()]),
            join: Some(vec![JoinClause {
                overlap: Some(crate::types::OverlapClause {
                    src_env: names(src_env),
                    tgt_env: names(tgt_env),
                    eps: None,
                    sym_src: None,
                    sym_tgt: None,
                }),
                ..Default::default()
            }]),
            expr: Some(Box::new(Expr::Number(1.0))),
            ..Default::default()
        })
    }

    fn overlap_syms(expr: &Expr) -> (Option<String>, Option<String>) {
        let Expr::Operator(node) = expr else {
            panic!("not an operator");
        };
        let ov = node.join.as_ref().unwrap()[0].overlap.as_ref().unwrap();
        (ov.sym_src.clone(), ov.sym_tgt.clone())
    }

    /// CONFORMANCE_SPEC §5.5.6: a one-name envelope side is a
    /// `[pos, verts, coord]` ring stack, and its FIRST axis names the join
    /// range, exactly as a 1-D column's only axis does. Resolving only 1-D
    /// factors left every ring-stack gate undriven: the full source x target
    /// product was walked, and the native compiler promoted the overlap
    /// template's per-pair vertex reductions over all of it.
    #[test]
    fn a_ring_stack_overlap_gate_resolves_from_its_position_axis() {
        let ring = |set: &str| vec![set.to_string(), "verts".into(), "coord".into()];
        let shapes = HashMap::from([
            ("src_poly".to_string(), ring("src_cells")),
            ("tgt_poly".to_string(), ring("tgt_cells")),
        ]);
        let mut e = overlap_gated_expr(&["src_poly"], &["tgt_poly"]);
        resolve_overlap_syms_expr(&mut e, &shapes).unwrap();
        assert_eq!(overlap_syms(&e), (Some("i".into()), Some("j".into())));

        // The 1-D column forms still resolve.
        let col = |set: &str| vec![set.to_string()];
        let shapes = HashMap::from([
            ("px".to_string(), col("src_cells")),
            ("py".to_string(), col("src_cells")),
            ("w".to_string(), col("tgt_cells")),
            ("s".to_string(), col("tgt_cells")),
            ("e".to_string(), col("tgt_cells")),
            ("n".to_string(), col("tgt_cells")),
        ]);
        let mut e = overlap_gated_expr(&["px", "py"], &["w", "s", "e", "n"]);
        resolve_overlap_syms_expr(&mut e, &shapes).unwrap();
        assert_eq!(overlap_syms(&e), (Some("i".into()), Some("j".into())));
    }

    #[test]
    fn overlap_position_axis_is_not_shadowed_by_a_same_named_range() {
        let shapes = HashMap::from([
            (
                "src".to_string(),
                vec!["src_cells".into(), "verts".into(), "coord".into()],
            ),
            (
                "tgt".to_string(),
                vec!["tgt_cells".into(), "verts".into(), "coord".into()],
            ),
        ]);
        let mut e = overlap_gated_expr(&["src"], &["tgt"]);
        let node = e.node_mut().unwrap();
        let ranges = node.ranges.as_mut().unwrap();
        let tgt = ranges.remove("j").unwrap();
        ranges.insert("src_cells".into(), tgt);
        node.output_idx.as_mut().unwrap()[1] = "src_cells".into();
        resolve_overlap_syms_expr(&mut e, &shapes).unwrap();
        assert_eq!(
            overlap_syms(&e),
            (Some("i".into()), Some("src_cells".into()))
        );
    }

    /// A factor whose rank does not match its list's arity is an error
    /// (CONFORMANCE_SPEC §5.5.6), checked on EVERY factor of both sides, not
    /// only the first: a 1-D column named alone, a ring stack named with a
    /// partner, or a list with an unsupported length.
    #[test]
    fn an_overlap_factor_of_the_wrong_rank_is_an_error() {
        let col = || vec!["src_cells".to_string()];
        let ring = || vec!["tgt_cells".to_string(), "verts".into(), "coord".into()];
        let shapes = HashMap::from([
            ("col".to_string(), col()),
            ("col2".to_string(), col()),
            ("ring".to_string(), ring()),
            ("ring2".to_string(), ring()),
        ]);
        let rank_error = |src: &[&str], tgt: &[&str]| -> String {
            let mut e = overlap_gated_expr(src, tgt);
            let err = resolve_overlap_syms_expr(&mut e, &shapes)
                .expect_err("a wrong-rank factor must be refused");
            assert_eq!(err.code(), Some(JOIN_OVERLAP));
            err.to_string()
        };

        let msg = rank_error(&["col"], &["ring", "ring2"]);
        assert!(msg.contains("E_TREEWALK_JOIN_OVERLAP"), "{msg}");
        assert!(msg.contains("`col`"), "{msg}");

        // The FIRST factor is right and the second is not.
        let msg = rank_error(&["col", "ring"], &["ring"]);
        assert!(msg.contains("E_TREEWALK_JOIN_OVERLAP"), "{msg}");
        assert!(msg.contains("`ring`") && msg.contains("src_env"), "{msg}");

        // A list of three names has no reading.
        let msg = rank_error(&["col", "col2", "col"], &["ring"]);
        assert!(msg.contains("got 3"), "{msg}");

        let mut ok = overlap_gated_expr(&["col", "col2"], &["ring"]);
        assert!(resolve_overlap_syms_expr(&mut ok, &shapes).is_ok());
        assert!(rank_error(&["undeclared"], &["ring"]).contains("no declared shape"));
    }

    /// The parameters an overlap gate's envelope factors read are build-time
    /// data like an `on` key column's (§5.5.6 / §5.5.8): rings computed from a
    /// grid's origin and spacing put both in the cone, so the build bakes them.
    #[test]
    fn the_join_key_cone_follows_overlap_envelope_factors() {
        let gated = overlap_gated_expr(&["src_poly"], &["tgt_poly"]);
        let src_def = Expr::operator(ExpressionNode {
            op: "+".into(),
            args: vec![Expr::Variable("x0".into()), Expr::Variable("dx".into())],
            ..Default::default()
        });
        let tgt_def = Expr::Variable("y0".into());
        let defs: HashMap<&str, &Expr> = [("src_poly", &src_def), ("tgt_poly", &tgt_def)]
            .into_iter()
            .collect();
        let cone = join_key_cone([&gated], [], |n| defs.get(n).copied());
        for name in ["src_poly", "tgt_poly", "x0", "dx", "y0"] {
            assert!(cone.contains(name), "{name} missing from {cone:?}");
        }
    }

    #[test]
    fn noop_when_no_join_present() {
        // An aggregate node with no join clause resolves trivially, and the walk
        // recurses into nested children without spurious errors.
        let mut agg = Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(HashMap::from([(
                "i".to_string(),
                RangeSpec::Interval([1, 3]),
            )])),
            output_idx: Some(vec![]),
            expr: Some(Box::new(Expr::Variable("x".into()))),
            args: vec![Expr::Variable("x".into())],
            ..Default::default()
        });
        lower_expr_joins(&mut agg, &HashMap::new(), &no_shapes()).unwrap();
        let Expr::Operator(node) = &agg else {
            panic!("expr is not an operator");
        };
        assert!(node.filter.is_none(), "no join ⇒ no synthesized filter");
    }

    /// A two-clause node over `l` (from `ls`) and `r` (from `rs`), with 1-D data
    /// columns `kl`/`cl` over `ls` and `kr`/`cr` over `rs`, resolved.
    fn two_clause_node(second: [&str; 2]) -> ExpressionNode {
        let ranges = HashMap::from([
            (
                "l".to_string(),
                RangeSpec::IndexSetRef {
                    from: "ls".into(),
                    of: None,
                },
            ),
            (
                "r".to_string(),
                RangeSpec::IndexSetRef {
                    from: "rs".into(),
                    of: None,
                },
            ),
        ]);
        let mut expr = Expr::operator(ExpressionNode {
            op: "faq".into(),
            ranges: Some(ranges),
            output_idx: Some(vec![]),
            join: Some(vec![
                JoinClause {
                    on: vec![["kl".into(), "kr".into()]],
                    ..Default::default()
                },
                JoinClause {
                    on: vec![[second[0].into(), second[1].into()]],
                    ..Default::default()
                },
            ]),
            expr: Some(Box::new(Expr::Number(1.0))),
            ..Default::default()
        });
        let isets = HashMap::from([
            ("ls".to_string(), interval(4)),
            ("rs".to_string(), interval(4)),
        ]);
        let shapes: HashMap<String, Vec<String>> =
            [("kl", "ls"), ("cl", "ls"), ("kr", "rs"), ("cr", "rs")]
                .into_iter()
                .map(|(v, s)| (v.to_string(), vec![s.to_string()]))
                .collect();
        lower_expr_joins(&mut expr, &isets, &shapes).unwrap();
        let Expr::Operator(node) = expr else {
            panic!("expr is not an operator");
        };
        (*node).clone()
    }

    /// Two data-column clauses over one symbol pair merge into ONE resolved
    /// gate, but the join list keeps both authored clauses with their `on`
    /// lists untouched: the merge lives only in the derived gate structure.
    #[test]
    fn merged_same_pair_gates_leave_the_authored_join_list_intact() {
        let node = two_clause_node(["cl", "cr"]);
        let join = node.join.as_ref().expect("the clauses survive");
        assert_eq!(join.len(), 2, "no clause is dropped");
        let on: Vec<_> = join.iter().map(|c| c.on.clone()).collect();
        assert_eq!(
            on,
            vec![
                vec![["kl".to_string(), "kr".to_string()]],
                vec![["cl".to_string(), "cr".to_string()]],
            ],
            "each clause keeps exactly its authored pairs"
        );
        let g = join[0].on_gate.as_ref().expect("the first clause gates");
        assert_eq!(
            (g.cols_l.clone(), g.cols_r.clone()),
            (
                vec![
                    KeyColumn::Column("kl".into()),
                    KeyColumn::Column("cl".into())
                ],
                vec![
                    KeyColumn::Column("kr".into()),
                    KeyColumn::Column("cr".into())
                ],
            ),
            "one composite gate over both clauses' columns"
        );
        assert!(
            join[1].on_gate.is_none(),
            "the absorbed clause has no gate of its own"
        );
    }

    /// A constant-key clause (`[["ls","rs"]]`, the two sets' members) is not
    /// merged with a data-column clause over the same pair: the composite of a
    /// literal key and a column that is not exact integers cannot be driven,
    /// where each gate on its own can.
    #[test]
    fn a_constant_key_gate_is_not_merged_with_a_data_column_gate() {
        let node = two_clause_node(["ls", "rs"]);
        let join = node.join.as_ref().expect("the clauses survive");
        assert_eq!(join.len(), 2);
        let g0 = join[0].on_gate.as_ref().expect("the data clause gates");
        let g1 = join[1].on_gate.as_ref().expect("the constant clause gates");
        assert_eq!(g0.cols_l, vec![KeyColumn::Column("kl".into())]);
        assert!(matches!(g1.cols_l[..], [KeyColumn::Const { .. }]));
    }
}
