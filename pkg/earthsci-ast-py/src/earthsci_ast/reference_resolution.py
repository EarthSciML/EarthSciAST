"""Build-time reference resolution for the semiring-FAQ unified IR.

This module implements *node addressing* and *reference-edge resolution* — the
hard prerequisite the §6.1 cadence-partition pass of the
``semiring-faq-unified-ir`` RFC calls out:

    "node addressing — referencing a node by id — is a hard prerequisite: the
     pass cannot be built until ``from_faq`` and join references are real edges
     in this DAG."

The partition pass classifies every node by cadence (``CONST`` / ``DISCRETE`` /
``CONTINUOUS``) by walking the *inter-node* dependency DAG bottom-up
(``class(n) = max`` over inputs). For that walk to exist, three kinds of
name/id reference in the document must be resolved into real, queryable graph
edges (RFC §6.1 "Propagation"):

* an aggregate node ``→`` an index set it references (``ranges[*].from``);
* a ``kind:"derived"`` index set ``→`` its ``from_faq`` node (by stable id);
* an aggregate ``join.on`` factor ``→`` the factor it names.

This pass operates on the **raw parsed document** (plain ``dict`` form, exactly
what :func:`earthsci_ast.parse.load` validates), not the typed ``ExprNode``
dataclasses: the typed layer deliberately drops ``index_sets``, node ``id``,
``ranges[*].from`` and ``join``, so the references live only in the raw JSON.
The pass is therefore self-contained and additive — a document using none of
these features yields an empty-but-valid graph.

The output :class:`ReferenceGraph` is the queryable surface the partition pass
consumes: :meth:`~ReferenceGraph.dependencies` /
:meth:`~ReferenceGraph.dependents` give the DAG adjacency, and
:meth:`~ReferenceGraph.topological_order` both detects reference cycles (an
out-of-scope implicit/iterative solve, RFC §6.1 "Acyclicity") and yields a
bottom-up evaluation order.
"""

from __future__ import annotations

from dataclasses import dataclass, field

from .json_walk import pointer_token
from .error_handling import ErrorCode
from .errors import EarthSciAstError
from .esm_types import AGGREGATE_OPS

__all__ = [
    "ReferenceResolutionError",
    "VertexKind",
    "EdgeKind",
    "ReferenceVertex",
    "ReferenceEdge",
    "ReferenceGraph",
    "build_reference_graph",
    "resolve_references",
]

# --- error codes (stable; mirrored across the Julia/Rust bindings) ----------

#: undeclared name in a ``ranges[*].from`` reference.
E_REF_UNDECLARED_INDEX_SET = "E_REF_UNDECLARED_INDEX_SET"
#: a ``kind:"derived"`` index set's ``from_faq`` names no node id in the document.
E_REF_UNKNOWN_FAQ_NODE = "E_REF_UNKNOWN_FAQ_NODE"
#: two expression nodes in the same document share an explicit ``id``: the
#: public §7.1 code ``duplicate_node_id`` (esm-spec §4.7), which ``validate()``
#: also reports at every node carrying the id.
DUPLICATE_NODE_ID = ErrorCode.DUPLICATE_NODE_ID.value
#: a ``join.on`` factor reference names nothing in the node's scope.
E_REF_UNRESOLVED_JOIN_FACTOR = "E_REF_UNRESOLVED_JOIN_FACTOR"
#: a directed cycle exists among the reference edges.
E_REF_CYCLE = "E_REF_CYCLE"


class ReferenceResolutionError(EarthSciAstError):
    """A reference could not be resolved, or the reference graph has a cycle.

    Carries a stable ``code`` (``duplicate_node_id`` or one of the ``E_REF_*``
    constants) so callers and the cross-binding conformance suite can assert on
    the failure mode, and a human-readable ``message``. For a cycle, ``cycle`` holds the offending path.
    """

    def __init__(self, code: str, message: str, cycle: list[str] | None = None):
        super().__init__(f"ReferenceResolutionError({code}): {message}")
        self.code = code
        self.message = message
        self.cycle = cycle


# --- vertex / edge model ----------------------------------------------------


class VertexKind:
    """The three kinds of vertex in the reference graph."""

    NODE = "node"
    INDEX_SET = "index_set"
    FACTOR = "factor"


