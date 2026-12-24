package esm

// reference_graph.go implements build-time NODE ADDRESSING and reference-edge
// resolution for the semiring-FAQ unified IR — the hard prerequisite the §6.1
// cadence-partition pass of the `semiring-faq-unified-ir` RFC calls out:
//
//	"node addressing — referencing a node by id — is a hard prerequisite: the
//	 pass cannot be built until `from_faq` and join references are real edges
//	 in this DAG."
//
// The partition pass classifies every node by cadence (CONST / DISCRETE /
// CONTINUOUS) by walking the INTER-NODE dependency DAG bottom-up
// (class(n) = max over inputs). For that walk to exist, three kinds of name/id
// reference in the document must be resolved into real, queryable graph edges
// (RFC §6.1 "Propagation"):
//
//   - an aggregate node → an index set it references (`ranges[*].from`);
//   - a `kind:"derived"` index set → its `from_faq` node (by stable id);
//   - an aggregate `join.on` factor → the factor it names.
//
// Like the Julia, Python, and Rust bindings, this pass operates on the RAW
// document view (a decoded `map[string]any`), not the typed ExprNode tree. The
// raw view is what gives every node its STRUCTURAL PATH (`equations/0/rhs/expr`)
// — the stable address a node without an explicit `id` is known by — spelled
// with the document's own JSON key names, so an address minted here means the
// same thing in every binding. BuildReferenceGraphFromModel /
// ResolveReferencesInFile are typed conveniences that render an ESMFile to that
// view first.
//
// The output ReferenceGraph is the queryable surface the partition pass
// consumes: Dependencies / Dependents give the DAG adjacency, and
// TopologicalOrder both detects reference cycles (an out-of-scope
// implicit/iterative solve, RFC §6.1 "Acyclicity") and yields a bottom-up
// evaluation order.
//
// Reference bindings: Python `src/earthsci_ast/reference_resolution.py` and
// Rust `src/reference_resolution.rs`, which agree; Julia
// `src/reference_graph.jl` for the error type name and the stable `E_REF_*`
// codes. Documented divergences are marked DIVERGENCE below.

import (
	"encoding/json"
	"fmt"
	"sort"
	"strings"
)

// --- stable diagnostic codes (mirrored across the Julia / Python bindings) ---
//
// A duplicate expression-node id is the public §7.1 code ErrorDuplicateNodeID
// (codes.go), which validate() also reports.

const (
	// CodeRefUndeclaredIndexSet: an undeclared name in a `ranges[*].from`.
	CodeRefUndeclaredIndexSet = "E_REF_UNDECLARED_INDEX_SET"
	// CodeRefUnknownFAQNode: a `kind:"derived"` index set's `from_faq` names no
	// node id in the document.
	CodeRefUnknownFAQNode = "E_REF_UNKNOWN_FAQ_NODE"
	// CodeRefUnresolvedJoinFactor: a `join.on` factor reference names nothing in
	// the node's scope.
	CodeRefUnresolvedJoinFactor = "E_REF_UNRESOLVED_JOIN_FACTOR"
	// CodeRefCycle: a directed cycle exists among the reference edges.
	CodeRefCycle = "E_REF_CYCLE"
)

// ReferenceResolutionError reports that a reference could not be resolved, or
// that the reference graph has a cycle.
//
// It carries a stable Code (one of the CodeRef* constants) so callers and the
// cross-binding conformance suite can assert on the failure mode, and a
// human-readable Message. For a cycle, Cycle holds the offending vertex-key
// path. All five bindings call it `ReferenceResolutionError`.
type ReferenceResolutionError struct {
	Code    string
	Message string
	Cycle   []string
}

func (e *ReferenceResolutionError) Error() string {
	return fmt.Sprintf("[%s] %s", e.Code, e.Message)
}

// DiagnosticCode exposes the stable code, matching the convention of
// EvaluationError / ExpressionTemplateError elsewhere in this package.
func (e *ReferenceResolutionError) DiagnosticCode() string { return e.Code }

func refErr(code, format string, args ...any) *ReferenceResolutionError {
	return &ReferenceResolutionError{Code: code, Message: fmt.Sprintf(format, args...)}
}

// --- vertex / edge model ---------------------------------------------------

