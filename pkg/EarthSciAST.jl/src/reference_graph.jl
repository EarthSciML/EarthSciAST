# reference_graph.jl — build-time reference resolution for the semiring-FAQ
# unified IR.
#
# Implements *node addressing* and *reference-edge resolution* — the hard
# prerequisite the §6.1 cadence-partition pass of the `semiring-faq-unified-ir`
# RFC calls out:
#
#   "node addressing — referencing a node by id — is a hard prerequisite: the
#    pass cannot be built until `from_faq` and join references are real edges in
#    this DAG."
#
# The partition pass classifies every node by cadence (CONST / DISCRETE /
# CONTINUOUS) by walking the *inter-node* dependency DAG bottom-up
# (`class(n) = max` over inputs). For that walk to exist, three kinds of name/id
# reference in the document must be resolved into real, queryable graph edges
# (RFC §6.1 "Propagation"):
#
#   * an aggregate node → an index set it references (`ranges[*].from`);
#   * a `kind:"derived"` index set → its `from_faq` node (by stable id);
#   * an aggregate `join.on` factor → the factor it names.
#
# Like the Python and Rust bindings, this pass operates on the **raw parsed
# document** (a nested `AbstractDict`/`AbstractVector`, e.g. the JSON3 object or
# a `Dict{String,Any}`) rather than the typed `OpExpr`/`Model` structs: its
# public signature takes a raw document in every binding. The pass is
# self-contained and additive — a document using none of these features yields
# an empty-but-valid graph.
#
# The `ReferenceGraph` output is the queryable surface the partition pass
# consumes: `dependencies` / `dependents` give the DAG adjacency, and
# `topological_order` both detects reference cycles (an out-of-scope
# implicit/iterative solve, RFC §6.1 "Acyclicity") and yields a bottom-up
# evaluation order.

using OrderedCollections: OrderedDict

# --- stable error codes (mirrored across the Python/Rust bindings) ----------

const E_REF_UNDECLARED_INDEX_SET = "E_REF_UNDECLARED_INDEX_SET"
const E_REF_UNKNOWN_FAQ_NODE = "E_REF_UNKNOWN_FAQ_NODE"
const E_REF_UNRESOLVED_JOIN_FACTOR = "E_REF_UNRESOLVED_JOIN_FACTOR"
const E_REF_CYCLE = "E_REF_CYCLE"

# --- vertex / edge kind tags (string-valued, cross-language stable) ---------

const REF_VERTEX_NODE = "node"
const REF_VERTEX_INDEX_SET = "index_set"
const REF_VERTEX_FACTOR = "factor"

const REF_EDGE_RANGE_FROM = "range_from"
const REF_EDGE_FROM_FAQ = "from_faq"
const REF_EDGE_JOIN_FACTOR = "join_factor"

"""
    ReferenceResolutionError(code, message[, cycle])

A reference could not be resolved, or the reference graph has a cycle. Carries a
stable `code` (one of the `E_REF_*` constants, or the public
`duplicate_node_id`, esm-spec §4.7) so callers and the cross-binding
conformance suite can assert on the failure mode, and a human-readable
`message`. For a cycle, `cycle` holds the offending vertex-key path.
"""
struct ReferenceResolutionError <: EarthSciASTError
    code::String
    message::String
    cycle::Union{Nothing, Vector{String}}
end
ReferenceResolutionError(code::AbstractString, message::AbstractString) =
    ReferenceResolutionError(String(code), String(message), nothing)

"""
    ReferenceVertex

A vertex in the reference graph, addressed by a kind-namespaced `key`
(`"\$kind:\$name"`). For a node vertex, `name` is the node's stable address: its
explicit `id` when present, else its structural path (e.g.
`equations/0/rhs/expr`). `op`, `node_id`, and `path` are diagnostic metadata.
"""
struct ReferenceVertex
    key::String
    kind::String
    name::String
    op::Union{Nothing, String}
    node_id::Union{Nothing, String}
    path::Union{Nothing, String}
end

"""
    ReferenceEdge

A directed `source → target` edge: *source references / depends on target*.
"""
struct ReferenceEdge
    source::String
    target::String
    kind::String
end

