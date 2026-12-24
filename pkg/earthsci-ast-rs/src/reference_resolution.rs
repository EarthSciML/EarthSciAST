//! Build-time reference resolution for the semiring-FAQ unified IR: the
//! intra-document node-id / index-set dependency DAG.
//!
//! Not to be confused with [`crate::ref_loading`], which inlines cross-file
//! `{ "ref": ... }` subsystem mounts at load time — this module never touches
//! the filesystem; it wires id-addressed edges inside one document.
//!
//! Implements *node addressing* and *reference-edge resolution* — the hard
//! prerequisite the §6.1 cadence-partition pass of the
//! `semiring-faq-unified-ir` RFC calls out:
//!
//! > "node addressing — referencing a node by id — is a hard prerequisite: the
//! > pass cannot be built until `from_faq` and join references are real edges
//! > in this DAG."
//!
//! The partition pass classifies every node by cadence (`CONST` / `DISCRETE` /
//! `CONTINUOUS`) by walking the *inter-node* dependency DAG bottom-up
//! (`class(n) = max` over inputs). For that walk to exist, three kinds of
//! name/id reference in the document must be resolved into real, queryable
//! graph edges (RFC §6.1 "Propagation"):
//!
//! * an aggregate node → an index set it references (`ranges[*].from`);
//! * a `kind:"derived"` index set → its `from_faq` node (by stable id);
//! * an aggregate `join.on` factor → the factor it names.
//!
//! Like the Julia and Python bindings, this pass operates on the **raw parsed
//! document** ([`serde_json::Value`]) rather than the typed [`crate::types`]
//! structs — not because the typed layer lacks these fields (it carries every
//! one: `EsmFile.index_sets`, `ExpressionNode.id`, the `from` of
//! `RangeSpec::IndexSetRef`, and `ExpressionNode.join`) but for parity with the
//! Julia and Python passes, which have no typed layer and resolve references
//! straight from the parsed JSON. Working the same raw shape keeps the three
//! bindings byte-for-byte in step.
//! The pass is self-contained and additive — a document using none of these
//! features yields an empty-but-valid graph.
//!
//! The [`ReferenceGraph`] output is the queryable surface the partition pass
//! consumes: [`ReferenceGraph::dependencies`] / [`ReferenceGraph::dependents`]
//! give the DAG adjacency, and [`ReferenceGraph::topological_order`] both
//! detects reference cycles (an out-of-scope implicit/iterative solve, RFC §6.1
//! "Acyclicity") and yields a bottom-up evaluation order.

use crate::json_visit::pointer_token;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use std::collections::HashSet;
use thiserror::Error;

/// Deprecated alias of [`ReferenceResolutionError`].
///
/// API_SPEC.md §8 item 10: Julia, Python and Go all raise
/// `ReferenceResolutionError`; this binding alone spelled it `ReferenceError`.
/// The canonical spelling is now `ReferenceResolutionError`; this alias is kept
/// for one minor per API_SPEC.md §10 and will be removed at the next major.
#[deprecated(
    since = "0.2.0",
    note = "renamed to `ReferenceResolutionError` (API_SPEC.md §8 item 10)"
)]
pub type ReferenceError = ReferenceResolutionError;

/// A reference could not be resolved, or the reference graph has a cycle.
///
/// Variant names are deliberately cross-language-compatible so the Julia,
/// Python, and Rust bindings report the same failure mode under the same name
/// (mirrors the `E_REF_*` codes in the Python binding).
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum ReferenceResolutionError {
    /// A `ranges[*].from` names an index set not declared in `index_sets`.
    #[error(
        "undeclared index set '{name}' referenced by range '{index}' of node {node} (model '{model}', at {path})"
    )]
    UndeclaredIndexSet {
        name: String,
        index: String,
        node: String,
        model: String,
        path: String,
    },

    /// A `kind:"derived"` index set's `from_faq` names no expression-node id.
    ///
    /// Resolved at DOCUMENT scope (esm-spec.md §9.7.5); `model` names the model
    /// whose graph was being built when the lookup failed.
    #[error(
        "derived index set '{index_set}' references from_faq '{from_faq}', which is not the id of any expression node in the document (model '{model}')"
    )]
    UnknownFaqNode {
        index_set: String,
        from_faq: String,
        model: String,
    },

    /// Two expression nodes in the same DOCUMENT share an explicit `id`:
    /// `duplicate_node_id` (esm-spec §4.7), which `validate()` also reports,
    /// at every node carrying the id ([`duplicate_node_id_errors`]).
    ///
    /// Node ids are unique per document, not per model (esm-spec.md §9.7.5);
    /// when the two occurrences are in different models the paths are
    /// model-qualified and `model` names the second occurrence's model.
    #[error(
        "{code}: duplicate expression-node id '{id}' in model '{model}' (at {path} and {first})",
        code = crate::diagnostic::codes::DUPLICATE_NODE_ID
    )]
    DuplicateNodeId {
        id: String,
        model: String,
        path: String,
        first: String,
    },

    /// A `join.on` factor reference names nothing in the node's scope.
    #[error(
        "join factor '{factor}' of node {node} names no range, output index, factor arg, declared variable, or index set in scope (model '{model}', at {path})"
    )]
    UnresolvedJoinFactor {
        factor: String,
        node: String,
        model: String,
        path: String,
    },

    /// A directed cycle exists among the reference edges (RFC §6.1 acyclicity).
    #[error("reference cycle detected: {}", .path.join(" -> "))]
    ReferenceCycle { path: Vec<String> },
}

/// The three kinds of vertex in the reference graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertexKind {
    /// An expression node (aggregate / `id`-bearing).
    Node,
    /// A declared `index_sets` entry.
    IndexSet,
    /// A factor named by a `join.on` reference.
    Factor,
}

/// The three kinds of reference edge (RFC §6.1 "Propagation").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    /// Aggregate node → the index set it iterates (`ranges[*].from`).
    RangeFrom,
    /// `kind:"derived"` index set → the node that materialises it (`from_faq`).
    FromFaq,
    /// Aggregate node → a factor named by `join.on`.
    JoinFactor,
}

/// A vertex in the reference graph, addressed by a kind-namespaced `key`.
///
/// `key` is `"{kind}:{name}"`. For a [`VertexKind::Node`] vertex `name` is the
/// node's stable address: its explicit `id` when present, else its structural
/// path (e.g. `equations/0/rhs/expr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceVertex {
    pub key: String,
    pub kind: VertexKind,
    pub name: String,
    pub op: Option<String>,
    pub node_id: Option<String>,
    pub path: Option<String>,
}