// VertexKind is one of the three kinds of vertex in a reference graph.
type VertexKind string

const (
	// VertexKindNode is an expression node (aggregate, or `id`-bearing).
	VertexKindNode VertexKind = "node"
	// VertexKindIndexSet is a declared `index_sets` entry.
	VertexKindIndexSet VertexKind = "index_set"
	// VertexKindFactor is a factor named by a `join.on` reference.
	VertexKindFactor VertexKind = "factor"
)

// EdgeKind is one of the three kinds of reference edge (RFC §6.1
// "Propagation").
type EdgeKind string

const (
	// EdgeKindRangeFrom: aggregate node → the index set it iterates
	// (`ranges[*].from`).
	EdgeKindRangeFrom EdgeKind = "range_from"
	// EdgeKindFromFAQ: `kind:"derived"` index set → the node that materializes
	// it (`from_faq`).
	EdgeKindFromFAQ EdgeKind = "from_faq"
	// EdgeKindJoinFactor: aggregate node → a factor named by `join.on`.
	EdgeKindJoinFactor EdgeKind = "join_factor"
)

// ReferenceVertex is a vertex in the reference graph, addressed by a
// kind-namespaced Key.
//
// Key is "<kind>:<name>". For a VertexKindNode vertex, Name is the node's
// STABLE ADDRESS: its explicit `id` when it has one, else its structural path
// (e.g. `equations/0/rhs/expr`). NodeID records the explicit id (empty when
// absent), Op the operator, and Path the structural path — all three for
// diagnostics.
type ReferenceVertex struct {
	Key    string
	Kind   VertexKind
	Name   string
	Op     string
	NodeID string
	Path   string
}

// ReferenceEdge is a directed source → target edge: SOURCE REFERENCES /
// DEPENDS ON TARGET.
type ReferenceEdge struct {
	Source string
	Target string
	Kind   EdgeKind
}

// ReferenceGraph is the resolved reference DAG for one model — the partition
// pass's input.
//
// Vertices are keyed by their kind-namespaced Key. Edges point from a vertex to
// a vertex it DEPENDS ON, so a bottom-up (TopologicalOrder) walk visits each
// vertex after its dependencies — exactly the order class(n) = max(class(inputs))
// propagation needs.
type ReferenceGraph struct {
	// Model is the name of the model this graph was built for.
	Model string
	// Edges are the reference edges in discovery order.
	Edges []ReferenceEdge

	vertices    map[string]ReferenceVertex
	vertexOrder []string
	out         map[string][]string
	in          map[string][]string
}

func newReferenceGraph(model string) *ReferenceGraph {
	return &ReferenceGraph{
		Model:    model,
		vertices: map[string]ReferenceVertex{},
		out:      map[string][]string{},
		in:       map[string][]string{},
	}
}

func (g *ReferenceGraph) ensureVertex(v ReferenceVertex) {
	if _, ok := g.vertices[v.Key]; ok {
		return
	}
	g.vertices[v.Key] = v
	g.vertexOrder = append(g.vertexOrder, v.Key)
	if _, ok := g.out[v.Key]; !ok {
		g.out[v.Key] = nil
	}
	if _, ok := g.in[v.Key]; !ok {
		g.in[v.Key] = nil
	}
}

func (g *ReferenceGraph) addEdge(source, target string, kind EdgeKind) {
	g.Edges = append(g.Edges, ReferenceEdge{Source: source, Target: target, Kind: kind})
	g.out[source] = append(g.out[source], target)
	g.in[target] = append(g.in[target], source)
}

// Vertex returns the vertex with the given key.
func (g *ReferenceGraph) Vertex(key string) (ReferenceVertex, bool) {
	v, ok := g.vertices[key]
	return v, ok
}

// VertexKeys returns every vertex key in discovery order.
func (g *ReferenceGraph) VertexKeys() []string {
	out := make([]string, len(g.vertexOrder))
	copy(out, g.vertexOrder)
	return out
}

// Vertices returns every vertex in discovery order.
func (g *ReferenceGraph) Vertices() []ReferenceVertex {
	out := make([]ReferenceVertex, 0, len(g.vertexOrder))
	for _, k := range g.vertexOrder {
		out = append(out, g.vertices[k])
	}
	return out
}

// Len returns the number of vertices.
func (g *ReferenceGraph) Len() int { return len(g.vertices) }