"""
    ReferenceGraph

The resolved reference DAG for one model — the partition pass's input. Edges
point from a vertex to a vertex it *depends on*, so a bottom-up
([`topological_order`](@ref)) walk visits each vertex after its dependencies —
the order `class(n) = max(class(inputs))` propagation needs.
"""
mutable struct ReferenceGraph
    model::String
    vertices::OrderedDict{String, ReferenceVertex}
    edges::Vector{ReferenceEdge}
    out::OrderedDict{String, Vector{String}}
    incoming::OrderedDict{String, Vector{String}}
end
ReferenceGraph(model::AbstractString = "") = ReferenceGraph(
    String(model),
    OrderedDict{String, ReferenceVertex}(),
    ReferenceEdge[],
    OrderedDict{String, Vector{String}}(),
    OrderedDict{String, Vector{String}}(),
)

function _ensure_vertex!(g::ReferenceGraph, v::ReferenceVertex)
    if !haskey(g.vertices, v.key)
        g.vertices[v.key] = v
        get!(g.out, v.key, String[])
        get!(g.incoming, v.key, String[])
    end
    return g
end

function _add_edge!(
        g::ReferenceGraph, source::AbstractString, target::AbstractString,
        kind::AbstractString
    )
    push!(g.edges, ReferenceEdge(String(source), String(target), String(kind)))
    push!(get!(g.out, String(source), String[]), String(target))
    push!(get!(g.incoming, String(target), String[]), String(source))
    return g
end

"""
    dependencies(g, key)

Vertices `key` references / depends on (its out-neighbours).
"""
dependencies(g::ReferenceGraph, key::AbstractString) = copy(get(g.out, String(key), String[]))

"""
    dependents(g, key)

Vertices that reference / depend on `key` (its in-neighbours).
"""
dependents(g::ReferenceGraph, key::AbstractString) = copy(get(g.incoming, String(key), String[]))

"""
    edges_of_kind(g, kind)

All edges of a given kind, in insertion order.
"""
edges_of_kind(g::ReferenceGraph, kind::AbstractString) =
    [e for e in g.edges if e.kind == String(kind)]

"""
    detect_cycle(g) -> Union{Nothing,Vector{String}}

Return a reference cycle as a vertex-key path `[v, …, v]` (the repeated vertex
closes the cycle), or `nothing` if the graph is acyclic. Three-color DFS over
the dependency edges, deterministic (sorted vertices, sorted neighbours).
"""
function detect_cycle(g::ReferenceGraph)
    sorted_out = Dict{String, Vector{String}}(k => sort(v) for (k, v) in g.out)
    return _find_cycle(sorted_out, sort(collect(keys(g.vertices))))
end

"""
    topological_order(g) -> Vector{String}

Bottom-up order (dependencies before dependents). Throws a
[`ReferenceResolutionError`](@ref) (`E_REF_CYCLE`) if the graph is cyclic — a
cycle among reference edges is an out-of-scope implicit/iterative solve (RFC
§6.1 "Acyclicity").
"""
function topological_order(g::ReferenceGraph)
    cyc = detect_cycle(g)
    cyc !== nothing && throw(
        ReferenceResolutionError(
            E_REF_CYCLE, "reference cycle detected: " * join(cyc, " -> "), cyc
        )
    )
    emitted = String[]
    done = Set{String}()
    # Round-based scan in the cross-binding emission order; vertices emitted in an earlier round are dropped from the scan
    # list instead of being re-checked every subsequent round.
    remaining = sort(collect(keys(g.vertices)))
    while !isempty(remaining)
        progressed = false
        next_remaining = String[]
        for k in remaining
            if all(d -> d in done, get(g.out, k, String[]))
                push!(emitted, k)
                push!(done, k)
                progressed = true
            else
                push!(next_remaining, k)
            end
        end
        progressed || break
        remaining = next_remaining
    end
    return emitted
end

# --- raw-document access ------------------------------------------------------
#
# The public entry points normalize their argument once (`_to_ordered_shared`:
# string keys whatever the carrier, Symbol-keyed dicts and JSON3 objects
# included), so the walks below read it through the shared `_raw_get` /
# `_raw_haskey` (json_walk.jl).