/// A directed `source → target` edge: *source references / depends on target*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceEdge {
    pub source: String,
    pub target: String,
    pub kind: EdgeKind,
}

/// The resolved reference DAG for one model — the partition pass's input.
///
/// Edges point from a vertex to a vertex it *depends on*, so a bottom-up
/// ([`topological_order`](ReferenceGraph::topological_order)) walk visits each
/// vertex after its dependencies — the order `class(n) = max(class(inputs))`
/// propagation needs.
#[derive(Debug, Clone, Default)]
pub struct ReferenceGraph {
    pub model: String,
    pub vertices: IndexMap<String, ReferenceVertex>,
    pub edges: Vec<ReferenceEdge>,
    out: IndexMap<String, Vec<String>>,
    incoming: IndexMap<String, Vec<String>>,
}

impl ReferenceGraph {
    fn ensure_vertex(&mut self, vertex: ReferenceVertex) {
        if !self.vertices.contains_key(&vertex.key) {
            self.out.entry(vertex.key.clone()).or_default();
            self.incoming.entry(vertex.key.clone()).or_default();
            self.vertices.insert(vertex.key.clone(), vertex);
        }
    }

    fn add_edge(&mut self, source: &str, target: &str, kind: EdgeKind) {
        self.edges.push(ReferenceEdge {
            source: source.to_string(),
            target: target.to_string(),
            kind,
        });
        self.out
            .entry(source.to_string())
            .or_default()
            .push(target.to_string());
        self.incoming
            .entry(target.to_string())
            .or_default()
            .push(source.to_string());
    }

    /// Vertices `key` references / depends on (its out-neighbours).
    pub fn dependencies(&self, key: &str) -> Vec<String> {
        self.out.get(key).cloned().unwrap_or_default()
    }

    /// Vertices that reference / depend on `key` (its in-neighbours).
    pub fn dependents(&self, key: &str) -> Vec<String> {
        self.incoming.get(key).cloned().unwrap_or_default()
    }

    /// All edges of a given kind, in insertion order.
    pub fn edges_of_kind(&self, kind: EdgeKind) -> Vec<&ReferenceEdge> {
        self.edges.iter().filter(|e| e.kind == kind).collect()
    }

    /// Return a reference cycle as a vertex-key path (`[v, …, v]`), or `None`.
    ///
    /// Three-colour DFS over the dependency edges, deterministic (sorted
    /// vertices, sorted neighbours).
    pub fn detect_cycle(&self) -> Option<Vec<String>> {
        #[derive(Clone, Copy, PartialEq)]
        enum Colour {
            White,
            Grey,
            Black,
        }
        let mut colour: IndexMap<String, Colour> = self
            .vertices
            .keys()
            .map(|k| (k.clone(), Colour::White))
            .collect();
        let mut starts: Vec<String> = self.vertices.keys().cloned().collect();
        starts.sort();

        for start in starts {
            if colour.get(&start).copied().unwrap_or(Colour::White) != Colour::White {
                continue;
            }
            let mut stack: Vec<(String, usize)> = vec![(start.clone(), 0)];
            let mut path: Vec<String> = vec![start.clone()];
            colour.insert(start.clone(), Colour::Grey);
            while let Some((node, i)) = stack.last().cloned() {
                let mut neigh = self.out.get(&node).cloned().unwrap_or_default();
                neigh.sort();
                if i < neigh.len() {
                    stack.last_mut().unwrap().1 = i + 1;
                    let nxt = neigh[i].clone();
                    match colour.get(&nxt).copied().unwrap_or(Colour::White) {
                        Colour::Grey => {
                            let idx = path.iter().position(|p| *p == nxt).unwrap_or(0);
                            let mut cyc: Vec<String> = path[idx..].to_vec();
                            cyc.push(nxt);
                            return Some(cyc);
                        }
                        Colour::White => {
                            colour.insert(nxt.clone(), Colour::Grey);
                            stack.push((nxt.clone(), 0));
                            path.push(nxt);
                        }
                        Colour::Black => {}
                    }
                } else {
                    colour.insert(node.clone(), Colour::Black);
                    stack.pop();
                    path.pop();
                }
            }
        }
        None
    }