class EdgeKind:
    """The three kinds of reference edge (RFC §6.1 "Propagation")."""

    #: aggregate node → the index set it iterates (``ranges[*].from``).
    RANGE_FROM = "range_from"
    #: ``kind:"derived"`` index set → the node that materializes it (``from_faq``).
    FROM_FAQ = "from_faq"
    #: aggregate node → a factor named by ``join.on``.
    JOIN_FACTOR = "join_factor"


@dataclass(frozen=True)
class ReferenceVertex:
    """A vertex in the reference graph, addressed by a kind-namespaced ``key``.

    ``key`` is ``f"{kind}:{name}"``. For a ``NODE`` vertex ``name`` is the
    node's stable address: its explicit ``id`` when it has one, else its
    structural path (e.g. ``equations/0/rhs/expr``). ``node_id`` records the
    explicit id (if any), ``op`` the operator, and ``path`` the structural path,
    for diagnostics.
    """

    key: str
    kind: str
    name: str
    op: str | None = None
    node_id: str | None = None
    path: str | None = None


@dataclass(frozen=True)
class ReferenceEdge:
    """A directed ``source → target`` edge: *source references/depends on target*."""

    source: str
    target: str
    kind: str


@dataclass
class ReferenceGraph:
    """The resolved reference DAG for one model — the partition pass's input.

    Vertices are keyed by their kind-namespaced ``key``. ``edges`` point from a
    vertex to a vertex it *depends on*, so a bottom-up
    (:meth:`topological_order`) walk visits each vertex after its dependencies —
    exactly the order ``class(n) = max(class(inputs))`` propagation needs.
    """

    model: str = ""
    vertices: dict[str, ReferenceVertex] = field(default_factory=dict)
    edges: list[ReferenceEdge] = field(default_factory=list)
    # adjacency: vertex key -> ordered list of dependency keys (out-neighbours)
    _out: dict[str, list[str]] = field(default_factory=dict)
    _in: dict[str, list[str]] = field(default_factory=dict)

    # -- construction --------------------------------------------------------

    def _ensure_vertex(self, vertex: ReferenceVertex) -> None:
        if vertex.key not in self.vertices:
            self.vertices[vertex.key] = vertex
            self._out.setdefault(vertex.key, [])
            self._in.setdefault(vertex.key, [])

    def _add_edge(self, source: str, target: str, kind: str) -> None:
        self.edges.append(ReferenceEdge(source, target, kind))
        self._out.setdefault(source, []).append(target)
        self._in.setdefault(target, []).append(source)

    # -- queries (the partition-pass surface) --------------------------------

    def dependencies(self, key: str) -> list[str]:
        """Vertices ``key`` references / depends on (its out-neighbours)."""
        return list(self._out.get(key, []))

    def dependents(self, key: str) -> list[str]:
        """Vertices that reference / depend on ``key`` (its in-neighbours)."""
        return list(self._in.get(key, []))

    def edges_of_kind(self, kind: str) -> list[ReferenceEdge]:
        return [e for e in self.edges if e.kind == kind]

    def detect_cycle(self) -> list[str] | None:
        """Return a reference cycle as a vertex-key path, or ``None`` if acyclic.

        Three-colour DFS over the dependency edges. The returned path is
        ``[v, …, v]`` (the repeated vertex closes the cycle).
        """
        WHITE, GREY, BLACK = 0, 1, 2
        colour: dict[str, int] = dict.fromkeys(self.vertices, WHITE)

        # deterministic traversal: sorted keys, sorted neighbours.
        order = sorted(self.vertices)

        def visit(start: str) -> list[str] | None:
            # explicit stack of (vertex, iterator-index) with a path for reporting
            stack: list[tuple[str, int]] = [(start, 0)]
            path: list[str] = [start]
            colour[start] = GREY
            while stack:
                node, i = stack[-1]
                neighbours = sorted(self._out.get(node, []))
                if i < len(neighbours):
                    stack[-1] = (node, i + 1)
                    nxt = neighbours[i]
                    if colour.get(nxt, WHITE) == GREY:
                        # back-edge → cycle; slice the path from nxt's first use
                        idx = path.index(nxt)
                        return path[idx:] + [nxt]
                    if colour.get(nxt, WHITE) == WHITE:
                        colour[nxt] = GREY
                        stack.append((nxt, 0))
                        path.append(nxt)
                else:
                    colour[node] = BLACK
                    stack.pop()
                    path.pop()
            return None

        for start in order:
            if colour[start] == WHITE:
                cyc = visit(start)
                if cyc is not None:
                    return cyc
        return None

    def topological_order(self) -> list[str]:
        """Bottom-up order (dependencies before dependents).

        Raises :class:`ReferenceResolutionError` (``E_REF_CYCLE``) if the graph
        is cyclic — a cycle among reference edges is an out-of-scope
        implicit/iterative solve (RFC §6.1 "Acyclicity").
        """
        cyc = self.detect_cycle()
        if cyc is not None:
            raise ReferenceResolutionError(
                E_REF_CYCLE,
                "reference cycle detected: " + " -> ".join(cyc),
                cycle=cyc,
            )
        # Kahn over the dependency DAG, emitting a dependency before its
        # dependents. A vertex is ready once all its out-neighbours are emitted.
        emitted: list[str] = []
        done = set()
        remaining = {k: set(self._out.get(k, [])) for k in self.vertices}
        # deterministic: repeatedly emit the smallest key whose deps are all done
        while len(emitted) < len(self.vertices):
            progressed = False
            for k in sorted(self.vertices):
                if k in done:
                    continue
                if remaining[k] <= done:
                    emitted.append(k)
                    done.add(k)
                    progressed = True
            if not progressed:  # pragma: no cover - guarded by detect_cycle
                break
        return emitted