const _AGGREGATE_OPS = ("faq",)

_node_key(addr::AbstractString) = string(REF_VERTEX_NODE, ":", addr)
_index_set_key(name::AbstractString) = string(REF_VERTEX_INDEX_SET, ":", name)
_factor_key(name::AbstractString) = string(REF_VERTEX_FACTOR, ":", name)

# Sorted, so the walk visits object keys in one order whatever the Dict type: a
# plain `Dict` hashes `rhs` before `lhs`, which made Julia report a different
# first unresolved reference than the other bindings. Go sorts the same way.
_str_keys(d::AbstractDict) = sort!(String[string(k) for k in keys(d)])

_as_dict(x) = x isa AbstractDict ? x : nothing
_as_vec(x) = x isa AbstractVector ? x : nothing
_as_str(x) = x isa AbstractString ? String(x) : nothing
function _nonempty_str(x)
    s = _as_str(x)
    return (s !== nothing && !isempty(s)) ? s : nothing
end

_is_node(x) = x isa AbstractDict && _raw_haskey(x, "op")

# Which binder class a `join` name resolves to, or `nothing`.
#
# An `on` key column is POLYMORPHIC (esm-spec §4.9.5): it may name a loop symbol
# bound by the enclosing `ranges`, a document-scoped index set (§9.7.5), or a
# declared component-local variable — a value-invention bin buffer. A binding
# that diagnoses such a name "must do so against the variable AND index-set
# registries", not against node-local names alone.
#
# The classes are tested in the order CONFORMANCE_SPEC §5.5.6 fixes, because a
# node-local binder SHADOWS a same-named declared variable (esm-spec §4.3.1
# permits one string to be a variable reference outside an aggregate and an
# index symbol inside one):
#
#   1. a name the node BINDS — a `ranges` key or a symbolic `output_idx` entry —
#      tested FIRST;
#   2. a node-local string factor `arg`;
#   3. a declared component-local variable (the model's variable registry);
#   4. a document-scoped index set.
#
# Anything else is unresolvable and raises E_REF_UNRESOLVED_JOIN_FACTOR. Nothing
# here widens the check to "accept any string": a name in none of the four
# registries is still a typo and is still reported.
function _join_binder_class(
        node::AbstractDict, name::Union{Nothing, AbstractString},
        variables::Union{Nothing, AbstractDict},
        index_sets::Union{Nothing, AbstractDict}
    )
    (name === nothing || isempty(name)) && return nothing
    nm = String(name)
    # 1. node-local binders (these shadow a same-named variable)
    ranges = _as_dict(_raw_get(node, "ranges"))
    ranges !== nothing && _raw_haskey(ranges, nm) && return "range"
    oi = _as_vec(_raw_get(node, "output_idx"))
    if oi !== nothing
        for o in oi
            _as_str(o) == nm && return "output_idx"
        end
    end
    # 2. node-local string factor args
    args = _as_vec(_raw_get(node, "args"))
    if args !== nothing
        for a in args
            _as_str(a) == nm && return "arg"
        end
    end
    # 3. the model's variable registry — where a bin buffer lives
    variables !== nothing && _raw_haskey(variables, nm) && return "variable"
    # 4. the document-scoped index-set registry
    index_sets !== nothing && _raw_haskey(index_sets, nm) && return "index_set"
    return nothing
end

# Diagnose one `join` name, throwing the unresolved-join-factor error when it
# resolves in none of the four binder classes.
function _check_join_name(
        node::AbstractDict, name::Union{Nothing, AbstractString},
        variables::Union{Nothing, AbstractDict},
        index_sets::Union{Nothing, AbstractDict},
        key::AbstractString, model_name::AbstractString,
        path::AbstractString; label::AbstractString = "join factor"
    )
    if _join_binder_class(node, name, variables, index_sets) === nothing
        throw(
            ReferenceResolutionError(
                E_REF_UNRESOLVED_JOIN_FACTOR,
                "$(label) '$(name === nothing ? "" : name)' of node $(key) names no range, " *
                    "output index, factor arg, declared variable, or index set in scope " *
                    "(model '$(model_name)', at $(path))"
            )
        )
    end
    return nothing