// Dependencies returns the vertices `key` references / depends on (its
// out-neighbours), in discovery order.
func (g *ReferenceGraph) Dependencies(key string) []string {
	out := make([]string, len(g.out[key]))
	copy(out, g.out[key])
	return out
}

// Dependents returns the vertices that reference / depend on `key` (its
// in-neighbours), in discovery order.
func (g *ReferenceGraph) Dependents(key string) []string {
	out := make([]string, len(g.in[key]))
	copy(out, g.in[key])
	return out
}

// EdgesOfKind returns every edge of the given kind, in discovery order.
func (g *ReferenceGraph) EdgesOfKind(kind EdgeKind) []ReferenceEdge {
	out := []ReferenceEdge{}
	for _, e := range g.Edges {
		if e.Kind == kind {
			out = append(out, e)
		}
	}
	return out
}

// DetectCycle returns a reference cycle as a vertex-key path, or nil when the
// graph is acyclic.
//
// Three-colour DFS over the dependency edges, made deterministic by visiting
// starts and neighbours in sorted-key order. The returned path is [v, …, v]
// (the repeated vertex closes the cycle).
func (g *ReferenceGraph) DetectCycle() []string {
	const (
		white = 0
		grey  = 1
		black = 2
	)
	colour := make(map[string]int, len(g.vertices))
	starts := make([]string, 0, len(g.vertices))
	for k := range g.vertices {
		colour[k] = white
		starts = append(starts, k)
	}
	sort.Strings(starts)

	type frame struct {
		node string
		i    int
	}

	for _, start := range starts {
		if colour[start] != white {
			continue
		}
		stack := []frame{{node: start}}
		path := []string{start}
		colour[start] = grey
		for len(stack) > 0 {
			top := &stack[len(stack)-1]
			neighbours := append([]string(nil), g.out[top.node]...)
			sort.Strings(neighbours)
			if top.i < len(neighbours) {
				next := neighbours[top.i]
				top.i++
				switch colour[next] {
				case grey:
					// Back edge → cycle; slice the path from next's first use.
					idx := 0
					for i, p := range path {
						if p == next {
							idx = i
							break
						}
					}
					return append(append([]string(nil), path[idx:]...), next)
				case white:
					colour[next] = grey
					stack = append(stack, frame{node: next})
					path = append(path, next)
				}
			} else {
				colour[top.node] = black
				stack = stack[:len(stack)-1]
				path = path[:len(path)-1]
			}
		}
	}
	return nil
}

// TopologicalOrder returns a bottom-up order (dependencies before dependents).
//
// Returns a *ReferenceResolutionError with code E_REF_CYCLE if the graph is
// cyclic — a cycle among reference edges is an out-of-scope implicit/iterative
// solve (RFC §6.1 "Acyclicity").
//
// Two deliberate passes rather than one Kahn sweep: DetectCycle's DFS reports
// the actual cycle PATH (Kahn's leftover-vertex set cannot name the path), and
// the wave loop below emits ready vertices in sorted-key order per wave, keeping
// the materialization order deterministic. Document node counts are small, so
// the O(V²) scan is irrelevant; after the cycle check the no-progress break is
// unreachable.
func (g *ReferenceGraph) TopologicalOrder() ([]string, error) {
	if cyc := g.DetectCycle(); cyc != nil {
		return nil, &ReferenceResolutionError{
			Code:    CodeRefCycle,
			Message: "reference cycle detected: " + strings.Join(cyc, " -> "),
			Cycle:   cyc,
		}
	}
	keys := make([]string, 0, len(g.vertices))
	for k := range g.vertices {
		keys = append(keys, k)
	}
	sort.Strings(keys)

	emitted := make([]string, 0, len(keys))
	done := make(map[string]bool, len(keys))
	for len(emitted) < len(keys) {
		progressed := false
		for _, k := range keys {
			if done[k] {
				continue
			}
			ready := true
			for _, d := range g.out[k] {
				if !done[d] {
					ready = false
					break
				}
			}
			if ready {
				emitted = append(emitted, k)
				done[k] = true
				progressed = true
			}
		}
		if !progressed {
			break
		}
	}
	return emitted, nil
}

// --- the resolution pass ---------------------------------------------------