# --- the resolution pass ----------------------------------------------------


def _node_key(addr: str) -> str:
    return f"{VertexKind.NODE}:{addr}"


def _index_set_key(name: str) -> str:
    return f"{VertexKind.INDEX_SET}:{name}"


def _factor_key(name: str) -> str:
    return f"{VertexKind.FACTOR}:{name}"


def _is_node(value) -> bool:
    return isinstance(value, dict) and "op" in value


#: the model members whose expression trees carry addressable nodes.
_WALK_ROOTS = ("equations", "initialization_equations")


@dataclass(frozen=True)
class _DocNode:
    """One id-bearing expression node, as the ``from_faq`` scope sees it."""

    addr: str
    path: str
    op: str | None
    model: str


def _addressable_nodes(value, path: str) -> list[tuple[dict, str]]:
    """``(node, path)`` for every operator node under ``value`` that a reference
    can address, at every place it occurs: a ``faq``, and any node with an
    ``id``."""
    out: list[tuple[dict, str]] = []
    # The containers with no such node under them: one that occurs again has
    # none there either.
    barren: set[int] = set()

    def visit(value, path: str) -> None:
        if not isinstance(value, (dict, list)) or id(value) in barren:
            return
        before = len(out)
        if isinstance(value, dict):
            if _is_node(value) and ("id" in value or value["op"] in AGGREGATE_OPS):
                out.append((value, path))
            for k, v in value.items():
                visit(v, f"{path}/{pointer_token(k)}")
        else:
            for i, v in enumerate(value):
                visit(v, f"{path}/{i}")
        if len(out) == before:
            barren.add(id(value))

    visit(value, path)
    return out


def _document_id_nodes(document: dict):
    """Yield ``(id, path, node, model_name)`` for every expression node that
    carries an explicit ``id``, over every model's :data:`_WALK_ROOTS`.
    ``path`` is the node's document path without the leading ``/``
    (``models/A/equations/0/rhs``)."""
    models = document.get("models") or {}
    if not isinstance(models, dict):
        return

    def walk_model(model, prefix, model_name):
        if not isinstance(model, dict):
            return
        for root in _WALK_ROOTS:
            for node, path in _addressable_nodes(model.get(root), root):
                nid = node.get("id")
                if isinstance(nid, str) and nid:
                    yield nid, f"{prefix}/{path}", node, model_name
        subsystems = model.get("subsystems")
        if isinstance(subsystems, dict):
            for name, sub in subsystems.items():
                yield from walk_model(sub, f"{prefix}/subsystems/{pointer_token(name)}", model_name)

    for model_name, model in models.items():
        yield from walk_model(model, f"models/{pointer_token(model_name)}", model_name)


def duplicate_node_ids(document: dict) -> dict[str, list[str]]:
    """Every expression-node ``id`` carried by more than one node of
    ``document``, mapped to the document paths of ALL its nodes in walk order
    (esm-spec §4.7). The walk is the one :func:`resolve_references` collects ids
    with, so ``validate()`` and the reference graph agree on what is a
    duplicate."""
    paths: dict[str, list[str]] = {}
    for nid, path, _node, _model in _document_id_nodes(document):
        paths.setdefault(nid, []).append(path)
    return {nid: found for nid, found in paths.items() if len(found) > 1}