end

# One id-bearing expression node, as the `from_faq` scope sees it.
struct _RefNode
    addr::String
    path::String
    op::Union{Nothing, String}
end

# The model members whose expression trees carry addressable nodes.
const _WALK_ROOTS = ("equations", "initialization_equations")

function _register_and_process!(
        g::ReferenceGraph, node::AbstractDict, path::AbstractString,
        model_name::AbstractString,
        index_sets::Union{Nothing, AbstractDict},
        variables::Union{Nothing, AbstractDict},
        id_to_addr::OrderedDict{String, _RefNode}
    )
    op = _as_str(_raw_get(node, "op"))
    nid = _nonempty_str(_raw_get(node, "id"))
    is_agg = op !== nothing && op in _AGGREGATE_OPS
    # only aggregate / FAQ nodes and any node carrying an explicit id become
    # addressable vertices.
    (is_agg || nid !== nothing) || return g

    addr = nid !== nothing ? nid : String(path)
    key = _node_key(addr)

    if nid !== nothing
        if haskey(id_to_addr, nid)
            throw(
                ReferenceResolutionError(
                    ERROR_CODES.DUPLICATE_NODE_ID,
                    "duplicate expression-node id '$(nid)' in model '$(model_name)' " *
                        "(at $(path) and $(id_to_addr[nid].path))"
                )
            )
        end
        id_to_addr[nid] = _RefNode(addr, String(path), op)
    end

    _ensure_vertex!(g, ReferenceVertex(key, REF_VERTEX_NODE, addr, op, nid, String(path)))

    # ranges[*].from -> index set
    ranges = _as_dict(_raw_get(node, "ranges"))
    if ranges !== nothing
        for idx_name in _str_keys(ranges)
            spec = _as_dict(_raw_get(ranges, idx_name))
            (spec !== nothing && _raw_haskey(spec, "from")) || continue
            target = _as_str(_raw_get(spec, "from"))
            declared = index_sets !== nothing && target !== nothing && _raw_haskey(index_sets, target)
            if target === nothing || isempty(target) || !declared
                throw(
                    ReferenceResolutionError(
                        E_REF_UNDECLARED_INDEX_SET,
                        "range '$(idx_name)' of node $(key) references undeclared index set " *
                            "'$(target === nothing ? "" : target)' (model '$(model_name)', at $(path))"
                    )
                )
            end
            _add_edge!(g, key, _index_set_key(target), REF_EDGE_RANGE_FROM)
        end
    end

    # join[*].on[*] -> factor
    join_clauses = _as_vec(_raw_get(node, "join"))
    if join_clauses !== nothing
        for clause in join_clauses
            cld = _as_dict(clause)
            cld === nothing && continue
            # A Phase-2a `overlap` clause references const-array ENVELOPE factors
            # via `src_env` / `tgt_env`; each must resolve in join-name scope
            # just like a bin-equality key column. CONFORMANCE_SPEC §5.5.6 makes
            # these ALWAYS factor variables, so the variable registry (class 3)
            # is what resolves them.
            ov = _as_dict(_raw_get(cld, "overlap"))
            if ov !== nothing
                for envkey in ("src_env", "tgt_env")
                    names = _as_vec(_raw_get(ov, envkey))
                    names === nothing && continue
                    for nm in names
                        ref = _as_str(nm)
                        _check_join_name(
                            node, ref, variables, index_sets, key, model_name, path;
                            label = "overlap-join env factor"
                        )
                        _ensure_vertex!(
                            g, ReferenceVertex(
                                _factor_key(ref), REF_VERTEX_FACTOR, ref, nothing, nothing, nothing
                            )
                        )
                        _add_edge!(g, key, _factor_key(ref), REF_EDGE_JOIN_FACTOR)
                    end
                end
                continue
            end
            on = _as_vec(_raw_get(cld, "on"))
            on === nothing && continue
            for pair in on
                pv = _as_vec(pair)
                (pv === nothing || isempty(pv)) && continue
                ref = _as_str(pv[1])
                _check_join_name(node, ref, variables, index_sets, key, model_name, path)
                # BOTH key columns are references (esm-spec §4.9.5). Only the
                # LEFT one carries the graph edge: the join_factor edge kind
                # records the node's own key-column dependency, and the right
                # column is frequently a document-scoped index set, which already
                # has its own vertex kind. The right column is DIAGNOSED here and
                # left un-edged, which is what makes
                # `aggregate/join_filter.esm`'s ["src", "sourceType"] resolve
                # through the index-set class without inventing a
                # `factor:sourceType` twin of `index_set:sourceType`.
                #
                # A non-string right column is a SCHEMA defect
                # (tests/invalid/faq/join_on_key_not_string.esm pins it
                # there) and is not re-diagnosed as a reference error.
                if length(pv) > 1
                    right = _as_str(pv[2])
                    right === nothing ||
                        _check_join_name(node, right, variables, index_sets, key, model_name, path)
                end
                _ensure_vertex!(
                    g, ReferenceVertex(
                        _factor_key(ref), REF_VERTEX_FACTOR, ref, nothing, nothing, nothing
                    )
                )
                _add_edge!(g, key, _factor_key(ref), REF_EDGE_JOIN_FACTOR)
            end
        end
    end

    return g