    /// Bottom-up order (dependencies before dependents).
    ///
    /// Errors with [`ReferenceResolutionError::ReferenceCycle`] if the graph is cyclic —
    /// a cycle among reference edges is an out-of-scope implicit/iterative solve
    /// (RFC §6.1 "Acyclicity").
    pub fn topological_order(&self) -> Result<Vec<String>, ReferenceResolutionError> {
        // Two deliberate passes rather than one Kahn sweep: `detect_cycle`'s
        // DFS reports the actual cycle PATH (Kahn's leftover-vertex set
        // cannot name the path), and the wave loop below emits ready vertices
        // in sorted-key order per wave, keeping the materialization order
        // deterministic. Document node counts are small, so the O(V²) scan
        // is irrelevant; after the cycle check the no-progress break is
        // unreachable.
        if let Some(cyc) = self.detect_cycle() {
            return Err(ReferenceResolutionError::ReferenceCycle { path: cyc });
        }
        let mut emitted: Vec<String> = Vec::new();
        let mut done: HashSet<String> = HashSet::new();
        let mut keys: Vec<String> = self.vertices.keys().cloned().collect();
        keys.sort();
        while emitted.len() < self.vertices.len() {
            let mut progressed = false;
            for k in &keys {
                if done.contains(k) {
                    continue;
                }
                let deps = self.out.get(k).cloned().unwrap_or_default();
                if deps.iter().all(|d| done.contains(d)) {
                    emitted.push(k.clone());
                    done.insert(k.clone());
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        Ok(emitted)
    }
}

fn node_key(addr: &str) -> String {
    format!("node:{addr}")
}
fn index_set_key(name: &str) -> String {
    format!("index_set:{name}")
}
fn factor_key(name: &str) -> String {
    format!("factor:{name}")
}

fn nonempty_str(value: Option<&Value>) -> Option<&str> {
    value.and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

/// Which binder class a `join` name resolves to, or `None`.
///
/// An `on` key column is POLYMORPHIC (esm-spec §4.9.5): it may name a loop
/// symbol bound by the enclosing `ranges`, a document-scoped index set
/// (§9.7.5), or a declared component-local variable — a value-invention bin
/// buffer. A binding that diagnoses such a name "must do so against the
/// variable AND index-set registries", not against node-local names alone.
///
/// The classes are tested in the order CONFORMANCE_SPEC §5.5.6 fixes, because a
/// node-local binder SHADOWS a same-named declared variable (esm-spec §4.3.1
/// permits one string to be a variable reference outside an aggregate and an
/// index symbol inside one):
///
/// 1. a name the node BINDS — a `ranges` key or a symbolic `output_idx` entry —
///    tested FIRST;
/// 2. a node-local string factor `arg`;
/// 3. a declared component-local variable (the model's variable registry);
/// 4. a document-scoped index set.
///
/// Anything else is unresolvable and raises `E_REF_UNRESOLVED_JOIN_FACTOR`.
/// Nothing here widens the check to "accept any string": a name in none of the
/// four registries is still a typo and is still reported.
fn join_binder_class(
    map: &Map<String, Value>,
    name: &str,
    variables: Option<&Map<String, Value>>,
    index_sets: Option<&Map<String, Value>>,
) -> Option<JoinBinder> {
    if name.is_empty() {
        return None;
    }
    // 1. node-local binders (these shadow a same-named variable)
    if let Some(ranges) = map.get("ranges").and_then(|v| v.as_object())
        && ranges.contains_key(name)
    {
        return Some(JoinBinder::Range);
    }
    if let Some(oi) = map.get("output_idx").and_then(|v| v.as_array())
        && oi.iter().any(|o| o.as_str() == Some(name))
    {
        return Some(JoinBinder::OutputIdx);
    }
    // 2. node-local string factor args
    if let Some(args) = map.get("args").and_then(|v| v.as_array())
        && args.iter().any(|a| a.as_str() == Some(name))
    {
        return Some(JoinBinder::Arg);
    }
    // 3. the model's variable registry — where a bin buffer lives
    if variables.map(|v| v.contains_key(name)).unwrap_or(false) {
        return Some(JoinBinder::Variable);
    }
    // 4. the document-scoped index-set registry
    if index_sets.map(|v| v.contains_key(name)).unwrap_or(false) {
        return Some(JoinBinder::IndexSet);
    }
    None
}

/// The binder classes a `join` name may resolve to (CONFORMANCE_SPEC §5.5.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinBinder {
    Range,
    OutputIdx,
    Arg,
    Variable,
    IndexSet,
}

/// Diagnose one `join` name, or return the unresolved-join-factor error.
fn check_join_name(
    map: &Map<String, Value>,
    name: Option<&str>,
    variables: Option<&Map<String, Value>>,
    index_sets: Option<&Map<String, Value>>,
    node_key: &str,
    model_name: &str,
    path: &str,
) -> Result<(), ReferenceResolutionError> {
    let resolved = name
        .and_then(|n| join_binder_class(map, n, variables, index_sets))
        .is_some();
    if resolved {
        Ok(())
    } else {
        Err(ReferenceResolutionError::UnresolvedJoinFactor {
            factor: name.unwrap_or("").to_string(),
            node: node_key.to_string(),
            model: model_name.to_string(),
            path: path.to_string(),
        })
    }
}

/// One id-bearing expression node, as the `from_faq` scope sees it.
#[derive(Clone, Debug)]
struct DocNode {
    addr: String,
    path: String,
    op: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn register_and_process(
    map: &Map<String, Value>,
    path: &str,
    model_name: &str,
    index_sets: Option<&Map<String, Value>>,
    variables: Option<&Map<String, Value>>,
    graph: &mut ReferenceGraph,
    id_to_addr: &mut IndexMap<String, DocNode>,
) -> Result<(), ReferenceResolutionError> {
    let op = map.get("op").and_then(|v| v.as_str());
    let nid = nonempty_str(map.get("id"));
    let is_agg = op.map(crate::faq::is_faq_op).unwrap_or(false);
    // only aggregate / FAQ nodes and any node carrying an explicit id become
    // addressable vertices.
    if !is_agg && nid.is_none() {
        return Ok(());
    }
    let addr = nid
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.to_string());
    let key = node_key(&addr);

    if let Some(id) = nid {
        if let Some(first) = id_to_addr.get(id) {
            return Err(ReferenceResolutionError::DuplicateNodeId {
                id: id.to_string(),
                model: model_name.to_string(),
                path: path.to_string(),
                first: first.path.clone(),
            });
        }
        id_to_addr.insert(
            id.to_string(),
            DocNode {
                addr: addr.clone(),
                path: path.to_string(),
                op: op.map(|s| s.to_string()),
            },
        );
    }

    graph.ensure_vertex(ReferenceVertex {
        key: key.clone(),
        kind: VertexKind::Node,
        name: addr.clone(),
        op: op.map(|s| s.to_string()),
        node_id: nid.map(|s| s.to_string()),
        path: Some(path.to_string()),
    });

    // ranges[*].from -> index set
    if let Some(ranges) = map.get("ranges").and_then(|v| v.as_object()) {
        for (idx_name, spec) in ranges {
            if let Some(spec_obj) = spec.as_object()
                && let Some(from) = spec_obj.get("from")
            {
                let target = from.as_str().unwrap_or("");
                let declared = index_sets.map(|m| m.contains_key(target)).unwrap_or(false);
                if target.is_empty() || !declared {
                    return Err(ReferenceResolutionError::UndeclaredIndexSet {
                        name: target.to_string(),
                        index: idx_name.clone(),
                        node: key.clone(),
                        model: model_name.to_string(),
                        path: path.to_string(),
                    });
                }
                graph.add_edge(&key, &index_set_key(target), EdgeKind::RangeFrom);
            }
        }
    }

    // join[*].on[*] -> factor
    if let Some(join) = map.get("join").and_then(|v| v.as_array()) {
        for clause in join {
            let on = match clause.get("on").and_then(|v| v.as_array()) {
                Some(on) => on,
                None => continue,
            };
            for pair in on {
                let reference = pair
                    .as_array()
                    .and_then(|p| p.first())
                    .and_then(|v| v.as_str());
                check_join_name(
                    map, reference, variables, index_sets, &key, model_name, path,
                )?;
                // BOTH key columns are references (esm-spec §4.9.5). Only the
                // LEFT one carries the graph edge: the JoinFactor edge kind
                // records the node's own key-column dependency, and the right
                // column is frequently a document-scoped index set, which
                // already has its own vertex kind. The right column is
                // DIAGNOSED here and left un-edged, which is what makes
                // `aggregate/join_filter.esm`'s ["src", "sourceType"] resolve
                // through the index-set class without inventing a
                // `factor:sourceType` twin of `index_set:sourceType`.
                //
                // A non-string right column is a SCHEMA defect
                // (tests/invalid/faq/join_on_key_not_string.esm pins it
                // there) and is not re-diagnosed as a reference error.
                if let Some(right) = pair.as_array().and_then(|p| p.get(1))
                    && let Some(r) = right.as_str()
                {
                    check_join_name(map, Some(r), variables, index_sets, &key, model_name, path)?;
                }
                match reference {
                    Some(r) => {
                        graph.ensure_vertex(ReferenceVertex {
                            key: factor_key(r),
                            kind: VertexKind::Factor,
                            name: r.to_string(),
                            op: None,
                            node_id: None,
                            path: None,
                        });
                        graph.add_edge(&key, &factor_key(r), EdgeKind::JoinFactor);
                    }
                    None => unreachable!("check_join_name rejects a non-string left column"),
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk(
    value: &Value,
    path: &str,
    model_name: &str,
    index_sets: Option<&Map<String, Value>>,
    variables: Option<&Map<String, Value>>,
    graph: &mut ReferenceGraph,
    id_to_addr: &mut IndexMap<String, DocNode>,
) -> Result<(), ReferenceResolutionError> {
    match value {
        Value::Object(map) => {
            if map.contains_key("op") {
                register_and_process(
                    map, path, model_name, index_sets, variables, graph, id_to_addr,
                )?;
            }
            for (k, v) in map {
                walk(
                    v,
                    &format!("{path}/{}", pointer_token(k)),
                    model_name,
                    index_sets,
                    variables,
                    graph,
                    id_to_addr,
                )?;
            }
        }
        Value::Array(arr) => {
            for (i, v) in arr.iter().enumerate() {
                walk(
                    v,
                    &format!("{path}/{i}"),
                    model_name,
                    index_sets,
                    variables,
                    graph,
                    id_to_addr,
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The model members whose expression trees carry addressable nodes.
const WALK_ROOTS: [&str; 2] = ["equations", "initialization_equations"];

/// `duplicate_node_id` (esm-spec §4.7) at the pointer of EVERY expression
/// node whose `id` another node of the document also carries, so no
/// traversal order decides which occurrence is the duplicate. Walks the
/// places [`collect_document_node_ids`] does — each model's [`WALK_ROOTS`] —
/// over the typed document, models in sorted order.
pub(crate) fn duplicate_node_id_errors(
    file: &crate::EsmFile,
) -> Vec<crate::validate::StructuralError> {
    fn walk(expr: &crate::Expr, path: String, out: &mut IndexMap<String, Vec<String>>) {
        let crate::Expr::Operator(node) = expr else {
            return;
        };
        if let Some(id) = node.id.as_deref().filter(|id| !id.is_empty()) {
            out.entry(id.to_string()).or_default().push(path.clone());
        }
        node.for_each_child_keyed(&mut |key, child| walk(child, format!("{path}/{key}"), out));
    }
    let mut occurrences: IndexMap<String, Vec<String>> = IndexMap::new();
    let mut models: Vec<_> = file.models.iter().flatten().collect();
    models.sort_by(|a, b| a.0.cmp(b.0));
    for (name, model) in models {
        use crate::types::{TreeOrder, component_tree};
        for node in component_tree(
            model,
            name,
            &format!("/models/{}", pointer_token(name)),
            TreeOrder::Sorted,
        ) {
            let model = node.component;
            let roots = [
                (WALK_ROOTS[0], Some(&model.equations)),
                (WALK_ROOTS[1], model.initialization_equations.as_ref()),
            ];
            for (root, equations) in roots {
                for (i, eq) in equations.into_iter().flatten().enumerate() {
                    let base = format!("{}/{root}/{i}", node.pointer);
                    walk(&eq.lhs, format!("{base}/lhs"), &mut occurrences);
                    walk(&eq.rhs, format!("{base}/rhs"), &mut occurrences);
                }
            }
        }
    }
    occurrences
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .flat_map(|(id, paths)| {
            paths
                .into_iter()
                .map(move |path| crate::validate::StructuralError {
                    path,
                    code: crate::validate::StructuralErrorCode::DuplicateNodeId,
                    message: format!(
                        "Expression-node id '{id}' is not unique in the document (esm-spec §4.7)"
                    ),
                    details: serde_json::json!({ "id": id }),
                })
        })
        .collect()
}

/// Collect every explicit expression-node `id` under one model's `value`.
fn collect_ids(
    value: &Value,
    path: &str,
    model_name: &str,
    nodes: &mut IndexMap<String, DocNode>,
) -> Result<(), ReferenceResolutionError> {
    match value {
        Value::Object(map) => {
            if map.contains_key("op")
                && let Some(id) = nonempty_str(map.get("id"))
            {
                let qualified = format!("models/{model_name}/{path}");
                if let Some(first) = nodes.get(id) {
                    return Err(ReferenceResolutionError::DuplicateNodeId {
                        id: id.to_string(),
                        model: model_name.to_string(),
                        path: qualified,
                        first: first.path.clone(),
                    });
                }
                nodes.insert(
                    id.to_string(),
                    DocNode {
                        addr: id.to_string(),
                        path: qualified,
                        op: map
                            .get("op")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                    },
                );
            }
            for (k, v) in map {
                collect_ids(
                    v,
                    &format!("{path}/{}", pointer_token(k)),
                    model_name,
                    nodes,
                )?;
            }
        }
        Value::Array(arr) => {
            for (i, v) in arr.iter().enumerate() {
                collect_ids(v, &format!("{path}/{i}"), model_name, nodes)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Every explicit expression-node `id` in `document`, keyed by id.
///
/// `from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5): a document-scoped
/// `index_sets` entry is visible to every model, so the node it names may live
/// in any of them. This pass therefore runs over all models BEFORE any single
/// model's graph is built.
///
/// Because ids from different models share one namespace, uniqueness is a
/// DOCUMENT-wide requirement: a duplicate `id` anywhere in the document is
/// [`ReferenceResolutionError::DuplicateNodeId`].
fn collect_document_node_ids(
    document: &Value,
) -> Result<IndexMap<String, DocNode>, ReferenceResolutionError> {
    fn collect_model(
        model: &Value,
        name: &str,
        prefix: &str,
        nodes: &mut IndexMap<String, DocNode>,
    ) -> Result<(), ReferenceResolutionError> {
        for root in WALK_ROOTS {
            if let Some(v) = model.get(root) {
                collect_ids(v, &format!("{prefix}{root}"), name, nodes)?;
            }
        }
        if let Some(subs) = model.get("subsystems").and_then(Value::as_object) {
            for (key, sub) in subs {
                collect_model(
                    sub,
                    name,
                    &format!("{prefix}subsystems/{}/", pointer_token(key)),
                    nodes,
                )?;
            }
        }
        Ok(())
    }
    let mut nodes = IndexMap::new();
    if let Some(models) = document.get("models").and_then(|v| v.as_object()) {
        for (model_name, model) in models {
            collect_model(model, model_name, "", &mut nodes)?;
        }
    }
    Ok(nodes)
}

/// Deprecated alias of [`build_reference_graph`].
///
/// API_SPEC.md §8 item 17: the explicit index-set registry is an optional
/// TRAILING argument of `build_reference_graph`, not a separate name. This
/// alias is deprecated and will be removed at the next major (API_SPEC.md
/// §10).
#[deprecated(
    since = "0.2.0",
    note = "the registry is now the trailing argument of `build_reference_graph` (API_SPEC.md §8 item 17)"
)]
pub fn build_reference_graph_with_index_sets(
    model: &Value,
    model_name: &str,
    doc_index_sets: Option<&Map<String, Value>>,
) -> Result<ReferenceGraph, ReferenceResolutionError> {
    build_reference_graph(model, model_name, doc_index_sets)
}

/// Resolve the reference edges of one `model` value into a graph, against the
/// **document-scoped** `index_sets` registry.
///
/// One name, with the registry as an optional TRAILING argument (API_SPEC.md
/// §8 item 17) — the shape Python (`index_sets=None`) and Go (`docIndexSets`)
/// already have. Pass `None` for a direct caller holding only a raw model;
/// [`resolve_references`], which is the DOCUMENT-scoped entry point, derives
/// the registry from the document itself and threads it in for every model.
///
/// The `index_sets` registry is a sibling of `models`, shared by every model
/// (as in [`crate::cadence::model_with_loaders`]). An `index_sets` nested
/// inside the model itself is merged on top, and a model-level entry wins on
/// a key collision.
///
/// Errors on a duplicate node id, an undeclared `ranges[*].from` index set, a
/// `from_faq` naming no node, or an unresolved `join.on` factor. Cycles are
/// reported lazily by [`ReferenceGraph::topological_order`], or eagerly by
/// [`resolve_references`].
pub fn build_reference_graph(
    model: &Value,
    model_name: &str,
    doc_index_sets: Option<&Map<String, Value>>,
) -> Result<ReferenceGraph, ReferenceResolutionError> {
    build_reference_graph_impl(model, model_name, doc_index_sets, None)
}

/// [`build_reference_graph`], plus the document-wide `from_faq` scope.
///
/// `document_nodes` is the map [`collect_document_node_ids`] builds over every
/// model. When it is `None` the model's own nodes are the scope.
fn build_reference_graph_impl(
    model: &Value,
    model_name: &str,
    doc_index_sets: Option<&Map<String, Value>>,
    document_nodes: Option<&IndexMap<String, DocNode>>,
) -> Result<ReferenceGraph, ReferenceResolutionError> {
    let mut graph = ReferenceGraph {
        model: model_name.to_string(),
        ..Default::default()
    };

    // Merge the document-scoped registry (v0.8.0+) with any model-nested one
    // (pre-0.8.0); model-level entries take precedence on a key collision.
    let model_index_sets = model.get("index_sets").and_then(|v| v.as_object());
    let merged_index_sets: Option<Map<String, Value>> = match (doc_index_sets, model_index_sets) {
        (None, None) => None,
        (Some(d), None) => Some(d.clone()),
        (None, Some(m)) => Some(m.clone()),
        (Some(d), Some(m)) => {
            let mut merged = d.clone();
            for (k, v) in m {
                merged.insert(k.clone(), v.clone());
            }
            Some(merged)
        }
    };
    let index_sets = merged_index_sets.as_ref();

    // Pass 1 — register declared index sets as vertices.
    if let Some(is) = index_sets {
        for name in is.keys() {
            graph.ensure_vertex(ReferenceVertex {
                key: index_set_key(name),
                kind: VertexKind::IndexSet,
                name: name.clone(),
                op: None,
                node_id: None,
                path: None,
            });
        }
    }

    // Pass 2 — walk every expression node of the model and of its inline
    // subsystems (the places `collect_document_node_ids` searches for a
    // `from_faq` producer): assign a stable address, register aggregate /
    // id-bearing nodes, and add the within-node reference edges
    // (ranges[*].from, join.on). Builds id -> address for from_faq. A node's
    // outgoing edges must be in the graph wherever pass 3 can point a
    // derived index set at it, or a producer that ranges over its own
    // derived set would escape cycle detection.
    //
    // Each component's declared variable registry scopes its own `join` `on`
    // key columns: a column may name a component-local variable — a
    // value-invention bin buffer written by an earlier equation — one of the
    // three binder classes esm-spec §4.9.5 makes an `on` column polymorphic
    // over. See `join_binder_class`.
    fn walk_component(
        component: &Value,
        prefix: &str,
        model_name: &str,
        index_sets: Option<&Map<String, Value>>,
        graph: &mut ReferenceGraph,
        id_to_addr: &mut IndexMap<String, DocNode>,
    ) -> Result<(), ReferenceResolutionError> {
        let variables = component.get("variables").and_then(|v| v.as_object());
        for root in WALK_ROOTS {
            if let Some(v) = component.get(root) {
                walk(
                    v,
                    &format!("{prefix}{root}"),
                    model_name,
                    index_sets,
                    variables,
                    graph,
                    id_to_addr,
                )?;
            }
        }
        if let Some(subs) = component.get("subsystems").and_then(Value::as_object) {
            for (key, sub) in subs {
                let prefix = format!("{prefix}subsystems/{}/", pointer_token(key));
                walk_component(sub, &prefix, model_name, index_sets, graph, id_to_addr)?;
            }
        }
        Ok(())
    }
    let mut id_to_addr: IndexMap<String, DocNode> = IndexMap::new();
    walk_component(
        model,
        "",
        model_name,
        index_sets,
        &mut graph,
        &mut id_to_addr,
    )?;

    // Pass 3 — derived index sets resolve their from_faq to a node by id, at
    // DOCUMENT scope (esm-spec.md §9.7.5): the producing node may live in any
    // model, since the registry entry naming it is visible to all of them.
    let faq_scope = document_nodes.unwrap_or(&id_to_addr);
    if let Some(is) = index_sets {
        for (name, entry) in is {
            if entry.get("kind").and_then(|v| v.as_str()) == Some("derived") {
                let faq = entry.get("from_faq").and_then(|v| v.as_str());
                match faq.and_then(|f| faq_scope.get(f)) {
                    Some(target) => {
                        // The producer may belong to another model; give this
                        // graph a vertex for it so the edge has a real endpoint.
                        // Idempotent: a local producer was registered in pass 2.
                        graph.ensure_vertex(ReferenceVertex {
                            key: node_key(&target.addr),
                            kind: VertexKind::Node,
                            name: target.addr.clone(),
                            op: target.op.clone(),
                            node_id: faq.map(|s| s.to_string()),
                            path: Some(target.path.clone()),
                        });
                        graph.add_edge(
                            &index_set_key(name),
                            &node_key(&target.addr),
                            EdgeKind::FromFaq,
                        );
                    }
                    None => {
                        return Err(ReferenceResolutionError::UnknownFaqNode {
                            index_set: name.clone(),
                            from_faq: faq.unwrap_or("").to_string(),
                            model: model_name.to_string(),
                        });
                    }
                }
            }
        }
    }

    Ok(graph)
}

/// Resolve reference edges for every model in `document`.
///
/// Returns a `{model_name: ReferenceGraph}` map. Errors on any unresolved
/// reference *or* reference cycle (each model's graph is checked acyclic).
///
/// Node ids are collected from EVERY model first, so a derived index set's
/// `from_faq` may name a producer in any model (esm-spec.md §9.7.5) and a
/// duplicate id anywhere in the document is an error.
pub fn resolve_references(
    document: &Value,
) -> Result<IndexMap<String, ReferenceGraph>, ReferenceResolutionError> {
    let mut out = IndexMap::new();
    let models = match document.get("models").and_then(|v| v.as_object()) {
        Some(m) => m,
        None => return Ok(out),
    };
    // Since v0.8.0 the index_sets registry is document-scoped (a sibling of
    // `models`); thread it down so each model's ranges[*].from resolves.
    let doc_index_sets = document.get("index_sets").and_then(|v| v.as_object());
    let document_nodes = collect_document_node_ids(document)?;
    for (model_name, model) in models {
        let graph =
            build_reference_graph_impl(model, model_name, doc_index_sets, Some(&document_nodes))?;
        if let Some(cyc) = graph.detect_cycle() {
            return Err(ReferenceResolutionError::ReferenceCycle { path: cyc });
        }
        out.insert(model_name.clone(), graph);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn agg(extra: Value) -> Value {
        let mut base = json!({"op": "faq", "args": []});
        if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                b.insert(k.clone(), v.clone());
            }
        }
        base
    }

    // (1) from_faq resolves to a specific node ------------------------------

    #[test]
    fn from_faq_resolves_to_node_by_id() {
        let producer = agg(json!({"id": "edge_faq", "output_idx": ["edge"],
                                  "ranges": {"f": {"from": "faces"}}}));
        let model = json!({
            "index_sets": {
                "faces": {"kind": "interval", "size": 8},
                "edges": {"kind": "derived", "from_faq": "edge_faq"}
            },
            "equations": [{"lhs": producer, "rhs": 0}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        let from_faq = g.edges_of_kind(EdgeKind::FromFaq);
        assert_eq!(from_faq.len(), 1);
        assert_eq!(from_faq[0].source, "index_set:edges");
        assert_eq!(from_faq[0].target, "node:edge_faq");
        assert_eq!(
            g.vertices["node:edge_faq"].node_id.as_deref(),
            Some("edge_faq")
        );
        assert!(
            g.dependencies("index_set:edges")
                .contains(&"node:edge_faq".to_string())
        );
    }

    #[test]
    fn from_faq_unknown_node_id_errors() {
        let model = json!({
            "index_sets": {"edges": {"kind": "derived", "from_faq": "missing"}},
            "equations": [{"lhs": agg(json!({"id": "present"})), "rhs": 0}]
        });
        let err = build_reference_graph(&model, "M", None).unwrap_err();
        assert!(matches!(
            err,
            ReferenceResolutionError::UnknownFaqNode { .. }
        ));
    }

    #[test]
    fn duplicate_node_id_errors() {
        let model = json!({
            "equations": [
                {"lhs": agg(json!({"id": "dup"})), "rhs": 0},
                {"lhs": agg(json!({"id": "dup"})), "rhs": 0}
            ]
        });
        let err = build_reference_graph(&model, "M", None).unwrap_err();
        assert!(matches!(
            err,
            ReferenceResolutionError::DuplicateNodeId { .. }
        ));
    }

    // ranges[*].from resolves to an index set -------------------------------

    #[test]
    fn range_from_resolves_to_index_set() {
        let node = agg(json!({"output_idx": ["i"], "ranges": {"i": {"from": "cells"}}}));
        let model = json!({
            "index_sets": {"cells": {"kind": "interval", "size": 4}},
            "equations": [{"lhs": node, "rhs": 0}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        let rf = g.edges_of_kind(EdgeKind::RangeFrom);
        assert_eq!(rf.len(), 1);
        assert_eq!(rf[0].target, "index_set:cells");
        assert!(
            g.dependencies(&rf[0].source)
                .contains(&"index_set:cells".to_string())
        );
    }

    #[test]
    fn range_from_undeclared_index_set_errors() {
        let node = agg(json!({"output_idx": ["i"], "ranges": {"i": {"from": "nope"}}}));
        let model = json!({
            "index_sets": {"cells": {"kind": "interval", "size": 4}},
            "equations": [{"lhs": node, "rhs": 0}]
        });
        let err = build_reference_graph(&model, "M", None).unwrap_err();
        assert!(matches!(
            err,
            ReferenceResolutionError::UndeclaredIndexSet { .. }
        ));
    }

    #[test]
    fn dense_tuple_ranges_make_no_edge() {
        let node = agg(json!({"output_idx": ["i"], "ranges": {"i": [1, 64]}}));
        let model = json!({"equations": [{"lhs": node, "rhs": 0}]});
        let g = build_reference_graph(&model, "M", None).unwrap();
        assert!(g.edges.is_empty());
    }

    // (2) a join factor resolves to its referenced factor -------------------

    #[test]
    fn join_factor_resolves_to_arg_factor() {
        let node = agg(json!({
            "output_idx": ["county"],
            "ranges": {"county": {"from": "county"}, "src": {"from": "sourceType"}},
            "join": [{"on": [["activity", "sourceType"]]}],
            "args": ["activity", "base_rate"]
        }));
        let model = json!({
            "index_sets": {
                "county": {"kind": "categorical", "members": ["A", "B"]},
                "sourceType": {"kind": "categorical", "members": ["x"]}
            },
            "equations": [{"lhs": node, "rhs": 0}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        let jf = g.edges_of_kind(EdgeKind::JoinFactor);
        assert_eq!(jf.len(), 1);
        assert_eq!(jf[0].target, "factor:activity");
        assert_eq!(g.vertices["factor:activity"].kind, VertexKind::Factor);
        assert!(
            g.dependencies(&jf[0].source)
                .contains(&"factor:activity".to_string())
        );
    }

    #[test]
    fn join_factor_resolves_to_range_key() {
        let node = agg(json!({
            "output_idx": ["county"],
            "ranges": {"county": {"from": "county"}, "src": {"from": "sourceType"}},
            "join": [{"on": [["src", "sourceType"]]}],
            "args": ["activity"]
        }));
        let model = json!({
            "index_sets": {
                "county": {"kind": "categorical", "members": ["A"]},
                "sourceType": {"kind": "categorical", "members": ["x"]}
            },
            "equations": [{"lhs": node, "rhs": 0}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        let jf = g.edges_of_kind(EdgeKind::JoinFactor);
        assert_eq!(jf.len(), 1);
        assert_eq!(jf[0].target, "factor:src");
    }

    #[test]
    fn join_factor_unresolved_errors() {
        let node = agg(json!({
            "output_idx": ["i"],
            "ranges": {"i": {"from": "cells"}},
            "join": [{"on": [["ghost", "col"]]}],
            "args": ["activity"]
        }));
        let model = json!({
            "index_sets": {"cells": {"kind": "interval", "size": 2}},
            "equations": [{"lhs": node, "rhs": 0}]
        });
        let err = build_reference_graph(&model, "M", None).unwrap_err();
        assert!(matches!(
            err,
            ReferenceResolutionError::UnresolvedJoinFactor { .. }
        ));
    }

    /// One document declaring all four binder classes: a variable (`bin`), an
    /// index set (`cells`), a bound range (`i`) and a string arg (`w`).
    fn four_class_model(on: serde_json::Value) -> Value {
        json!({
            "index_sets": {"cells": {"kind": "interval", "size": 4}},
            "variables": {"bin": {"type": "parameter"}, "w": {"type": "parameter"}},
            "equations": [{"lhs": agg(json!({
                "id": "j",
                "args": ["w"],
                "output_idx": [],
                "ranges": {"i": {"from": "cells"}},
                "join": [{"on": [on]}]
            })), "rhs": 0}]
        })
    }

    /// A `join` `on` column resolves against ALL FOUR binder classes esm-spec
    /// §4.9.5 / CONFORMANCE_SPEC §5.5.6 require, on BOTH key columns. The
    /// variable class is the one corpus defect #3 was missing.
    #[test]
    fn join_binder_classes_all_resolve_on_both_columns() {
        for on in [
            json!(["i", "i"]),         // 1. node-local binder (ranges key)
            json!(["w", "w"]),         // 2. node-local string factor arg
            json!(["bin", "bin"]),     // 3. declared model variable — defect #3
            json!(["cells", "cells"]), // 4. document-scoped index set
        ] {
            let model = four_class_model(on.clone());
            build_reference_graph(&model, "M", None)
                .unwrap_or_else(|e| panic!("join on {on} should resolve: {e}"));
        }
    }

    /// The NEGATIVE guard: widening the scope to the variable and index-set
    /// registries must not degrade into "accept any string". A name in none of
    /// the four classes is still a typo, on either column.
    #[test]
    fn join_binder_classes_still_reject_an_undefined_name() {
        for on in [
            json!(["no_such_name", "bin"]),
            json!(["bin", "no_such_name"]),
        ] {
            let err = build_reference_graph(&four_class_model(on.clone()), "M", None).unwrap_err();
            match &err {
                ReferenceResolutionError::UnresolvedJoinFactor { factor, .. } => {
                    assert_eq!(factor, "no_such_name", "for {on}");
                }
                other => panic!("want UnresolvedJoinFactor for {on}, got {other:?}"),
            }
        }
    }

    // (3) edges are queryable by the partition pass -------------------------

    #[test]
    fn graph_is_queryable_topologically() {
        let producer = agg(json!({"id": "edge_faq", "output_idx": ["edge"],
                                  "ranges": {"f": {"from": "faces"}}}));
        let consumer = agg(json!({"output_idx": ["e"], "ranges": {"e": {"from": "edges"}}}));
        let model = json!({
            "index_sets": {
                "faces": {"kind": "interval", "size": 8},
                "edges": {"kind": "derived", "from_faq": "edge_faq"}
            },
            "equations": [{"lhs": producer, "rhs": 0}, {"lhs": consumer, "rhs": 0}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        let order = g.topological_order().unwrap();
        assert_eq!(order.len(), g.vertices.len());
        let pos = |k: &str| order.iter().position(|x| x == k).unwrap();
        assert!(pos("node:edge_faq") < pos("index_set:edges"));
        assert!(g.dependencies("index_set:faces").is_empty());
    }

    // (4) a reference cycle is detectable -----------------------------------

    #[test]
    fn reference_cycle_is_detected() {
        let producer = agg(json!({"id": "edge_faq", "output_idx": ["edge"],
                                  "ranges": {"e": {"from": "edges"}}}));
        let model = json!({
            "index_sets": {"edges": {"kind": "derived", "from_faq": "edge_faq"}},
            "equations": [{"lhs": producer, "rhs": 0}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        let cyc = g.detect_cycle().expect("cycle");
        assert_eq!(cyc.first(), cyc.last());
        assert!(cyc.contains(&"node:edge_faq".to_string()));
        assert!(cyc.contains(&"index_set:edges".to_string()));

        let doc = json!({"models": {"M": model}});
        let err = resolve_references(&doc).unwrap_err();
        assert!(matches!(
            err,
            ReferenceResolutionError::ReferenceCycle { .. }
        ));
    }

    #[test]
    fn reference_cycle_through_subsystem_producer_is_detected() {
        // The self-dependent producer of `reference_cycle_is_detected`, moved
        // into an inline subsystem: the set -> producer edge and the
        // producer -> set edge must both reach the graph.
        let producer = agg(json!({"id": "edge_faq", "output_idx": ["edge"],
                                  "ranges": {"e": {"from": "edges"}}}));
        let doc = json!({
            "index_sets": {"edges": {"kind": "derived", "from_faq": "edge_faq"}},
            "models": {"M": {"subsystems": {"Inner": {
                "equations": [{"lhs": producer, "rhs": 0}]
            }}}}
        });
        let err = resolve_references(&doc).unwrap_err();
        assert!(matches!(
            err,
            ReferenceResolutionError::ReferenceCycle { .. }
        ));
    }

    #[test]
    fn acyclic_subsystem_producer_resolves() {
        // A subsystem producer ranging over an unrelated set is not a cycle;
        // its range edge is recorded under the subsystem's path.
        let producer = agg(json!({"id": "edge_faq", "output_idx": ["edge"],
                                  "ranges": {"f": {"from": "faces"}}}));
        let doc = json!({
            "index_sets": {
                "faces": {"kind": "interval", "size": 8},
                "edges": {"kind": "derived", "from_faq": "edge_faq"}
            },
            "models": {"M": {"subsystems": {"Inner": {
                "equations": [{"lhs": producer, "rhs": 0}]
            }}}}
        });
        let graphs = resolve_references(&doc).unwrap();
        let g = &graphs["M"];
        assert!(
            g.dependencies("node:edge_faq")
                .contains(&"index_set:faces".to_string())
        );
        assert_eq!(
            g.vertices["node:edge_faq"].path.as_deref(),
            Some("subsystems/Inner/equations/0/lhs")
        );
    }

    // additive: no references -> empty graph --------------------------------

    #[test]
    fn no_references_empty_graph() {
        let model = json!({
            "variables": {"u": {"type": "unknown"}},
            "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": -1}]
        });
        let g = build_reference_graph(&model, "M", None).unwrap();
        assert!(g.edges.is_empty());
        assert!(g.detect_cycle().is_none());
    }

    #[test]
    fn resolve_references_multi_model() {
        let m1 = json!({
            "index_sets": {"cells": {"kind": "interval", "size": 4}},
            "equations": [{"lhs": agg(json!({"output_idx": ["i"], "ranges": {"i": {"from": "cells"}}})), "rhs": 0}]
        });
        let m2 = json!({"equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": 0}]});
        let doc = json!({"models": {"A": m1, "B": m2}});
        let graphs = resolve_references(&doc).unwrap();
        assert_eq!(graphs.len(), 2);
        assert_eq!(graphs["A"].edges_of_kind(EdgeKind::RangeFrom).len(), 1);
        assert!(graphs["B"].edges.is_empty());
    }

    // Since v0.8.0 the index_sets registry is document-scoped (a sibling of
    // `models`); ranges[*].from must resolve against it even when the model
    // itself declares no index_sets. -------------------------------------

    #[test]
    fn document_scoped_index_sets_resolve() {
        let node = agg(json!({"output_idx": ["i"], "ranges": {"i": {"from": "cells"}}}));
        let doc = json!({
            "index_sets": {"cells": {"kind": "interval", "size": 4}},
            "models": {"M": {"equations": [{"lhs": node, "rhs": 0}]}}
        });
        let graphs = resolve_references(&doc).unwrap();
        let g = &graphs["M"];
        let rf = g.edges_of_kind(EdgeKind::RangeFrom);
        assert_eq!(rf.len(), 1);
        assert_eq!(rf[0].target, "index_set:cells");
        // The document-scoped index set is registered as a vertex too.
        assert!(g.vertices.contains_key("index_set:cells"));
    }

    #[test]
    fn document_and_model_scoped_index_sets_merge() {
        // A `faces` set at the document scope and a `cells` set nested in the
        // model (pre-0.8.0 shape) must both resolve — merge, don't replace.
        let node = agg(json!({
            "output_idx": ["i"],
            "ranges": {"i": {"from": "cells"}, "f": {"from": "faces"}}
        }));
        let doc = json!({
            "index_sets": {"faces": {"kind": "interval", "size": 8}},
            "models": {"M": {
                "index_sets": {"cells": {"kind": "interval", "size": 4}},
                "equations": [{"lhs": node, "rhs": 0}]
            }}
        });
        let graphs = resolve_references(&doc).unwrap();
        let g = &graphs["M"];
        assert_eq!(g.edges_of_kind(EdgeKind::RangeFrom).len(), 2);
        assert!(g.vertices.contains_key("index_set:faces"));
        assert!(g.vertices.contains_key("index_set:cells"));
    }

    /// API_SPEC.md §8 item 17: ONE name, with the document-scoped registry as
    /// an optional TRAILING argument rather than a second function.
    #[test]
    fn document_registry_is_a_trailing_argument() {
        let node = agg(json!({"output_idx": ["i"], "ranges": {"i": {"from": "cells"}}}));
        let model = json!({"equations": [{"lhs": node, "rhs": 0}]});
        let registry: Map<String, Value> = json!({"cells": {"kind": "interval", "size": 4}})
            .as_object()
            .expect("object")
            .clone();

        // Without the registry the range names an undeclared index set.
        let e = build_reference_graph(&model, "M", None).unwrap_err();
        assert!(matches!(
            e,
            ReferenceResolutionError::UndeclaredIndexSet { .. }
        ));

        // With it, the range resolves against the document scope.
        let g = build_reference_graph(&model, "M", Some(&registry)).expect("resolves");
        assert!(g.vertices.contains_key("index_set:cells"));
        assert_eq!(g.edges_of_kind(EdgeKind::RangeFrom).len(), 1);
    }
}