def _collect_document_node_ids(document: dict) -> dict[str, _DocNode]:
    """Every explicit expression-node ``id`` in ``document``, keyed by id.

    ``from_faq`` resolves at **document** scope (esm-spec.md §9.7.5): a
    document-scoped ``index_sets`` entry is visible to every model, so the node
    it names may live in any of them. This pass therefore runs over all models
    *before* any single model's graph is built.

    Because ids from different models share one namespace, uniqueness is a
    **document**-wide requirement: a duplicate ``id`` anywhere in the document
    is ``duplicate_node_id`` (esm-spec §4.7).
    """
    nodes: dict[str, _DocNode] = {}
    for nid, qualified, node, model_name in _document_id_nodes(document):
        first = nodes.get(nid)
        if first is not None:
            raise ReferenceResolutionError(
                DUPLICATE_NODE_ID,
                f"duplicate expression-node id '{nid}' in document "
                f"(at {qualified} and {first.path})",
            )
        nodes[nid] = _DocNode(addr=nid, path=qualified, op=node.get("op"), model=model_name)
    return nodes


def build_reference_graph(
    model: dict,
    model_name: str = "",
    index_sets: dict | None = None,
) -> ReferenceGraph:
    """Resolve the reference edges of one ``model`` dict into a graph.

    ``index_sets`` is the document-scoped index-set registry (RFC §5.2), which
    lives at the top level of the document rather than on each model.
    :func:`resolve_references` threads the document registry in for every
    model. Any model-nested ``index_sets`` key is **merged** on top
    of it — a model-level entry wins a key collision — matching Julia,
    TypeScript, Rust and Go.

    Raises :class:`ReferenceResolutionError` on a duplicate node id, an
    undeclared ``ranges[*].from`` index set, a ``from_faq`` naming no node, or
    an unresolved ``join.on`` factor. (Cycles are reported lazily by
    :meth:`ReferenceGraph.topological_order`, or eagerly by
    :func:`resolve_references`.)

    ``from_faq`` resolves at DOCUMENT scope (esm-spec.md §9.7.5). A caller
    holding only one model gets that model as its own document, which is the
    right answer for a one-model document; :func:`resolve_references` is the
    document-scoped entry point and resolves against every model's nodes.
    """
    return _build_reference_graph(model, model_name, index_sets, None)