end

function _walk!(
        g::ReferenceGraph, value, path::AbstractString, model_name::AbstractString,
        index_sets::Union{Nothing, AbstractDict},
        variables::Union{Nothing, AbstractDict},
        id_to_addr::OrderedDict{String, _RefNode}
    )
    _walk_json_path(value, path; keys = _str_keys) do at, v
        (v isa AbstractDict && _is_node(v)) &&
            _register_and_process!(g, v, at, model_name, index_sets, variables, id_to_addr)
        return true
    end
    return g
end

"""
    _foreach_document_node_id(f, document)

Call `f(id, path, node)` for every expression node of `document` carrying an
explicit `id`, where `path` is the node's JSON Pointer without its leading `/`
(`models/M/equations/0/rhs`). Walks every model's [`_WALK_ROOTS`](@ref), in
document order: the one walk both [`_collect_document_node_ids`](@ref) and the
`duplicate_node_id` validator (esm-spec §4.7) read ids off.
"""
function _foreach_document_node_id(f, document::AbstractDict)
    models = _as_dict(_raw_get(document, "models"))
    models === nothing && return nothing
    function walk_model(model, prefix)
        model === nothing && return
        for root in _WALK_ROOTS
            value = _raw_get(model, root)
            value === nothing && continue
            _walk_json_path(value, root; keys = _str_keys) do at, v
                (v isa AbstractDict && _is_node(v)) || return true
                nid = _nonempty_str(_raw_get(v, "id"))
                nid === nothing || f(nid, string(prefix, "/", at), v)
                return true
            end
        end
        subs = _as_dict(_raw_get(model, "subsystems"))
        subs === nothing && return
        for name in _str_keys(subs)
            walk_model(_as_dict(_raw_get(subs, name)), "$(prefix)/subsystems/$(_ptr_escape(name))")
        end
        return
    end
    for name in _str_keys(models)
        walk_model(_as_dict(_raw_get(models, name)), "models/$(_ptr_escape(name))")
    end
    return nothing
end

"""
    _collect_document_node_ids(document) -> OrderedDict{String,_RefNode}

Every explicit expression-node `id` in `document`, keyed by id.

`from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5): a document-scoped
`index_sets` entry is visible to every model, so the node it names may live in
ANY of them. This pass therefore runs over all models BEFORE any single model's
graph is built.

Because ids from different models share one namespace, uniqueness is a
DOCUMENT-wide requirement: a duplicate `id` anywhere in the document is
`duplicate_node_id` (esm-spec §4.7).
"""
function _collect_document_node_ids(document::AbstractDict)
    nodes = OrderedDict{String, _RefNode}()
    _foreach_document_node_id(document) do nid, path, v
        haskey(nodes, nid) && throw(
            ReferenceResolutionError(
                ERROR_CODES.DUPLICATE_NODE_ID,
                "duplicate expression-node id '$(nid)' in document " *
                    "(at $(path) and $(nodes[nid].path))"
            )
        )
        nodes[nid] = _RefNode(nid, path, _as_str(_raw_get(v, "op")))
    end
    return nodes