func nodeKey(addr string) string     { return string(VertexKindNode) + ":" + addr }
func indexSetKey(name string) string { return string(VertexKindIndexSet) + ":" + name }
func factorKeyOf(name string) string { return string(VertexKindFactor) + ":" + name }

// aggregateOps is the set of ops that participate in node addressing without
// carrying an explicit `id` (Python's AGGREGATE_OPS).
var aggregateOps = map[string]bool{opAggregate: true}

// nonEmptyString reads a non-empty string field out of a raw object.
func nonEmptyString(m map[string]any, key string) (string, bool) {
	s, ok := m[key].(string)
	if !ok || s == "" {
		return "", false
	}
	return s, true
}

func rawObject(v any) (map[string]any, bool) {
	m, ok := v.(map[string]any)
	return m, ok
}

func rawArray(v any) ([]any, bool) {
	a, ok := v.([]any)
	return a, ok
}

// sortedRawKeys returns a raw object's keys in sorted order.
//
// DIVERGENCE (ordering): Python iterates dicts in DOCUMENT order and Rust uses
// serde_json's `preserve_order`, so both walk a document's keys as authored.
// Go's encoding/json decodes an object into an unordered map, so this walk
// sorts instead. Every part of the queryable surface is either order-insensitive
// (Dependencies / Dependents / EdgesOfKind) or explicitly sorted (DetectCycle /
// TopologicalOrder), so the only observable effects are the order of the Edges
// slice and, in a document carrying MORE THAN ONE unresolved reference, which of
// them is reported first.
func sortedRawKeys(m map[string]any) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}

// joinBinderClass reports which binder class a `join` name resolves to, or ""
// when it resolves nowhere.
//
// An `on` key column is POLYMORPHIC (esm-spec §4.9.5): it may name a loop symbol
// bound by the enclosing `ranges`, a document-scoped index set (§9.7.5), or a
// declared component-local variable — a value-invention bin buffer. A binding
// that diagnoses such a name "must do so against the variable AND index-set
// registries", not against node-local names alone.
//
// The classes are tested in the order CONFORMANCE_SPEC §5.5.6 fixes, because a
// node-local binder SHADOWS a same-named declared variable (esm-spec §4.3.1
// permits one string to be a variable reference outside an aggregate and an
// index symbol inside one):
//
//  1. a name the node BINDS — a `ranges` key or a symbolic `output_idx` entry —
//     tested FIRST;
//  2. a node-local string factor `arg`;
//  3. a declared component-local variable (the model's variable registry);
//  4. a document-scoped index set.
//
// Anything else is unresolvable and raises E_REF_UNRESOLVED_JOIN_FACTOR.
// Nothing here widens the check to "accept any string": a name in none of the
// four registries is still a typo and is still reported.
func joinBinderClass(node map[string]any, name string, variables, indexSets map[string]any) string {
	if name == "" {
		return ""
	}
	// 1. node-local binders (these shadow a same-named variable)
	if ranges, ok := rawObject(node["ranges"]); ok {
		if _, bound := ranges[name]; bound {
			return "range"
		}
	}
	if outputIdx, ok := rawArray(node["output_idx"]); ok {
		for _, o := range outputIdx {
			if s, isStr := o.(string); isStr && s == name {
				return "output_idx"
			}
		}
	}
	// 2. node-local string factor args
	if args, ok := rawArray(node["args"]); ok {
		for _, a := range args {
			if s, isStr := a.(string); isStr && s == name {
				return "arg"
			}
		}
	}
	// 3. the model's variable registry — where a bin buffer lives
	if _, declared := variables[name]; declared {
		return "variable"
	}
	// 4. the document-scoped index-set registry
	if _, declared := indexSets[name]; declared {
		return "index_set"
	}
	return ""
}

// checkJoinName diagnoses one `join` name, returning the unresolved-join-factor
// error when it resolves in none of the four binder classes.
func checkJoinName(node map[string]any, name string, variables, indexSets map[string]any, key, modelName, path string) error {
	if joinBinderClass(node, name, variables, indexSets) != "" {
		return nil
	}
	return refErr(CodeRefUnresolvedJoinFactor,
		"join factor '%s' of node %s names no range, output index, factor arg, declared variable, or index set in scope (model '%s', at %s)",
		name, key, modelName, path)
}