def _build_reference_graph(
    model: dict,
    model_name: str,
    index_sets: dict | None,
    document_nodes: dict[str, _DocNode] | None,
) -> ReferenceGraph:
    """:func:`build_reference_graph`, plus the document-wide ``from_faq`` scope.

    ``document_nodes`` is the map :func:`_collect_document_node_ids` builds over
    every model. When it is ``None`` the model's own nodes are the scope.
    """
    graph = ReferenceGraph(model=model_name)

    # Pass 1 — register declared index sets as vertices. Merge the
    # document-scoped registry (v0.8.0+) with any model-nested one (pre-0.8.0);
    # a model-level entry wins a key collision.
    if not isinstance(index_sets, dict):
        index_sets = {}
    model_index_sets = model.get("index_sets")
    if isinstance(model_index_sets, dict):
        index_sets = {**index_sets, **model_index_sets}
    for name in index_sets:
        graph._ensure_vertex(
            ReferenceVertex(key=_index_set_key(name), kind=VertexKind.INDEX_SET, name=name)
        )

    # Pass 2 — walk every expression node of the model and of its inline
    # subsystems (the places `_collect_document_node_ids` searches for a
    # `from_faq` producer); assign a stable address, register aggregate /
    # id-bearing nodes, and add the within-node reference edges
    # (ranges[*].from, join.on). Also build id -> node for from_faq. A node's
    # outgoing edges must be in the graph wherever pass 3 can point a derived
    # index set at it, or a producer that ranges over its own derived set
    # would escape cycle detection.
    local_nodes: dict[str, _DocNode] = {}

    def register_node(node: dict, path: str) -> str | None:
        op = node.get("op")
        nid = node.get("id")
        nid = nid if isinstance(nid, str) and nid else None
        is_agg = op in AGGREGATE_OPS
        # only nodes that participate in addressing become vertices: the
        # aggregate/FAQ nodes and any node carrying an explicit id.
        if not is_agg and nid is None:
            return None
        addr = nid or path
        key = _node_key(addr)
        if nid is not None:
            if nid in local_nodes:
                raise ReferenceResolutionError(
                    DUPLICATE_NODE_ID,
                    f"duplicate expression-node id '{nid}' in model "
                    f"'{model_name}' (at {path} and {local_nodes[nid].path})",
                )
            local_nodes[nid] = _DocNode(addr=addr, path=path, op=op, model=model_name)
        graph._ensure_vertex(
            ReferenceVertex(key=key, kind=VertexKind.NODE, name=addr, op=op, node_id=nid, path=path)
        )
        return key

    def join_binder_class(node: dict, name: object, variables: dict) -> str | None:
        """Which binder class a ``join`` name resolves to, or ``None``.

        An ``on`` key column is POLYMORPHIC (esm-spec §4.9.5): it may name a
        loop symbol bound by the enclosing ``ranges``, a document-scoped index
        set (§9.7.5), or a declared component-local variable — a value-invention
        bin buffer. A binding that diagnoses such a name "must do so against the
        variable AND index-set registries", not against node-local names alone.

        The classes are tested in the order CONFORMANCE_SPEC §5.5.6 fixes,
        because a node-local binder SHADOWS a same-named declared variable
        (esm-spec §4.3.1 permits one string to be a variable reference outside an
        aggregate and an index symbol inside one):

        1. a name the node BINDS — a ``ranges`` key or a symbolic ``output_idx``
           entry — tested FIRST;
        2. a node-local string factor ``arg``;
        3. a declared component-local variable (the model's variable registry);
        4. a document-scoped index set.

        Anything else is unresolvable and raises
        ``E_REF_UNRESOLVED_JOIN_FACTOR``. Nothing here widens the check to
        "accept any string": a name in none of the four registries is still a
        typo and is still reported.
        """
        if not isinstance(name, str) or not name:
            return None
        # 1. node-local binders (these shadow a same-named variable)
        ranges = node.get("ranges")
        if isinstance(ranges, dict) and name in ranges:
            return "range"
        for o in node.get("output_idx") or []:
            if o == name:
                return "output_idx"
        # 2. node-local string factor args
        for a in node.get("args") or []:
            if a == name:
                return "arg"
        # 3. the enclosing component's variable registry — where a bin buffer
        #    lives
        if name in variables:
            return "variable"
        # 4. the document-scoped index-set registry
        if name in index_sets:
            return "index_set"
        return None

    def check_join_name(node: dict, name: object, variables: dict, key: str, path: str) -> None:
        if join_binder_class(node, name, variables) is None:
            raise ReferenceResolutionError(
                E_REF_UNRESOLVED_JOIN_FACTOR,
                f"join factor '{name if isinstance(name, str) else ''}' of node {key} "
                f"names no range, output index, factor arg, declared variable, "
                f"or index set in scope "
                f"(model '{model_name}', at {path})",
            )

    def process_node_refs(node: dict, variables: dict, key: str, path: str) -> None:
        # ranges[*].from -> index set
        ranges = node.get("ranges")
        if isinstance(ranges, dict):
            for idx_name, spec in ranges.items():
                if isinstance(spec, dict) and "from" in spec:
                    target = spec.get("from")
                    if not isinstance(target, str) or target not in index_sets:
                        raise ReferenceResolutionError(
                            E_REF_UNDECLARED_INDEX_SET,
                            f"range '{idx_name}' of node {key} references "
                            f"undeclared index set '{target}' "
                            f"(model '{model_name}', at {path})",
                        )
                    graph._add_edge(key, _index_set_key(target), EdgeKind.RANGE_FROM)
        # join[*].on[*] -> factor
        join = node.get("join")
        if isinstance(join, list):
            for clause in join:
                if not isinstance(clause, dict):
                    continue
                for pair in clause.get("on") or []:
                    if not isinstance(pair, (list, tuple)) or not pair:
                        continue
                    ref = pair[0]
                    check_join_name(node, ref, variables, key, path)
                    # BOTH key columns are references (esm-spec §4.9.5). Only the
                    # LEFT one carries the graph edge: the JOIN_FACTOR edge kind
                    # records the node's own key-column dependency, and the right
                    # column is frequently a document-scoped index set, which
                    # already has its own vertex kind. The right column is
                    # DIAGNOSED here and left un-edged, which is what makes
                    # `aggregate/join_filter.esm`'s ["src", "sourceType"] resolve
                    # through the index-set class without inventing a
                    # `factor:sourceType` twin of `index_set:sourceType`.
                    #
                    # A non-string right column is a SCHEMA defect
                    # (tests/invalid/faq/join_on_key_not_string.esm pins it
                    # there) and is not re-diagnosed as a reference error.
                    if len(pair) > 1 and isinstance(pair[1], str):
                        check_join_name(node, pair[1], variables, key, path)
                    graph._ensure_vertex(
                        ReferenceVertex(key=_factor_key(ref), kind=VertexKind.FACTOR, name=ref)
                    )
                    graph._add_edge(key, _factor_key(ref), EdgeKind.JOIN_FACTOR)

    # Two-step walk: register all nodes first (so every id is known before any
    # reference is resolved), then resolve within-node refs.
    pending: list[tuple[dict, dict, str, str]] = []  # (node, variables, key, path)

    def walk_component(component: dict, prefix: str) -> None:
        # Each component's declared variable registry scopes its own `join`
        # `on` key columns: a column may name a component-local variable — a
        # value-invention bin buffer written by an earlier equation — one of
        # the three binder classes esm-spec §4.9.5 makes an `on` column
        # polymorphic over. See `join_binder_class`.
        declared = component.get("variables")
        variables: dict = declared if isinstance(declared, dict) else {}
        for root_key in _WALK_ROOTS:
            for node, path in _addressable_nodes(component.get(root_key), f"{prefix}{root_key}"):
                key = register_node(node, path)
                if key is not None:
                    pending.append((node, variables, key, path))
        subsystems = component.get("subsystems")
        if isinstance(subsystems, dict):
            for name, sub in subsystems.items():
                if isinstance(sub, dict):
                    walk_component(sub, f"{prefix}subsystems/{name}/")

    walk_component(model, "")

    for node, variables, key, path in pending:
        process_node_refs(node, variables, key, path)

    # Pass 3 — derived index sets resolve their from_faq to a node by id, at
    # DOCUMENT scope (esm-spec.md §9.7.5): the producing node may live in any
    # model, since the registry entry naming it is visible to all of them.
    faq_scope = local_nodes if document_nodes is None else document_nodes
    for name, entry in index_sets.items():
        if not isinstance(entry, dict):
            continue
        if entry.get("kind") == "derived":
            faq = entry.get("from_faq")
            target = faq_scope.get(faq) if isinstance(faq, str) else None
            if target is None:
                raise ReferenceResolutionError(
                    E_REF_UNKNOWN_FAQ_NODE,
                    f"derived index set '{name}' references from_faq '{faq}', "
                    "which is not the id of any expression node in the document",
                )
            # The producer may belong to another model; give this graph a
            # vertex for it so the edge has a real endpoint. Idempotent: a
            # local producer was already registered in pass 2.
            graph._ensure_vertex(
                ReferenceVertex(
                    key=_node_key(target.addr),
                    kind=VertexKind.NODE,
                    name=target.addr,
                    op=target.op,
                    node_id=faq,
                    path=target.path,
                )
            )
            graph._add_edge(_index_set_key(name), _node_key(target.addr), EdgeKind.FROM_FAQ)

    return graph