end

# Union of the document-scoped registry and any model-nested one, with the
# model's entries taking precedence. Returns `nothing` when neither exists, so
# the "no registry at all" branches below stay unchanged.
function _merge_index_sets(
        model_sets::Union{Nothing, AbstractDict},
        doc_sets::Union{Nothing, AbstractDict}
    )
    doc_sets === nothing && return model_sets
    model_sets === nothing && return doc_sets
    merged = OrderedDict{String, Any}()
    for k in _str_keys(doc_sets)
        merged[k] = _raw_get(doc_sets, k)
    end
    for k in _str_keys(model_sets)
        merged[k] = _raw_get(model_sets, k)
    end
    return merged
end

"""
    build_reference_graph(model::AbstractDict, model_name="", index_sets=nothing)
        -> ReferenceGraph

Resolve the reference edges of one `model` dict into a graph. Throws a
[`ReferenceResolutionError`](@ref) on a duplicate node id, an undeclared
`ranges[*].from` index set, a `from_faq` naming no node, or an unresolved
`join.on` factor. (Cycles are reported lazily by [`topological_order`](@ref), or
eagerly by [`resolve_references`](@ref).)

`index_sets` is the **document-scoped** index-set registry (RFC §5.2). Since
v0.8.0 that registry is a sibling of `models` at the top level of the document,
not a key on each model, and in esm 1.0.0 it is the only place it may appear
(`esm-schema.json` declares `index_sets` at `/properties/index_sets` and
nowhere else). [`resolve_references`](@ref) threads the document's registry in
for every model; a caller holding only a raw model dict may pass it explicitly,
or omit it and get the pre-0.8.0 model-nested `index_sets` key as a fallback.

Until API_SPEC.md §8 item 17 this method read ONLY `model["index_sets"]` and
took no registry argument, so on any v0.8.0+ document every `ranges[*].from`
target was undeclared and the pass raised `undeclared_index_set` where Python,
Rust and Go all built the graph. The optional trailing argument is the shape
Python (`index_sets=`) and Go (`docIndexSets`) already use; Rust spells it as
the separate `build_reference_graph_with_index_sets`.

`from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5). A caller holding one
model gets that model as its own document, which is the right answer for a
one-model document; [`resolve_references`](@ref) is the document-scoped entry
point and resolves against every model's nodes.
"""
function build_reference_graph(
        model::AbstractDict, model_name::AbstractString = "",
        index_sets::Union{Nothing, AbstractDict} = nothing
    )
    sets = index_sets === nothing ? nothing : _to_ordered_shared(index_sets)
    return _build_reference_graph(_to_ordered_shared(model), model_name, sets, nothing)
end