// nodeAddr records one id-bearing expression node, as the `from_faq` scope sees
// it: where it was first seen, and enough to mint a vertex for it.
type nodeAddr struct {
	addr string
	path string
	op   string
}

// collectDocumentNodeIDs returns every explicit expression-node id in
// `document`, keyed by id.
//
// `from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5): a document-scoped
// `index_sets` entry is visible to every model, so the node it names may live in
// ANY of them. This pass therefore runs over all models BEFORE any single
// model's graph is built.
//
// Because ids from different models share one namespace, uniqueness is a
// DOCUMENT-wide requirement: a duplicate id anywhere in the document is
// ErrorDuplicateNodeID.
func collectDocumentNodeIDs(document map[string]any) (map[string]nodeAddr, error) {
	nodes := map[string]nodeAddr{}
	var dup error
	walkDocumentNodeIDs(document, func(nodeID, modelName, path string, node map[string]any) bool {
		qualified := "models/" + modelName + "/" + path
		if first, seen := nodes[nodeID]; seen {
			dup = refErr(ErrorDuplicateNodeID,
				"duplicate expression-node id '%s' in document (at %s and %s)",
				nodeID, qualified, first.path)
			return false
		}
		op, _ := node["op"].(string)
		nodes[nodeID] = nodeAddr{addr: nodeID, path: qualified, op: op}
		return true
	})
	if dup != nil {
		return nil, dup
	}
	return nodes, nil
}

// walkDocumentNodeIDs calls visit for every expression node carrying an explicit
// `id` in the expression trees of every model of `document` (the
// referenceWalkRoots of each), in sorted model and key order. path is relative
// to the model (`equations/0/rhs`). The walk stops when visit returns false.
//
// It is the one definition of where an id is in scope: the reference graph's
// id collection and validate()'s duplicate_node_id check both read it.
func walkDocumentNodeIDs(document map[string]any, visit func(nodeID, modelName, path string, node map[string]any) bool) {
	models, ok := rawObject(document["models"])
	if !ok {
		return
	}
	var walk func(value any, path, modelName string) bool
	walk = func(value any, path, modelName string) bool {
		switch v := value.(type) {
		case map[string]any:
			if _, isNode := v["op"]; isNode {
				if nodeID, hasID := nonEmptyString(v, "id"); hasID && !visit(nodeID, modelName, path, v) {
					return false
				}
			}
			for _, k := range sortedRawKeys(v) {
				if !walk(v[k], path+"/"+k, modelName) {
					return false
				}
			}
		case []any:
			for i, el := range v {
				if !walk(el, fmt.Sprintf("%s/%d", path, i), modelName) {
					return false
				}
			}
		}
		return true
	}
	var walkModel func(value any, prefix, modelName string) bool
	walkModel = func(value any, prefix, modelName string) bool {
		model, ok := rawObject(value)
		if !ok {
			return true
		}
		for _, root := range referenceWalkRoots {
			if v, has := model[root]; has && !walk(v, prefix+root, modelName) {
				return false
			}
		}
		subs, _ := rawObject(model["subsystems"])
		for _, name := range sortedRawKeys(subs) {
			if !walkModel(subs[name], prefix+"subsystems/"+escapeJSONPointerSegment(name)+"/", modelName) {
				return false
			}
		}
		return true
	}
	for _, modelName := range sortedRawKeys(models) {
		if !walkModel(models[modelName], "", modelName) {
			return
		}
	}
}