def resolve_references(document: dict) -> dict[str, ReferenceGraph]:
    """Resolve reference edges for every model in ``document``.

    Returns a ``{model_name: ReferenceGraph}`` map. Raises
    :class:`ReferenceResolutionError` on any unresolved reference *or* reference
    cycle (each model's graph is checked acyclic eagerly here).

    Node ids are collected from **every** model first, so a derived index set's
    ``from_faq`` may name a producer in any model (esm-spec.md §9.7.5) and a
    duplicate id anywhere in the document is an error.
    """
    out: dict[str, ReferenceGraph] = {}
    models = document.get("models") or {}
    if not isinstance(models, dict):
        return out
    # The index-set registry is document-scoped (v0.8.0): read it once from the
    # top level and thread it into every model's graph.
    doc_index_sets = document.get("index_sets") or {}
    if not isinstance(doc_index_sets, dict):
        doc_index_sets = {}
    document_nodes = _collect_document_node_ids(document)
    for model_name, model in models.items():
        if not isinstance(model, dict):
            continue
        graph = _build_reference_graph(model, model_name, doc_index_sets, document_nodes)
        cyc = graph.detect_cycle()
        if cyc is not None:
            raise ReferenceResolutionError(
                E_REF_CYCLE,
                f"reference cycle in model '{model_name}': " + " -> ".join(cyc),
                cycle=cyc,
            )
        out[model_name] = graph
    return out