# `build_reference_graph`, plus the document-wide `from_faq` scope.
# `document_nodes` is the map `_collect_document_node_ids` builds over every
# model; when it is `nothing` the model's own nodes are the scope.
function _build_reference_graph(
        model::AbstractDict, model_name::AbstractString,
        index_sets::Union{Nothing, AbstractDict},
        document_nodes::Union{Nothing, OrderedDict{String, _RefNode}}
    )
    g = ReferenceGraph(model_name)
    # Merge the document-scoped registry (v0.8.0+) with any model-nested one
    # (pre-0.8.0); model-level entries win a key collision, matching Rust and
    # Go. For a schema-valid 1.0.0 document only one of the two is ever
    # non-empty, so the merge is observationally the same as Python's
    # "document registry, else the model key" fallback.
    index_sets = _merge_index_sets(_as_dict(_raw_get(model, "index_sets")), index_sets)

    # Pass 1 — register declared index sets as vertices.
    if index_sets !== nothing
        for name in _str_keys(index_sets)
            _ensure_vertex!(
                g, ReferenceVertex(
                    _index_set_key(name), REF_VERTEX_INDEX_SET, name, nothing, nothing, nothing
                )
            )
        end
    end

    # Pass 2 — walk every expression node of the model and of its inline
    # subsystems (the places `_collect_document_node_ids` searches for a
    # `from_faq` producer): assign a stable address, register aggregate /
    # id-bearing nodes, add within-node reference edges (ranges[*].from,
    # join.on), and build id -> address for from_faq. A node's outgoing edges
    # must be in the graph wherever pass 3 can point a derived index set at it,
    # or a producer that ranges over its own derived set would escape cycle
    # detection.
    #
    # Each component's declared variable registry scopes its own `join` `on`
    # key columns: a column may name a component-local variable — a
    # value-invention bin buffer written by an earlier equation — one of the
    # three binder classes esm-spec §4.9.5 makes an `on` column polymorphic
    # over. See `_join_binder_class`.
    id_to_addr = OrderedDict{String, _RefNode}()
    function walk_component(component, prefix)
        variables = _as_dict(_raw_get(component, "variables"))
        for root in _WALK_ROOTS
            v = _raw_get(component, root)
            v === nothing ||
                _walk!(g, v, prefix * root, model_name, index_sets, variables, id_to_addr)
        end
        subs = _as_dict(_raw_get(component, "subsystems"))
        subs === nothing && return
        for name in _str_keys(subs)
            sub = _as_dict(_raw_get(subs, name))
            sub === nothing || walk_component(sub, "$(prefix)subsystems/$(_ptr_escape(name))/")
        end
        return
    end
    walk_component(model, "")

    # Pass 3 — derived index sets resolve their from_faq to a node by id, at
    # DOCUMENT scope (esm-spec.md §9.7.5): the producing node may live in any
    # model, since the registry entry naming it is visible to all of them.
    faq_scope = document_nodes === nothing ? id_to_addr : document_nodes
    if index_sets !== nothing
        for name in _str_keys(index_sets)
            entry = _as_dict(_raw_get(index_sets, name))
            entry === nothing && continue
            _as_str(_raw_get(entry, "kind")) == "derived" || continue
            faq = _as_str(_raw_get(entry, "from_faq"))
            if faq === nothing || !haskey(faq_scope, faq)
                throw(
                    ReferenceResolutionError(
                        E_REF_UNKNOWN_FAQ_NODE,
                        "derived index set '$(name)' references from_faq " *
                            "'$(faq === nothing ? "" : faq)', which is not the id of any " *
                            "expression node in the document"
                    )
                )
            end
            target = faq_scope[faq]
            # The producer may belong to another model; give this graph a vertex
            # for it so the edge has a real endpoint. `_ensure_vertex!` is
            # idempotent: a local producer was already registered in pass 2.
            _ensure_vertex!(
                g, ReferenceVertex(
                    _node_key(target.addr), REF_VERTEX_NODE, target.addr,
                    target.op, faq, target.path
                )
            )
            _add_edge!(g, _index_set_key(name), _node_key(target.addr), REF_EDGE_FROM_FAQ)
        end
    end

    return g
end

"""
    resolve_references(document::AbstractDict) -> OrderedDict{String,ReferenceGraph}

Resolve reference edges for every model in `document`. Throws a
[`ReferenceResolutionError`](@ref) on any unresolved reference *or* reference
cycle (each model's graph is checked acyclic eagerly here).

The document's top-level `index_sets` registry is threaded into every model's
[`build_reference_graph`](@ref) call — that is where esm 1.0.0 puts it.

Node ids are collected from EVERY model first, so a derived index set's
`from_faq` may name a producer in any model (esm-spec.md §9.7.5) and a duplicate
id anywhere in the document is an error.
"""
function resolve_references(document::AbstractDict)
    document = _to_ordered_shared(document)
    out = OrderedDict{String, ReferenceGraph}()
    models = _as_dict(_raw_get(document, "models"))
    models === nothing && return out
    doc_index_sets = _as_dict(_raw_get(document, "index_sets"))
    document_nodes = _collect_document_node_ids(document)
    for name in _str_keys(models)
        model = _as_dict(_raw_get(models, name))
        model === nothing && continue
        g = _build_reference_graph(model, name, doc_index_sets, document_nodes)
        cyc = detect_cycle(g)
        cyc !== nothing && throw(
            ReferenceResolutionError(
                E_REF_CYCLE, "reference cycle in model '$(name)': " * join(cyc, " -> "), cyc
            )
        )
        out[name] = g
    end
    return out
end