// registerAndProcess registers one operator node as an addressable vertex (when
// it is an aggregate or carries an explicit `id`) and adds its within-node
// reference edges (`ranges[*].from`, `join.on`).
func registerAndProcess(
	g *ReferenceGraph,
	node map[string]any,
	path, modelName string,
	indexSets map[string]any,
	variables map[string]any,
	idToAddr map[string]nodeAddr,
) error {
	op, _ := node["op"].(string)
	nodeID, hasID := nonEmptyString(node, "id")
	// Only nodes that participate in addressing become vertices: the
	// aggregate / FAQ nodes, and any node carrying an explicit id.
	if !aggregateOps[op] && !hasID {
		return nil
	}
	addr := path
	if hasID {
		addr = nodeID
	}
	key := nodeKey(addr)

	if hasID {
		if first, seen := idToAddr[nodeID]; seen {
			return refErr(ErrorDuplicateNodeID,
				"duplicate expression-node id '%s' in model '%s' (at %s and %s)",
				nodeID, modelName, path, first.path)
		}
		idToAddr[nodeID] = nodeAddr{addr: addr, path: path, op: op}
	}

	g.ensureVertex(ReferenceVertex{
		Key: key, Kind: VertexKindNode, Name: addr,
		Op: op, NodeID: nodeID, Path: path,
	})

	// ranges[*].from -> index set
	if ranges, ok := rawObject(node["ranges"]); ok {
		for _, idxName := range sortedRawKeys(ranges) {
			spec, ok := rawObject(ranges[idxName])
			if !ok {
				continue
			}
			raw, has := spec["from"]
			if !has {
				continue
			}
			target, _ := raw.(string)
			if _, declared := indexSets[target]; target == "" || !declared {
				return refErr(CodeRefUndeclaredIndexSet,
					"range '%s' of node %s references undeclared index set '%s' (model '%s', at %s)",
					idxName, key, target, modelName, path)
			}
			g.addEdge(key, indexSetKey(target), EdgeKindRangeFrom)
		}
	}

	// join[*].on[*] -> factor
	if join, ok := rawArray(node["join"]); ok {
		for _, clause := range join {
			clauseObj, ok := rawObject(clause)
			if !ok {
				continue
			}
			on, ok := rawArray(clauseObj["on"])
			if !ok {
				continue
			}
			for _, pair := range on {
				pairArr, ok := rawArray(pair)
				// DIVERGENCE (malformed pair): Python and Julia SKIP a `on`
				// entry that is not a non-empty array; Rust reports it as an
				// unresolved factor named "". The 2-of-3 majority is followed
				// here — a malformed pair is a SCHEMA problem, and inventing an
				// empty factor name for it makes the diagnostic worse.
				if !ok || len(pairArr) == 0 {
					continue
				}
				ref, _ := pairArr[0].(string)
				if err := checkJoinName(node, ref, variables, indexSets, key, modelName, path); err != nil {
					return err
				}
				// BOTH key columns are references (esm-spec §4.9.5). Only the
				// LEFT one carries the graph edge: the join_factor edge kind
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
				if len(pairArr) > 1 {
					if right, isStr := pairArr[1].(string); isStr {
						if err := checkJoinName(node, right, variables, indexSets, key, modelName, path); err != nil {
							return err
						}
					}
				}
				g.ensureVertex(ReferenceVertex{
					Key: factorKeyOf(ref), Kind: VertexKindFactor, Name: ref,
				})
				g.addEdge(key, factorKeyOf(ref), EdgeKindJoinFactor)
			}
		}
	}

	return nil
}

// walkReferences descends the raw document tree, registering every operator
// node it meets and resolving that node's within-node references.
func walkReferences(
	g *ReferenceGraph,
	value any,
	path, modelName string,
	indexSets map[string]any,
	variables map[string]any,
	idToAddr map[string]nodeAddr,
) error {
	switch v := value.(type) {
	case map[string]any:
		if _, isNode := v["op"]; isNode {
			if err := registerAndProcess(g, v, path, modelName, indexSets, variables, idToAddr); err != nil {
				return err
			}
		}
		for _, k := range sortedRawKeys(v) {
			if err := walkReferences(g, v[k], path+"/"+k, modelName, indexSets, variables, idToAddr); err != nil {
				return err
			}
		}
	case []any:
		for i, el := range v {
			if err := walkReferences(g, el, fmt.Sprintf("%s/%d", path, i), modelName, indexSets, variables, idToAddr); err != nil {
				return err
			}
		}
	}
	return nil
}

// referenceWalkRoots are the model members whose expression trees carry
// addressable nodes.
var referenceWalkRoots = []string{"equations", "initialization_equations"}

// BuildReferenceGraph resolves the reference edges of one raw `model` view into
// a graph.
//
// `docIndexSets` is the DOCUMENT-SCOPED index-set registry (RFC §5.2), which as
// of v0.8.0 lives at the top level of the document rather than on each model;
// ResolveReferences threads the document registry in for every model. Any
// model-nested `index_sets` key is MERGED on top of it — a model-level entry
// wins a key collision — so a pre-0.8.0 nested shape still resolves. Pass nil
// for `docIndexSets` to rely on the model-nested key alone.
//
// Returns a *ReferenceResolutionError on a duplicate node id, an undeclared
// `ranges[*].from` index set, a `from_faq` naming no node, or an unresolved
// `join.on` factor. Cycles are reported lazily by
// ReferenceGraph.TopologicalOrder, or eagerly by ResolveReferences.
//
// `from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5). A caller holding
// one model gets that model as its own document, which is the right answer for
// a one-model document; ResolveReferences is the document-scoped entry point
// and resolves against every model's nodes.
func BuildReferenceGraph(model map[string]any, modelName string, docIndexSets map[string]any) (*ReferenceGraph, error) {
	return buildReferenceGraph(model, modelName, docIndexSets, nil)
}

// buildReferenceGraph is BuildReferenceGraph plus the document-wide `from_faq`
// scope. `documentNodes` is the map collectDocumentNodeIDs builds over every
// model; when it is nil the model's own nodes are the scope.
func buildReferenceGraph(model map[string]any, modelName string, docIndexSets map[string]any, documentNodes map[string]nodeAddr) (*ReferenceGraph, error) {
	g := newReferenceGraph(modelName)

	// Merge the document-scoped registry (v0.8.0+) with any model-nested one
	// (pre-0.8.0); model-level entries take precedence on a key collision.
	indexSets := map[string]any{}
	for k, v := range docIndexSets {
		indexSets[k] = v
	}
	if modelIndexSets, ok := rawObject(model["index_sets"]); ok {
		for k, v := range modelIndexSets {
			indexSets[k] = v
		}
	}

	// Pass 1 — register declared index sets as vertices.
	for _, name := range sortedRawKeys(indexSets) {
		g.ensureVertex(ReferenceVertex{
			Key: indexSetKey(name), Kind: VertexKindIndexSet, Name: name,
		})
	}

	// Pass 2 — walk every expression node of the model and of its inline
	// subsystems (the places collectDocumentNodeIDs searches for a from_faq
	// producer): assign a stable address, register aggregate / id-bearing
	// nodes, and add the within-node reference edges (ranges[*].from,
	// join.on). Builds id -> address for from_faq. A node's outgoing edges
	// must be in the graph wherever pass 3 can point a derived index set at
	// it, or a producer that ranges over its own derived set would escape
	// cycle detection.
	//
	// Each component's declared variable registry scopes its own `join` `on`
	// key columns: a column may name a component-local variable — a
	// value-invention bin buffer written by an earlier equation — one of the
	// three binder classes esm-spec §4.9.5 makes an `on` column polymorphic
	// over. See joinBinderClass.
	idToAddr := map[string]nodeAddr{}
	var walkComponent func(component map[string]any, prefix string) error
	walkComponent = func(component map[string]any, prefix string) error {
		variables, _ := rawObject(component["variables"])
		for _, root := range referenceWalkRoots {
			v, has := component[root]
			if !has {
				continue
			}
			if err := walkReferences(g, v, prefix+root, modelName, indexSets, variables, idToAddr); err != nil {
				return err
			}
		}
		subs, _ := rawObject(component["subsystems"])
		for _, name := range sortedRawKeys(subs) {
			if sub, ok := rawObject(subs[name]); ok {
				if err := walkComponent(sub, prefix+"subsystems/"+name+"/"); err != nil {
					return err
				}
			}
		}
		return nil
	}
	if err := walkComponent(model, ""); err != nil {
		return nil, err
	}

	// Pass 3 — derived index sets resolve their from_faq to a node by id, at
	// DOCUMENT scope (esm-spec.md §9.7.5): the producing node may live in any
	// model, since the registry entry naming it is visible to all of them.
	faqScope := documentNodes
	if faqScope == nil {
		faqScope = idToAddr
	}
	for _, name := range sortedRawKeys(indexSets) {
		entry, ok := rawObject(indexSets[name])
		if !ok {
			continue
		}
		if kind, _ := entry["kind"].(string); kind != "derived" {
			continue
		}
		faq, _ := entry["from_faq"].(string)
		target, resolved := faqScope[faq]
		if !resolved {
			return nil, refErr(CodeRefUnknownFAQNode,
				"derived index set '%s' references from_faq '%s', which is not the id of any expression node in the document",
				name, faq)
		}
		// The producer may belong to another model; give this graph a vertex
		// for it so the edge has a real endpoint. ensureVertex is idempotent:
		// a local producer was already registered in pass 2.
		g.ensureVertex(ReferenceVertex{
			Key: nodeKey(target.addr), Kind: VertexKindNode, Name: target.addr,
			Op: target.op, NodeID: faq, Path: target.path,
		})
		g.addEdge(indexSetKey(name), nodeKey(target.addr), EdgeKindFromFAQ)
	}

	return g, nil
}

// ResolveReferences resolves the reference edges of every model in a raw
// `document` view, returning a {model name: graph} map.
//
// Returns a *ReferenceResolutionError on any unresolved reference OR reference
// cycle — each model's graph is checked acyclic eagerly here, unlike
// BuildReferenceGraph, which leaves cycle detection to TopologicalOrder.
//
// Node ids are collected from EVERY model first, so a derived index set's
// `from_faq` may name a producer in any model (esm-spec.md §9.7.5) and a
// duplicate id anywhere in the document is an error.
func ResolveReferences(document map[string]any) (map[string]*ReferenceGraph, error) {
	out := map[string]*ReferenceGraph{}
	models, ok := rawObject(document["models"])
	if !ok {
		return out, nil
	}
	// The index-set registry is document-scoped (v0.8.0): read it once from the
	// top level and thread it into every model's graph.
	docIndexSets, _ := rawObject(document["index_sets"])

	documentNodes, err := collectDocumentNodeIDs(document)
	if err != nil {
		return nil, err
	}

	for _, name := range sortedRawKeys(models) {
		model, ok := rawObject(models[name])
		if !ok {
			continue
		}
		g, err := buildReferenceGraph(model, name, docIndexSets, documentNodes)
		if err != nil {
			return nil, err
		}
		if cyc := g.DetectCycle(); cyc != nil {
			return nil, &ReferenceResolutionError{
				Code:    CodeRefCycle,
				Message: fmt.Sprintf("reference cycle in model '%s': %s", name, strings.Join(cyc, " -> ")),
				Cycle:   cyc,
			}
		}
		out[name] = g
	}
	return out, nil
}

// --- typed conveniences ----------------------------------------------------

// rawViewOf renders any value to the raw decoded JSON view the reference pass
// walks. The round-trip is what gives the walk the document's own JSON key
// names, so a structural node address minted from a typed Model reads
// identically to one minted from the file on disk.
func rawViewOf(v any) (map[string]any, error) {
	data, err := json.Marshal(v)
	if err != nil {
		return nil, err
	}
	var view map[string]any
	if err := json.Unmarshal(data, &view); err != nil {
		return nil, err
	}
	return view, nil
}

// BuildReferenceGraphFromModel is the typed convenience over
// BuildReferenceGraph: it renders `model` and the document's `index_sets`
// registry to their raw views and resolves against those.
func BuildReferenceGraphFromModel(model *Model, modelName string, indexSets map[string]IndexSet) (*ReferenceGraph, error) {
	if model == nil {
		return newReferenceGraph(modelName), nil
	}
	modelView, err := rawViewOf(model)
	if err != nil {
		return nil, refErr(CodeRefUnknownFAQNode, "cannot render model '%s' to a raw view: %v", modelName, err)
	}
	var indexSetView map[string]any
	if indexSets != nil {
		if indexSetView, err = rawViewOf(indexSets); err != nil {
			return nil, refErr(CodeRefUndeclaredIndexSet, "cannot render index_sets to a raw view: %v", err)
		}
	}
	return BuildReferenceGraph(modelView, modelName, indexSetView)
}

// ResolveReferencesInFile is the typed convenience over ResolveReferences: it
// renders `file` to its raw view and resolves every model in it.
func ResolveReferencesInFile(file *ESMFile) (map[string]*ReferenceGraph, error) {
	if file == nil {
		return map[string]*ReferenceGraph{}, nil
	}
	view, err := rawViewOf(file)
	if err != nil {
		return nil, refErr(CodeRefUnknownFAQNode, "cannot render file to a raw view: %v", err)
	}
	return ResolveReferences(view)
}
