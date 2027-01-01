# The load-time rewrite pass for `expression_templates` on the raw document
# (esm-spec §9.6): substitution, apply-site expansion, `match` rules and the
# §9.6.3 fixpoint. It works on the raw JSON view and returns the rewritten
# `OrderedDict{String,Any}` document for `coerce_esm_file`.
#
# A template without `match` is expanded where an `apply_expression_template`
# node names it, its `bindings` supplying each param. A template with `match` is
# an auto-applied rule: its params are wildcards (an operand param binds the
# matched sub-AST, a scalar-field param the matched literal), and an optional
# `where` block (§9.6.1) restricts it statically to captures whose declared
# `shape` matches; a rule `where` excludes does not match at that node.
#
# Rewriting (`_rewrite_to_fixpoint`) runs passes of one outermost-first walk
# each (`_rewrite_pass`). At each node the walk first tries a rule: an
# `apply_expression_template` is expanded, else the matching rule with the
# highest `priority` (default 0, ties by declaration order) fires. Its body
# replaces the node and is not descended into in the same pass. Passes repeat
# until one rewrites nothing; `MAX_REWRITE_PASSES` productive passes without
# converging reject the file with `rewrite_rule_nonterminating`. Only eager
# (target-bearing, §9.6.4 rule 3) apply references are expanded here; the rest
# survive as leaves and each component keeps its `expression_templates` block as
# the registry the build resolves them against. A rewrite-target op that
# survives into an evaluation position is refused later (`unlowered_operator`).

const APPLY_EXPRESSION_TEMPLATE_OP = "apply_operator"

# Every expansion of a template reference made in this process (raw or typed),
# and the `:tpl_expanded` build count: the explicit expansion utilities
# (`Expand`, `expand_flattened_refs`, the `:mtk` target) are the only callers
# expected to move it; load, flatten, validation and build leave it at 0.
const TEMPLATE_EXPANSIONS = Threads.Atomic{Int}(0)
_note_expansion!() = (Threads.atomic_add!(TEMPLATE_EXPANSIONS, 1); _count!(:tpl_expanded); nothing)

"""
    _BodyView

How the rewrite engine sees a template body it rewrites for one template
instance (esm-spec §9.6.4 rule 3): `params` — the template's parameters, each a
leaf; `lit` — the literal the instance binds to each parameter in a structural
position (a scalar field, a `ranges` bound or `from`, an `enum` argument);
`kinds` — the kind of what it binds to each parameter
([`_instance_entry`](@ref)), which a `where` `shape` constraint reads.
"""
struct _BodyView
    params::Set{String}
    lit::Dict{String, Any}
    kinds::Dict{String, String}
end

struct _NoLit end
const _NO_LIT = _NoLit()

# ---------------------------------------------------------------------------
# Substitution
# ---------------------------------------------------------------------------

"""
    _substitute(body, bindings) -> instantiated tree

Pure structural substitution of `bindings` into a template `body`: every
string node naming a bound param is replaced by its binding. The replacement
is spliced verbatim — NOT re-scanned for further params (esm-spec §9.6.3
rule 2: a replacement body is not re-matched).

STRUCTURAL SHARING: the instantiated tree shares every untouched subtree with
`body` and splices each binding BY REFERENCE (no deep copy), so repeated
references to the same template compose into a DAG whose size is linear in
the source, not exponential in nesting depth. This is a pure representation
choice — identical subtrees are observationally indistinguishable, so the
§9.6.3 fixpoint and every serialized byte are unchanged. The invariant that
makes it sound is the same one the typed IR already relies on (`OpExpr`,
types.jl): expanded trees are values — every later pass either reads them or
copies-with-changes; the one in-place mutation on the raw view
(`_narrow_arg_literals!`) is idempotent and value-local, so aliased visits
commute. The memo is keyed on node IDENTITY so shared subtrees are
substituted once.
"""
function _substitute(body, bindings::Dict{String, Any})
    isempty(bindings) && return body
    return _rewrite_json(body) do rw, n
        n isa AbstractString && return get(bindings, String(n), n)
        # esm-spec §9.6.3 constraint 5 / §9.6.4 rule 4: parameter substitution
        # applies inside a nested `apply_expression_template` reference's
        # `bindings` values exactly as any other Expression position, but the
        # `name` field is never a substitution site.
        _is_apply_node(n) && return _rewrite_json_children(rw, n; keep = "name")
        return _JSON_DESCEND
    end
end

# Whether the raw JSON node `n` is an `apply_expression_template` node.
function _is_apply_node(n)
    _is_object(n) || return false
    op = _raw_get(n, "op")
    return op !== nothing && string(op) == APPLY_EXPRESSION_TEMPLATE_OP
end

"""
    _resolve_apply_site(node, templates, scope; reject_match_rule=false)
        -> (name, decl, bindings_raw)

The ONE call-site resolution shared by [`_expand_apply`](@ref) (expansion)
and [`_validate_apply_ref`](@ref) (surviving-reference check): `name` present,
declared in `templates`, `bindings` an object covering the declaration's
`params` exactly. `reject_match_rule = true` additionally rejects a reference
to a `match` rewrite rule (only match-less templates are invocable by name,
esm-spec §9.6.2); that check runs directly after the declaration lookup, so it
takes precedence over a bindings mismatch. Throws the stable §9.6.6
diagnostics.
"""
function _resolve_apply_site(
        node, templates::AbstractDict, scope::String;
        reject_match_rule::Bool = false
    )
    name_raw = _raw_get(node, "name")
    name_raw === nothing && throw(
        ExpressionTemplateError(
            ERROR_CODES.OPERATOR_INVALID_DEFINITION,
            "$scope: apply_expression_template node missing 'name'"
        )
    )
    name = string(name_raw)
    decl = get(templates, name, nothing)
    decl === nothing && throw(
        ExpressionTemplateError(
            ERROR_CODES.OPERATOR_UNKNOWN_DEFINITION,
            "$scope: apply_expression_template references undeclared template '$name'"
        )
    )
    if reject_match_rule && _raw_get(decl, "match") !== nothing
        throw(
            ExpressionTemplateError(
                ERROR_CODES.OPERATOR_UNKNOWN_DEFINITION,
                "$scope: apply_expression_template references '$name', a `match` " *
                    "rewrite rule — only match-less templates are invocable by name (esm-spec §9.6.2)"
            )
        )
    end
    bindings_raw = _raw_get(node, "bindings")
    (bindings_raw === nothing || !_is_object(bindings_raw)) && throw(
        ExpressionTemplateError(
            ERROR_CODES.OPERATOR_BINDINGS_MISMATCH,
            "$scope: apply_expression_template '$name' missing 'bindings' object"
        )
    )
    decl_params = _TemplateDecl(decl).params
    declared = Set(decl_params)
    provided = Set{String}(_key_names(bindings_raw))
    for p in decl_params
        p in provided || throw(
            ExpressionTemplateError(
                ERROR_CODES.OPERATOR_BINDINGS_MISMATCH,
                "$scope: apply_expression_template '$name' missing binding for param '$p'"
            )
        )
    end
    for p in provided
        p in declared || throw(
            ExpressionTemplateError(
                ERROR_CODES.OPERATOR_BINDINGS_MISMATCH,
                "$scope: apply_expression_template '$name' supplies unknown param '$p'"
            )
        )
    end
    return (name, decl, bindings_raw)
end

function _expand_apply(node, templates::AbstractDict, scope::String)
    _, decl, bindings_raw = _resolve_apply_site(node, templates, scope)
    # The bindings are consumed as they are: `_expand_refs_walk`, the only
    # route here, expands the references inside them first. The template
    # `body` is instantiated by pure structural substitution and is NOT
    # re-scanned (esm-spec §9.6.3 rule 2: a replacement body is not
    # re-matched).
    resolved = Dict{String, Any}()
    for (k, v) in pairs(bindings_raw)
        resolved[string(k)] = v
    end
    return _substitute(_raw_get(decl, "body"), resolved)
end

"""
    _validate_apply_ref(node, templates, scope)

Call-site check for a SURVIVING (non-expanded) `apply_expression_template`
reference (esm-spec §9.6.9): the referenced `name` must resolve to an in-scope
MATCH-LESS template and `bindings` must cover its `params` exactly. Same
diagnostics as `_expand_apply` (`apply_expression_template_unknown_template`,
`apply_expression_template_bindings_mismatch`), but WITHOUT expanding — the
reference is preserved (§9.6.4 rule 1).
"""
function _validate_apply_ref(node, templates::AbstractDict, scope::String)
    _resolve_apply_site(node, templates, scope; reject_match_rule = true)
    return
end

"""
    _check_surviving_refs(node, templates, scope)

Walk `node` and run [`_validate_apply_ref`](@ref) on every surviving
`apply_expression_template` reference it carries (esm-spec §9.6.9 call-site
checks). Descends into references' `bindings` too — a binding value MAY itself
be a surviving reference.
"""
function _check_surviving_refs(node, templates::AbstractDict, scope::String)
    _visit_json(node) do _, n
        _is_apply_node(n) && _validate_apply_ref(n, templates, scope)
        return true
    end
    return
end

# ---------------------------------------------------------------------------
# Eager-expansion carve-out: the rewrite-target op tier T (esm-spec §9.6.4
# rule 3 / RFC out-of-line-expression-templates §7.2)
# ---------------------------------------------------------------------------

"""
The rewrite-target ops explicitly named by §4.2 as the open rewrite-target
tier plus the two load-eliminated forms — the members of **T** that carry a
recognized op name. Any op that is NOT in the evaluable-core registry
(`op_registry.jl`) is ALSO in T (an open-namespace custom op no evaluator
implements); `apply_expression_template` itself is excluded — nested
references are handled through the §9.7.3 reference DAG, not by op membership.
"""
const _REWRITE_TARGET_OPS =
    Set{String}(
    [
        "D", "integral", "enum",
    ]
)

"""
    _op_in_T(op) -> Bool

True iff op string `op` is a member of the rewrite-target tier **T**
(esm-spec §9.6.4 rule 3): one of the named rewrite-target ops, or an op with
no evaluable-core registry entry (an open-namespace custom op). The template
reference op itself is never in T.
"""
function _op_in_T(op::AbstractString)::Bool
    s = String(op)
    s == APPLY_EXPRESSION_TEMPLATE_OP && return false
    s in _REWRITE_TARGET_OPS && return true
    return _op_spec(s) === nothing
end

"""
    _direct_op_hit(node, pred) -> Bool

True iff `node` contains, ANYWHERE within it (descending through every field,
including the `bindings` of nested `apply_expression_template` nodes), an
object whose `op` satisfies `pred(op::String)`. Does NOT follow references to
other templates — that transitive step is [`_transitive_op_flags`](@ref).
Identity-`seen` so a structurally-shared subtree is visited once.
"""
function _direct_op_hit(node, pred)::Bool
    return _visit_json(node) do _, n
        _is_object(n) || return true
        op = _raw_get(n, "op")
        return (op !== nothing && pred(string(op))) ? _JSON_STOP : true
    end
end

"""
    _direct_T_op(node) -> Bool

[`_direct_op_hit`](@ref) with the rewrite-target tier **T** predicate
(`_op_in_T`) — the direct half of the §9.6.4 rule-3 eagerness test.
"""
_direct_T_op(node) = _direct_op_hit(node, _op_in_T)

"""
    _transitive_op_flags(templates, pred; graph = _template_graph(templates)) -> Dict{String,Bool}

The one transitive op flag (the library-edge enum check): a template is flagged iff its body
contains an op satisfying `pred` anywhere (including inside nested references'
`bindings`), or it references, transitively, a flagged template
([`_flagged`](@ref), exact on a graph with cycles). A caller that already
holds the reference graph of `templates` passes it as `graph`.
"""
function _transitive_op_flags(
        templates::AbstractDict, pred; graph::_TemplateGraph = _template_graph(templates)
    )::Dict{String, Bool}
    return _flagged(graph) do name
        body = _raw_get(templates[name], "body")
        body !== nothing && _direct_op_hit(body, pred)
    end
end

"""
    _expand_refs_walk(node, named, scope, expand_pred, memo) -> node

The ONE memoized, sharing-preserving reference-expansion walk behind
[`_expand_all`](@ref) and the library-edge `enum` expansion. Innermost-first: an
`apply_expression_template` node's `bindings` are rewritten before the node
itself is considered; a node for which `expand_pred(node)` holds is expanded
by pure substitution (`_expand_apply`) and its instantiated body re-walked;
any other reference is returned intact. Unchanged subtrees are returned by
identity and the memo preserves DAG sharing.
"""
function _expand_refs_walk(
        node, named::AbstractDict, scope::String,
        expand_pred, memo::IdDict{Any, Any}
    )
    return _rewrite_json(node; memo = memo, leaves = false) do rw, n
        _is_apply_node(n) || return _JSON_DESCEND
        # Innermost-first: rewrite references inside the bindings first.
        b = _raw_get(n, "bindings")
        newnode = n
        if b !== nothing && _is_object(b)
            nb = _rewrite_json_children(rw, b)
            if nb !== b
                newnode = OrderedDict{String, Any}(
                    string(k) => (string(k) == "bindings" ? nb : v) for (k, v) in pairs(n)
                )
            end
        end
        expand_pred(newnode) || return newnode
        _note_expansion!()
        res = _rewrite_json_node(rw, _expand_apply(newnode, named, scope))
        # While marking (a mount's leaf, expanded at load), the root of the
        # expansion records that it came from an application (esm-spec
        # §9.6.11), as `_expand_expr_refs` does on typed trees.
        if _marking_template_origins() && _is_object(res)
            marked = OrderedDict{String, Any}(string(k) => v for (k, v) in pairs(res))
            marked[_TEMPLATE_ORIGIN_WIRE_KEY] = string(_raw_get(newnode, "name"))
            res = marked
        end
        return res
    end
end

# ---------------------------------------------------------------------------
# Full expansion — `Expand` (esm-spec §9.6.4 rule 2)
# ---------------------------------------------------------------------------

"""
    _expand_all(node, named, scope) -> node

Fully expand EVERY `apply_expression_template` node in `node` by pure
substitution to a fixpoint (innermost-first: bindings are expanded before the
body is instantiated, and the instantiated body is re-expanded). This is the
per-registry kernel of the public [`Expand`](@ref) function (esm-spec §9.6.4
rule 2). Deterministic and sharing-preserving.
"""
_expand_all(
    node, named::AbstractDict, scope::String,
    memo::IdDict{Any, Any} = IdDict{Any, Any}()
) =
    _expand_refs_walk(node, named, scope, _ -> true, memo)

# ---------------------------------------------------------------------------
# Structural pattern matching (auto-applied `match` rewrite rules, esm-spec §9.6)
# ---------------------------------------------------------------------------

# Structural equality over the normalized JSON view (Dict / Vector / scalar /
# String). Used to enforce that a metavariable bound twice in the same pattern
# binds to identical sub-trees.
function _json_equal(a, b)::Bool
    # Pointer-identical nodes are structurally equal by definition — and with
    # structural sharing (see `_substitute`) this fast path is what keeps a
    # twice-bound metavariable check linear on a shared DAG.
    a === b && !(a isa Number) && return true
    if a isa Bool || b isa Bool
        return (a isa Bool) && (b isa Bool) && a == b
    elseif a isa Number
        return (b isa Number) && a == b
    elseif a isa AbstractString
        return (b isa AbstractString) && string(a) == string(b)
    elseif _is_array(a)
        _is_array(b) || return false
        length(a) == length(b) || return false
        for (x, y) in zip(a, b)
            _json_equal(x, y) || return false
        end
        return true
    elseif _is_object(a)
        _is_object(b) || return false
        ka = Set(string(k) for (k, _) in pairs(a))
        kb = Set(string(k) for (k, _) in pairs(b))
        ka == kb || return false
        for k in ka
            _json_equal(_raw_get(a, k), _raw_get(b, k)) || return false
        end
        return true
    else
        return a === b || a == b
    end
end

"""
    _match_pattern(pattern, node, params, bindings) -> Bool

Structurally match `pattern` (an Expression with the declared `params` as
wildcards) against `node`, accumulating metavariable bindings in `bindings`.
A param string in an operand / `args` position binds to the matched sub-AST; a
param string in a scalar field (`dim`, `side`, …) binds to the matched literal
(esm-spec §9.6) — the same rule, since a bound param simply takes whatever the
corresponding node value is. Non-param strings, numbers, and booleans must
match literally; arrays match elementwise (same length); objects match when
every pattern key is present on `node` and matches (extra `node` keys are
allowed, so a pattern constrains only the fields it names).

`bound` is the loop symbols in scope at `node`, and `nothing` where `node` is no
operand (a scalar field, a `ranges` entry). `not_read` records the metavariables
captured where no variable is read, as a loop index or outside an operand.
"""
function _match_pattern(
        pattern, node, params::Set{String}, bindings::Dict{String, Any},
        bv::Union{Nothing, _BodyView} = nothing,
        bound::Union{Nothing, Set{String}} = _NO_LOOPS, not_read::Set{String} = Set{String}()
    )::Bool
    # Inside a template body (esm-spec §9.6.4 rules 3 and 4) a parameter is a
    # leaf: a metavariable captures it whole, and any other pattern node sees
    # it only as the literal its instance binds in a structural position (and
    # never matches an operand-position parameter).
    if bv !== nothing && node isa AbstractString && String(node) in bv.params &&
            !(pattern isa AbstractString && String(pattern) in params)
        lit = get(bv.lit, String(node), _NO_LIT)
        lit === _NO_LIT && return false
        return _match_pattern(pattern, lit, params, bindings, nothing, bound, not_read)
    end
    if pattern isa Bool
        return (node isa Bool) && node == pattern
    elseif pattern isa AbstractString
        s = string(pattern)
        if s in params
            read = bound !== nothing && !(node isa AbstractString && String(node) in bound)
            read || push!(not_read, s)
            if haskey(bindings, s)
                return _json_equal(bindings[s], node)
            end
            bindings[s] = node
            return true
        end
        return (node isa AbstractString) && string(node) == s
    elseif pattern isa Number
        return (node isa Number) && !(node isa Bool) && node == pattern
    elseif _is_array(pattern)
        _is_array(node) || return false
        length(pattern) == length(node) || return false
        for (pp, nn) in zip(pattern, node)
            _match_pattern(pp, nn, params, bindings, bv, bound, not_read) || return false
        end
        return true
    elseif _is_object(pattern)
        _is_object(node) || return false
        inner = bound === nothing ? nothing : _names_bound_in(node, bound, bv)
        for (k, pv) in pairs(pattern)
            ks = string(k)
            nv = _raw_get(node, ks)
            (nv === nothing && !_raw_haskey(node, ks)) && return false
            at = _is_operand_field(node, ks) ? inner : nothing
            _match_pattern(pv, nv, params, bindings, bv, at, not_read) || return false
        end
        return true
    else
        # nothing / null literal in the pattern.
        return pattern === node
    end
end

# ---------------------------------------------------------------------------
# Static match-scoping constraints (`where`, esm-spec §9.6.1;
# docs/content/rfcs/match-pattern-scoping-constraints.md)
# ---------------------------------------------------------------------------

# No loop symbol in scope. Never mutated.
const _NO_LOOPS = Set{String}()

"""
    _names_bound_in(node, bound, bv) -> Set{String}

`bound` with the loop symbols the object `node` binds for its children (esm-spec
§4.3, "Shadowing"). A `ranges` key is no substitution site (§9.6.1), so in the
body `bv` views one spelled as a parameter does not bind that parameter.
"""
function _names_bound_in(node, bound::Set{String}, bv::Union{Nothing, _BodyView})::Set{String}
    names = String[]
    output_idx = _raw_get(node, "output_idx")
    _is_array(output_idx) && append!(names, (String(s) for s in output_idx if s isa AbstractString))
    ranges = _raw_get(node, "ranges")
    if _is_object(ranges)
        is_param(k) = bv !== nothing && k in bv.params
        append!(names, (k for k in _key_names(ranges) if !is_param(k)))
    end
    var = _raw_get(node, "var")
    var isa AbstractString && _raw_get(node, "op") == "integral" && push!(names, String(var))
    return isempty(names) ? bound : union(bound, names)
end

"""
    _loop_symbols_in_scope(tree, bv) -> IdDict{Any, Set{String}}

The loop symbols in scope at each object of `tree` that is below a binder. A
`faq` on the left-hand side of an equation binds its symbols over the right-hand
side too (esm-spec §4.3). A document tree holds each object once.
"""
function _loop_symbols_in_scope(tree, bv::Union{Nothing, _BodyView})
    scopes = IdDict{Any, Set{String}}()
    _visit_in_loops(tree, bv) do n, bound
        isempty(bound) || (scopes[n] = bound)
    end
    return scopes
end

# Call `f(n, bound)` on each object `n` of `tree`, `bound` being the loop symbols
# in scope there.
function _visit_in_loops(f, tree, bv::Union{Nothing, _BodyView})
    function walk(x, bound)
        if _is_array(x)
            _may_hold_object(x) && _each(v -> walk(v, bound), x)
        elseif _is_object(x)
            f(x, bound)
            inner = _names_bound_in(x, bound, bv)
            lhs = _raw_get(x, "lhs")
            for (k, v) in pairs(x)
                framed = string(k) == "rhs" && _is_object(lhs)
                walk(v, framed ? _names_bound_in(lhs, inner, bv) : inner)
            end
        end
        return nothing
    end
    walk(tree, _NO_LOOPS)
    return
end

"""
    _component_shape_env(comp) -> Dict{String,Vector{String}}

The static shape environment of one component: every declared variable name
mapped to its declared `shape` (ordered index-set names). This is the ONLY
information a `where` constraint may consult (esm-spec §9.6.1) — declared
shapes at lowering time, never runtime values — so constraint evaluation is
fully static and the §9.6.3 determinism contract is untouched. Variables with
no `shape` (scalars) are absent from the environment, as are species /
parameters of reaction systems (which carry no `shape` field): a
shape-constrained rule can only fire on a declared, shaped model variable.
"""
function _component_shape_env(comp)::Dict{String, Vector{String}}
    env = Dict{String, Vector{String}}()
    # `_var` has the shape its declaration gives it (esm-spec §6.4).
    declared = _raw_get(_raw_get(comp, "placeholder"), "shape")
    _is_array(declared) && (env[PLACEHOLDER_VAR] = String[string(s) for s in declared])
    vars = _raw_get(comp, "variables")
    (vars !== nothing && _is_object(vars)) || return env
    for (vn, vd) in pairs(vars)
        _is_object(vd) || continue
        shp = _raw_get(vd, "shape")
        (shp !== nothing && _is_array(shp)) || continue
        all(s -> s isa AbstractString, shp) || continue
        env[string(vn)] = String[string(s) for s in shp]
    end
    return env
end

const _EMPTY_SHAPE_ENV = Dict{String, Vector{String}}()

"""
    _where_satisfied(where_c, bindings, shape_env) -> Bool

Evaluate a registered `where` constraint map (param → required shape) against
the bindings produced by a successful structural match (esm-spec §9.6.1). A
constraint on param `p` holds iff `bindings[p]` is a BARE variable-reference
string naming an entry of `shape_env` whose declared shape equals the required
list exactly (same names, same order). Everything else — a compound sub-AST, a
numeric literal, a scalar-field-bound literal, a scoped (`System.var`)
reference, an undeclared name, a scalar variable, or a param that never bound
— fails the constraint, and so does a param of `not_read`, those
[`_match_pattern`](@ref) captured where no variable is read. The judgment is
deliberately syntactic and conservative: no shape inference over compound
expressions, so eligibility depends only on declarations and is byte-identical
across bindings.
"""
function _where_satisfied(
        where_c, bindings::Dict{String, Any},
        shape_env::Dict{String, Vector{String}},
        bv::Union{Nothing, _BodyView}, not_read::Set{String}
    )::Bool
    where_c === nothing && return true
    for (p, req) in where_c
        b = get(bindings, p, nothing)
        (b isa AbstractString && !(p in not_read)) || return false
        # A template-body parameter satisfies it iff its instance binds a bare
        # variable of exactly that declared shape (esm-spec §9.6.4 rule 3).
        if bv !== nothing && String(b) in bv.params
            get(bv.kinds, String(b), nothing) == _shape_entry(req) || return false
            continue
        end
        shp = get(shape_env, string(b), nothing)
        shp === nothing && return false
        shp == req || return false
    end
    return true
end

"""
    _registered_where(decl, iset_names, scope, tname) -> Union{Nothing,Dict}

Normalize a template's `where` block into the registered constraint map
(param → `Vector{String}` required shape), checking every referenced
index-set name against the CONSUMING document's merged `index_sets` registry
(`iset_names`). An unknown name is `template_constraint_unknown_index_set`
(esm-spec §9.6.6) — raised here, at rule registration in the consuming
component, not when a library file is loaded standalone: constraints name
index sets as spelled in the consuming document's registry (post-§9.7.5
merge, composing with import-edge index-set renaming).
"""
function _registered_where(
        decl, iset_names::Set{String}, scope::String,
        tname::String
    )
    whr = _raw_get(decl, "where")
    whr === nothing && return nothing
    out = Dict{String, Vector{String}}()
    for (p, cobj) in pairs(whr)
        shp = _raw_get(cobj, "shape")
        req = String[string(s) for s in shp]
        for s in req
            s in iset_names || throw(
                ExpressionTemplateError(
                    ERROR_CODES.OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET,
                    "$scope.expression_templates.$tname: where.$(string(p)).shape " *
                        "names index set '$s', which the consuming document's " *
                        "index_sets registry does not declare (esm-spec §9.6.1/§9.6.6)"
                )
            )
        end
        out[string(p)] = req
    end
    return out
end

"""
Maximum number of productive rewrite passes before a file is rejected as
non-converging (esm-spec §9.6.3, diagnostic `rewrite_rule_nonterminating`).
Pinned identically across all bindings so the accept/reject decision — and the
resulting fixpoint — is byte-identical everywhere.
"""
const MAX_REWRITE_PASSES = 64

"""
    _rule_priority(decl) -> Int

The `priority` of a `match` rule (esm-spec §9.6.3): higher fires first, ties
break by declaration order. Absent ⇒ `0`. The schema constrains `priority` to an
integer; any numeric encoding is coerced defensively.
"""
function _rule_priority(decl)::Int
    p = _raw_get(decl, "priority")
    p === nothing && return 0
    p isa Bool && return 0
    p isa Integer && return Int(p)
    p isa Number && return round(Int, p)
    return 0
end

"""
    _RewriteRule

One registered auto-applied `match` rewrite rule (esm-spec §9.6.3), as consumed
by [`_rewrite_pass`](@ref). `priority` and `decl_index` (1-based position in the
registry, its declaration order unless an owner's block records another) carry the
deterministic selection order ([`_selection_key`](@ref)). `where_clause` is the
normalized static constraint map produced by [`_registered_where`](@ref) (`nothing` when the
rule is unconstrained). `param_list` is `params` in declared order: the keys
of the reference a firing writes (esm-spec §9.6.3 constraint 7).
"""
struct _RewriteRule
    name::String
    pattern::Any
    params::Set{String}
    param_list::Vector{String}
    body::Any
    priority::Int
    decl_index::Int
    where_clause::Union{Nothing, Dict{String, Vector{String}}}
    # esm 2.4.0 (esm-spec §9.6.3 constraint 2, §9.6.12): a match-less
    # definition is eligible at a CALL of the defined operator it defines —
    # `pattern` is `{op: defines, args: params}` and the node must carry no
    # field besides `op` and `args` (`exact`).
    exact::Bool
end

# The §9.6.3 selection key of `r`, a definition owned at the path `owner` below
# the component: highest `priority`, then the nearest owner (of those around one
# site, the longest path), then a definition carrying a `where` before one
# without (esm 2.4.0), then declaration order: its `place` in the owner's block.
_selection_key(r::_RewriteRule, owner::String, place::Int) =
    (-r.priority, -length(owner), r.where_clause === nothing ? 1 : 0, place)

"""
    _is_core_op(op) -> Bool

True iff `op` names a core operator (esm-spec §4.2: the closed, evaluable set
every binding's evaluator implements). Every other `op` names a defined
operator (§9.6.12).
"""
_is_core_op(op::AbstractString) = _op_spec(String(op)) !== nothing

# The root `op` of a definition's `match`, or `nothing`.
function _match_root_op(decl)
    m = _raw_get(decl, "match")
    (m !== nothing && _is_object(m)) || return nothing
    op = _raw_get(m, "op")
    return op isa AbstractString ? String(op) : nothing
end

"""
    _definition_defines(name, decl) -> String

The defined operator an `operators` entry is a definition of (esm-spec §9.6.1
`defines`): its written `defines`; else the root `op` of its `match` when that
is not a core op; else its key.
"""
function _definition_defines(name::AbstractString, decl)::String
    d = _raw_get(decl, "defines")
    d isa AbstractString && return String(d)
    r = _match_root_op(decl)
    (r !== nothing && !_is_core_op(r)) && return r
    return String(name)
end

"""
    _check_defines_not_core(name, decl, scope)

esm-spec §9.6.12 "Core names are reserved": a definition whose `defines`,
written or inferred, is a core operator's name is `operator_defines_core_op`.
A rule whose `match` is rooted at a core op defines no callable name, so its
`defines` is provenance only and is not checked.
"""
_is_reference_only(decl) = _raw_get(decl, "reference_only") === true

function _check_defines_not_core(name::AbstractString, decl, scope::AbstractString)
    # A `reference_only` definition is reached by no call (esm-spec §9.6.1).
    _is_reference_only(decl) && return nothing
    r = _match_root_op(decl)
    (r !== nothing && _is_core_op(r)) && return nothing
    d = _definition_defines(name, decl)
    _is_core_op(d) && throw(
        ExpressionTemplateError(
            ERROR_CODES.OPERATOR_DEFINES_CORE_OP,
            "$scope.operators.$name: defines the core operator '$d'; a definition " *
                "may not define a core operator's name (esm-spec §9.6.12, " *
                "\"Core names are reserved\")"
        )
    )
    return nothing
end

# Whether `n` is a call shape a match-less definition can bind: an `op` and
# `args`, no other field (esm-spec §9.6.3 constraint 2).
function _only_op_args(n)::Bool
    for (k, _) in pairs(n)
        ks = string(k)
        (ks == "op" || ks == "args") || return false
    end
    return true
end

"""
    _Site

Where an expression stands, as two paths below the top-level component: the
subsystem whose `declarations` a `where` reads, and the innermost owner of the
`definitions` in scope.
"""
struct _Site
    declarations::String
    definitions::String
end

# The definitions in scope at one owner path, in §9.6.3 selection order: the
# `match` rules; for each operator with callable definitions, those and the rules
# in one list; and the operand counts of each defined operator.
struct _Definitions
    rules::Vector{_RewriteRule}
    by_operator::Dict{String, Vector{_RewriteRule}}
    arities::Dict{String, Set{Int}}
end

# Per entry of a merged registry, the paths of its owners below the component
# ("" for the component itself), each with the entry's place in that owner's
# block, its declaration order there.
const _DefinitionOwners = Dict{String, Dict{String, Int}}

"""
    _Lowering

One component's rewrite state (esm-spec §9.6.3, §9.6.4 rule 3): `named` — every
template declaration keyed by name (the registry references resolve against;
rule 3 adds its variants here); `definitions` — the rules and callable
definitions, with the paths of the subsystems that own them; `shape_envs` — the
static shape environment ([`_component_shape_env`](@ref)) of the component and of
each of its subsystems, for `where` constraints; `enums` — the document's `enums`
block, for the per-instance `enum` lowering of rule 3; `depth` — the rewrite
depth of each reference a firing wrote (the pass that wrote it; a reference the
author wrote has depth 0 and no entry). This is also everything needed to rewrite
a coupling `variable_map` transform against the RECEIVING component (esm-spec
§10.4).
"""
struct _Lowering
    named::Dict{String, Any}
    # Every rule and callable definition, in declaration order. A match-less one
    # (`exact`) is called by the defined operator it defines (esm 2.4.0).
    definitions::Vector{_RewriteRule}
    # Operand counts, each `(operator, count, registry entry)` (esm-spec §9.6.12
    # "Arity").
    arities::Vector{Tuple{String, Int, String}}
    # The owners of each registry entry, when a subsystem's block was merged into
    # the registry (`_hoist_mounted_templates!`). An entry resolves a call, fires
    # as a `match` rule, and counts for an arity, only at a site within one of its
    # owners (esm-spec §9.6.3 constraint 4); one with no record is the component's
    # own.
    owners::_DefinitionOwners
    # The owner paths a mount left. That component's own file has applied its
    # definitions already (esm-spec §4.7).
    mounted::Set{String}
    # Where the expression being rewritten stands.
    site::Base.RefValue{_Site}
    # The definitions in scope at each owner path, filled on demand.
    scopes::Dict{String, _Definitions}
    shape_envs::Dict{String, Dict{String, Vector{String}}}
    # Does any definition carry a `where`? Without one, shapes do not matter.
    constrained::Bool
    # The names the component and each of its subsystems declare, by path.
    declared::Dict{String, Set{String}}
    # The variables whose bare name is the body of a definition.
    leaf_bodies::Set{String}
    enums::Any
    scope::String
    depth::IdDict{Any, Int}
end

# Is the subsystem path `site` at or below the owner path `owner`?
_path_within(site::String, owner::String) =
    isempty(owner) || site == owner || startswith(site, owner * ".")

# The innermost of `paths` around `site`, or `nothing`.
function _innermost(paths, site::String)
    around = filter(p -> _path_within(site, p), collect(String, paths))
    return isempty(around) ? nothing : argmax(length, around)
end

# The owner paths of the registry entry `name`.
_owners(L::_Lowering, name::String) = haskey(L.owners, name) ? collect(keys(L.owners[name])) : [""]

# The site of an expression in the subsystem at `path` ("" for the component's own).
_site(L::_Lowering, path::String) = _Site(L.constrained ? path : "", _innermost_owner(L, path))
_innermost_owner(L::_Lowering, path::String) =
    something(_innermost(Iterators.flatten(keys.(values(L.owners))), path), "")

"""
    _body_site(L, name) -> (site, owner)

Where the body of the registry entry `name` is rewritten when it is used at
`L`'s site, and the path of the entry's owner. It is this site (esm-spec §9.6.4
rule 3), except that the definitions of a mounted component between here and the
owner do not apply: they had their turn in that component's own file. An entry
only a subsystem below owns is read there.
"""
function _body_site(L::_Lowering, name::String)
    site = L.site[]
    owners = _owners(L, name)
    owner = _innermost(owners, site.definitions)
    if owner === nothing
        below = minimum(owners)
        return _site(L, below), below
    end
    crossed = filter(m -> _path_within(site.definitions, m) && !_path_within(owner, m), L.mounted)
    isempty(crossed) && return site, owner
    outermost = argmin(length, crossed)
    around = _innermost_owner(L, join(split(outermost, '.')[1:(end - 1)], '.'))
    return _Site(site.declarations, around), owner
end

# The definitions in scope at `L`'s site, each list in §9.6.3 selection order.
function _definitions_in_scope(L::_Lowering)
    path = L.site[].definitions
    return get!(L.scopes, path) do
        owner_of(name) = _innermost(_owners(L, name), path)
        place(d, owner) = haskey(L.owners, d.name) ? L.owners[d.name][owner] : d.decl_index
        visible = [
            (_selection_key(d, o, place(d, o)), d)
                for d in L.definitions for o in (owner_of(d.name),) if o !== nothing
        ]
        sort!(visible, by = first)
        arities = Dict{String, Set{Int}}()
        for (op, count, name) in L.arities
            owner_of(name) === nothing || push!(get!(arities, op, Set{Int}()), count)
        end
        ordered = _RewriteRule[last(v) for v in visible]
        called(d) = string(_raw_get(d.pattern, "op"))
        by_operator = Dict(
            op => filter(d -> !d.exact || called(d) == op, ordered)
                for op in unique(called(d) for d in ordered if d.exact)
        )
        _Definitions(filter(d -> !d.exact, ordered), by_operator, arities)
    end
end

# `_loop_symbols_in_scope`, or no scopes where nothing reads them: no definition
# carries a `where`, and `leaf_bodies` is empty.
_loop_scopes(L::_Lowering, tree, bv::Union{Nothing, _BodyView}) =
    L.constrained || !isempty(L.leaf_bodies) ? _loop_symbols_in_scope(tree, bv) :
    IdDict{Any, Set{String}}()

# The declarations a `where` reads at `L`'s site (esm-spec §9.6.1).
_where_shapes(L::_Lowering) = get(L.shape_envs, L.site[].declarations, _EMPTY_SHAPE_ENV)

# `f()` with `L` at `site`, its previous site restored after.
function _at_site(f, L::_Lowering, site::_Site)
    previous = L.site[]
    L.site[] = site
    out = f()
    L.site[] = previous
    return out
end
_at_site(f, L::_Lowering, path::String) = _at_site(f, L, _site(L, path))

"""
    _rule_reference(rule, captured, keep_leaf) -> node

What a firing of `rule` writes in place of the matched node (esm-spec §9.6.3
constraint 7): a reference to the rule bound to what the match captured, a
parameter the match never bound being bound to its own name. A rule whose body
is a single leaf writes the leaf (for one of its parameters, what that
parameter bound): there is no body to share. `keep_leaf` writes the reference all
the same, for the check of captured names ([`_check_called_bodies`](@ref)).
"""
function _rule_reference(rule::_RewriteRule, captured::Dict{String, Any}, keep_leaf::Bool)
    body = rule.body
    if !keep_leaf && !_is_object(body) && !_is_array(body)
        body isa AbstractString && String(body) in rule.params &&
            return get(captured, String(body), String(body))
        return body
    end
    b = OrderedDict{String, Any}()
    for p in rule.param_list
        b[p] = get(captured, p, p)
    end
    return OrderedDict{String, Any}(
        "op" => APPLY_EXPRESSION_TEMPLATE_OP, "args" => Any[],
        "name" => rule.name, "bindings" => b
    )
end

# Is the body of `rule` just the name of a variable, while a loop around the
# fired node may bind that name (`bound`, where the body `bv` views may give a
# loop its name by a parameter)?
_captures_leaf_body(L::_Lowering, rule::_RewriteRule, bv, bound) =
    rule.body in L.leaf_bodies && !(rule.body in rule.params) &&
    any(s -> s == rule.body || (bv !== nothing && s in bv.params), bound)

"""
    _rewrite_pass(node, L, pass, last, scopes, bv) -> (new_node, changed)

One pre-order (outermost-first) rewrite pass over `node` (esm-spec §9.6.3), a
sharing-preserving [`_rewrite_json`](@ref) walk. At each object node the first
definition in scope, in selection order ([`_selection_key`](@ref)), whose pattern
matches the node AND whose `where` constraints hold
fires; constraint filtering is part of match eligibility (§9.6.3 constraint 2).
A firing writes a reference to the rule ([`_rule_reference`](@ref), constraint
7), recorded in `L.depth` at depth `pass`, and the walk does not descend into
it during this pass. At a reference — authored or written — no pattern
matches (§9.6.4 rule 4), but the walk descends into the values of its
`bindings`, which are expressions of the call site. `bv` is the template-body
view when `node` is a template body being rewritten for one instance (§9.6.4
rule 3), `nothing` at a component's expression positions. `last` records the
name of the last rule that fired, for the non-convergence diagnostic. `scopes`
holds the loop symbols in scope at each object of `node`.
"""
function _rewrite_pass(
        node, L::_Lowering, pass::Int, last::Ref{String},
        scopes::IdDict{Any, Set{String}}, bv::Union{Nothing, _BodyView} = nothing
    )
    changed = Ref(false)
    # One rewrite per unique node: the rewrite of a node is a function of the
    # node alone, so a subtree shared under many parents is rewritten once.
    out = _rewrite_json(node; leaves = false) do rw, n
        op = _raw_get(n, "op")
        op_str = op === nothing ? "" : string(op)
        if op_str == APPLY_EXPRESSION_TEMPLATE_OP
            b = _raw_get(n, "bindings")
            (b === nothing || !_is_object(b)) && return n
            nb = _rewrite_json_children(rw, b)
            nb === b && return n
            nn = OrderedDict{String, Any}(
                string(k) => (string(k) == "bindings" ? nb : v) for (k, v) in pairs(n)
            )
            d = get(L.depth, n, nothing)
            d === nothing || (L.depth[nn] = d)
            return nn
        end
        bound = get(scopes, n, _NO_LOOPS)
        win, wb = _select_definition(L, n, op_str, bv, bound)
        if win !== nothing
            last[] = win.name
            changed[] = true
            r = _rule_reference(win, wb, _captures_leaf_body(L, win, bv, bound))
            _is_apply_node(r) && (L.depth[r] = pass)
            return r
        end
        return _JSON_DESCEND
    end
    return (out, changed[])
end

"""
    _check_call_arity(node, L, scope)

esm-spec §9.6.12 "Arity": a call of a defined operator `N` that survives the
fixpoint, when definitions of `N` are in scope and none takes the call's
operand count, is `operator_arity_mismatch` at load. A name with no definition
in scope is a placeholder, whatever its arity.
"""
function _check_call_arity(node, L::_Lowering, scope::AbstractString)
    arities = _definitions_in_scope(L).arities
    isempty(arities) && return nothing
    _visit_json(node) do _, n
        _is_object(n) || return true
        op = _raw_get(n, "op")
        op isa AbstractString || return true
        counts = get(arities, String(op), nothing)
        counts === nothing && return true
        _is_core_op(op) && return true
        args = _raw_get(n, "args")
        k = (args === nothing || !_is_array(args)) ? 0 : length(args)
        k in counts && return true
        throw(
            ExpressionTemplateError(
                ERROR_CODES.OPERATOR_ARITY_MISMATCH,
                "$scope: a call of the defined operator '$op' carries $k operand(s), but " *
                    "its definitions in scope take $(join(sort!(collect(counts)), ", ")) " *
                    "(esm-spec §9.6.12)"
            )
        )
    end
    return nothing
end

"""
    _explain_unresolved_call(call, registry, shape_env) -> String

The `unlowered_operator` explanation of esm-spec §9.6.6 for an unresolved call
`call` (raw JSON) of a defined operator: every definition of it in `registry`
(name => raw entry) with the reason it was not eligible there — its `match`
did not match, its `where` failed (naming the constraint), or its arity or
call shape differed. Empty registry entries for the operator: a placeholder.
"""
function _explain_unresolved_call(call, registry, shape_env = _EMPTY_SHAPE_ENV)::String
    op = _raw_get(call, "op")
    op isa AbstractString || return ""
    args = _raw_get(call, "args")
    k = (args === nothing || !_is_array(args)) ? 0 : length(args)
    lines = String[]
    registry === nothing && return "no definition of '$op' is in scope (a placeholder); definitions no reference reached were removed by emit and flatten and are not listed"
    for name in _str_keys(registry)
        decl = registry[name]
        _is_object(decl) || continue
        td = _TemplateDecl(decl)
        m = td.match
        rop = _match_root_op(decl)
        if m !== nothing
            rop == op || continue
            b = Dict{String, Any}()
            if !_match_pattern(m, call, Set{String}(td.params), b)
                push!(lines, "'$name': its match does not match the call")
                continue
            end
            whr = _raw_get(decl, "where")
            push!(lines, "'$name': its where constraint " * _where_reason(whr, b, shape_env))
        else
            _definition_defines(name, decl) == op || continue
            if _is_reference_only(decl)
                push!(lines, "'$name': reference-only, reached by explicit references, never by a call")
            elseif length(td.params) != k
                push!(lines, "'$name': takes $(length(td.params)) operand(s), the call carries $k")
            elseif !_only_op_args(call)
                extra = sort!([string(x) for (x, _) in pairs(call) if !(string(x) in ("op", "args"))])
                push!(lines, "'$name': has no match, so it binds operands only, and the call carries $(join(extra, ", "))")
            else
                b = Dict{String, Any}()
                for i in 1:k
                    b[td.params[i]] = args[i]
                end
                push!(lines, "'$name': its where constraint " * _where_reason(_raw_get(decl, "where"), b, shape_env))
            end
        end
    end
    # esm-spec §9.6.12: emit and flatten keep only the definitions a reference
    # reaches, so an unreferenced definition is no longer here to list.
    note = "; definitions no reference reached were removed by emit and flatten and are not listed"
    isempty(lines) && return "no definition of '$op' is in scope (a placeholder)" * note
    return "definitions of '$op' in scope: " * join(lines, "; ") * note
end

# A shape list as a message writes it: `[edges, cells]`.
_shape_text(shp) = "[" * join((string(s) for s in shp), ", ") * "]"

# Why a `where` block excluded a definition whose pattern matched: its first
# constraint that fails, naming the operand's declared shape (esm-spec §9.6.6).
function _where_reason(whr, b::Dict{String, Any}, shape_env)::String
    whr === nothing && return "holds (the definition was not selected)"
    for (p, c) in pairs(whr)
        want = _raw_get(c, "shape")
        want_v = want isa AbstractVector ? String[string(s) for s in want] : nothing
        got = get(b, string(p), nothing)
        shp = got isa AbstractString ? get(shape_env, String(got), nothing) : nothing
        shp !== nothing && shp == want_v && continue
        want_s = want isa AbstractVector ? _shape_text(want) : string(want)
        return "$(p).shape = $(want_s) fails: the operand bound to $p " *
            (got isa AbstractString ? "('$got') has declared shape $(shp === nothing ? "none" : _shape_text(shp))" : "is not a bare variable")
    end
    return "holds (the definition was not selected)"
end

"""
    _select_definition(L, n, op, bv, bound) -> (rule, bindings) or (nothing, nothing)

The definition that resolves node `n` (esm-spec §9.6.3 constraint 2, §9.6.12):
among the `match` rules whose pattern matches and the match-less definitions of
the defined operator `op` that take `n`'s operands, those whose `where` holds,
the first in [`_selection_key`](@ref) order. `bound` is the loop symbols in scope
at `n`.
"""
function _select_definition(L::_Lowering, n, op::String, bv::Union{Nothing, _BodyView}, bound::Set{String})
    scope = _definitions_in_scope(L)
    calls = get(scope.by_operator, op, nothing)
    for rule in (calls !== nothing && _only_op_args(n) ? calls : scope.rules)
        b, not_read = Dict{String, Any}(), Set{String}()
        if _match_pattern(rule.pattern, n, rule.params, b, bv, bound, not_read) &&
                _where_satisfied(rule.where_clause, b, _where_shapes(L), bv, not_read)
            return (rule, b)
        end
    end
    return (nothing, nothing)
end

"""
    _rewrite_to_fixpoint(node, L, scope; bv = nothing) -> (rewritten node, productive passes)

Drive [`_rewrite_pass`](@ref) to a fixpoint (esm-spec §9.6.3): repeat pre-order
passes until a pass performs zero rewrites. A rewrite made in pass `p` has
depth `p`; one whose depth would exceed `MAX_REWRITE_PASSES` rejects the file
with `rewrite_rule_nonterminating` (§9.6.4 rule 3, "Rewrite depth"). This bound
— not a static check — is the authoritative termination guard, so a
self-reintroducing rule fails to converge rather than being flagged up front.
"""
function _rewrite_to_fixpoint(
        node, L::_Lowering, scope::String;
        bv::Union{Nothing, _BodyView} = nothing
    )
    last = Ref{String}("")
    current = node
    for pass in 1:(MAX_REWRITE_PASSES + 1)
        current, changed = _rewrite_pass(current, L, pass, last, _loop_scopes(L, current, bv), bv)
        changed || return (current, pass - 1)
    end
    throw(
        ExpressionTemplateError(
            ERROR_CODES.REWRITE_RULE_NONTERMINATING,
            "$scope: expression-template rewriting did not converge within " *
                "MAX_REWRITE_PASSES=$MAX_REWRITE_PASSES passes (last rule fired " *
                "'$(last[])'). A `match` rule likely re-introduces its own pattern " *
                "(esm-spec §9.6.3)."
        )
    )
end

# ---------------------------------------------------------------------------
# Scan utilities
# ---------------------------------------------------------------------------

# The JSON pointer of every `apply_expression_template` node in `x`, under
# `path`, in document order.
function _find_apply_paths!(hits::Vector{String}, x, path::String)
    _visit_json(x; path = path) do _, n, ptr
        _is_apply_node(n) && push!(hits, string(ptr))
        return true
    end
    return hits
end

_has_apply_op(x) = _visit_json((_, n) -> _is_apply_node(n) ? _JSON_STOP : true, x)

"""
    _has_template_machinery(raw_data) -> Bool

True if `raw_data` either declares any non-empty `expression_templates`
block under `models`/`reaction_systems`, or contains any
`apply_expression_template` op anywhere in the tree. Used by
[`lower_expression_templates`](@ref) to short-circuit on files that need
no template expansion (returned unchanged, by identity).
"""
function _has_template_machinery(raw_data)
    raw_data === nothing && return false
    _is_object(raw_data) || return false
    for (_, _, comp) in _components(raw_data)
        tpl = _raw_get(comp, "operators")
        _is_object(tpl) && !isempty(tpl) && return true
        # A subsystem's own block (authored, or brought by a mount).
        isempty(_collect_mounted_blocks!(Tuple{String, Any}[], comp, "")) || return true
    end
    return _has_apply_op(raw_data)
end

# ---------------------------------------------------------------------------
# Post-expansion validation (esm-spec §9.6.4)
# ---------------------------------------------------------------------------

"""
    _reject_negative_index_set_sizes(index_sets)

Refuse an `interval` index set whose `size` is a negative integer with
`index_set_size_negative` (esm-spec §9.7.6 "Index-set size"). A size of 0 is an
empty set; one that has not folded to an integer is not checked.
"""
function _reject_negative_index_set_sizes(index_sets)
    (index_sets !== nothing && _is_object(index_sets)) || return
    for (name, decl) in pairs(index_sets)
        size = _is_object(decl) ? _raw_get(decl, "size", nothing) : nothing
        (size isa Integer && !(size isa Bool) && size < 0) || continue
        path = _pointer("", "index_sets", name, "size")
        throw(
            ExpressionTemplateError(
                ERROR_CODES.INDEX_SET_SIZE_NEGATIVE,
                "$path: index set '$name' has size $size; an interval has 0 or more " *
                    "members (esm-spec §9.7.6)";
                path
            )
        )
    end
    return
end

# `_reject_negative_index_set_sizes` on a lowered document. A root operator
# library is checked where its metaparameters close, which knows whether the load
# is generic (`_resolve_template_machinery`).
_reject_negative_index_set_sizes_in_document(doc) =
    _is_template_library_doc(doc) ? nothing :
    _reject_negative_index_set_sizes(_raw_get(doc, "index_sets", nothing))

"""
    _validate_makearray_regions(x, path="")

Post-expansion validator (esm-spec §4.3.2 / §9.6.4) of every `makearray` region
on the expanded, metaparameter-folded tree ([`_makearray_region_defect`](@ref)):

  * a bound pair `[start, stop]` with `stop < start - 1` is INVERTED and
    rejected with `makearray_region_inverted`. `stop == start - 1` is the
    canonical EMPTY bound, which contributes nothing (the spelling an interior
    region like `[2, N-1]` folds to at the minimum admissible extent `N = 2`);
    a further-inverted pair is almost always an authoring bug (`[2, N-1]` at
    `N = 1` folding to `[2, 0]`), and treating it as empty would hide it;
  * a NON-EMPTY region whose start is below 1 on some axis names positions the
    1-based assembled array does not have, and is rejected with
    `makearray_region_out_of_range` (a face region `[N-1, N-1]` at `N = 1`
    folding to `[0, 0]`). An empty region with such a start is not.

An inverted pair wins when a region has both. Template bodies are skipped —
pre-substitution bounds may legally carry metaparameter names there — and a
bound that has not folded to an integer is left to the check that runs once it
has. Throws [`ExpressionTemplateError`](@ref).
"""
function _validate_makearray_regions(x, path::String = "")
    _visit_json(x; path = path) do key, n, ptr
        # Template bodies and matches are pre-substitution trees, whose bounds
        # may carry metaparameter names or fold later (esm-spec §9.7.6).
        key == "operators" && return false
        _is_object(n) || return true
        op = _raw_get(n, "op")
        (op !== nothing && string(op) == "makearray") || return true
        regions = _raw_get(n, "regions")
        (regions !== nothing && _is_array(regions)) || return true
        for (ri, region) in enumerate(regions)
            _is_array(region) || continue
            defect = _makearray_region_defect(region)
            defect === nothing && continue
            kind, d = defect
            lo, hi = region[d][1], region[d][2]
            at = "$(string(ptr)): makearray regions[$(ri - 1)] dimension $(d - 1) bound pair [$lo, $hi]"
            kind === :inverted && throw(
                ExpressionTemplateError(
                    ERROR_CODES.MAKEARRAY_REGION_INVERTED,
                    "$at is inverted (stop < start - 1). " *
                        "An empty bound is spelled [start, start-1] and " *
                        "contributes no elements (esm-spec §4.3.2); a further-" *
                        "inverted pair is an authoring error — e.g. an interior " *
                        "stencil region [2, N-1] instantiated at N below the " *
                        "scheme's minimum extent (§9.6.8)."
                )
            )
            throw(
                ExpressionTemplateError(
                    ERROR_CODES.MAKEARRAY_REGION_OUT_OF_RANGE,
                    "$at starts below 1 in a non-empty region. Region positions " *
                        "are absolute and 1-based (esm-spec §4.3.2), so the region " *
                        "names cells the assembled array does not have — e.g. a " *
                        "face region [N-1, N-1] instantiated at N below the " *
                        "scheme's minimum extent (§9.6.8)."
                )
            )
        end
        return true
    end
    return
end

# ---------------------------------------------------------------------------
# Reference-aware validation discharge (esm-spec §9.6.9, Option B)
# ---------------------------------------------------------------------------

"""
    _validate_makearray_regions_in_registries(registries)

esm-spec §9.6.9: `makearray_region_inverted` and `makearray_region_out_of_range`
are discharged at registration on
the composed, metaparameter-folded template bodies — region bounds cannot carry
template params (they are metaparameter expressions, §9.7.6), so the check is
instantiation-independent. Every retained template body (match and match-less)
is validated directly; its region bounds are already concrete integers.
"""
function _validate_makearray_regions_in_registries(registries)
    for named in registries
        for (tname, decl) in named
            body = _raw_get(decl, "body")
            body === nothing && continue
            _validate_makearray_regions(
                body,
                "expression_templates.$tname/body"
            )
        end
    end
    return
end

# ---------------------------------------------------------------------------
# Pre-version-0.4.0 rejection
# ---------------------------------------------------------------------------

"""
    reject_expression_templates_pre_v04(raw_data)

Reject `expression_templates` blocks and `apply_expression_template` ops in
files declaring `esm` < 0.4.0, with `apply_expression_template_version_too_old`
naming every offending path. The rule is the `expression_templates` row of
[`_VERSION_GATES`](@ref).
"""
reject_expression_templates_pre_v04(raw_data) =
    _check_version_gate(_VERSION_GATES.expression_templates, raw_data)

# ---------------------------------------------------------------------------
# Canonical arithmetic-operand literal narrowing (CONFORMANCE_SPEC §5.5.3.1)
# ---------------------------------------------------------------------------

"""
    _int64_narrowable(v) -> Bool

True iff `v` is a float whose value is an integer in `Int64` range
([`_as_int64`](@ref), CONFORMANCE_SPEC §5.5.3.1 rule 1), the rule
`expression_from_json` applies at the AST-literal boundary.
"""
_int64_narrowable(v) = v isa AbstractFloat && _as_int64(v) !== nothing

"""
    _narrow_arg_literals!(x)

Walk the lowered raw-dict tree in place and narrow every integral,
Int64-representable `Float64` that sits as an element of an Expression `args`
array to an `Int64` (CONFORMANCE_SPEC §5.5.3.1 rule 1: an integral,
Int64-representable number is an integer literal regardless of source spelling,
uniformly — inside and outside aggregates).

This normalizes the values JSON3's context-dependent structural number inference
widens on read: a bare integer token (`1`) that JSON3 materializes as `Float64`
because it shares a deeply-nested, float-heavy array with non-integral floats
(the `1`/`8` of `{op:"/",args:[1,8]}` nested under a `cos(pi·…)` aggregate body).
The AST-golden pathway (`resolve_template_machinery` → `lower_expression_templates`
→ canonical sorted write) never runs `expression_from_json`, so without this pass a
widened `1.0`/`8.0` would reach the emitted golden, which spells `[1,8]`.

Narrowing is scoped to `args` array elements (the Expression operand position),
so scalar CONFIGURATION floats an authored `1.0`/`0.0` legitimately occupies
(`variables.*.default`, a bare `expression` scalar, …) are left as written;
only arithmetic operand literals are touched. On the typed-load path this is a
no-op-equivalent: `coerce_esm_file` reads operands via `expression_from_json`, which
applies the identical narrowing, so pre-narrowing the tree here changes nothing
downstream. The §5.4.6 canonical AST form (`canonical_json`/`wire_to_expr`),
which deliberately preserves an authored `1.0`, is on a separate path and is
untouched.
"""
function _narrow_arg_literals!(x)
    # Narrowing is idempotent and local to the value, so visiting a shared
    # object once is the same as visiting it under each of its parents.
    _visit_json(x) do _, n
        _is_object(n) || return true
        args = _raw_get(n, "args")
        if args isa AbstractVector
            for i in eachindex(args)
                vi = args[i]
                _int64_narrowable(vi) && (args[i] = Int64(vi))
            end
        end
        return true
    end
    return x
end

# ---------------------------------------------------------------------------
# Public API
# ---------------------------------------------------------------------------

# The expression sites of the component `comp` with the subsystem path each
# sits at ("" for the component's own fields): `(holder, key, path)`, in
# document order, the registry and the subsystem maps themselves excluded.
function _component_sites(comp)
    out = Tuple{Any, Any, String}[]
    _push_sites!(out, comp, "")
    return out
end

function _push_sites!(out, node, path::String)
    for (k, child) in pairs(node)
        sk = string(k)
        sk == "operators" && continue
        if sk == "subsystems" && _is_object(child)
            for (sn, sub) in pairs(child)
                sp = isempty(path) ? string(sn) : "$path.$(sn)"
                if _is_object(sub)
                    _push_sites!(out, sub, sp)
                else
                    push!(out, (child, sn, path))
                end
            end
        else
            push!(out, (node, k, path))
        end
    end
    return out
end

# The subsystem path, below the receiving component, of the variable a coupling
# entry writes ("" for the component's own).
_written_subsystem(entry) = join(split(string(_raw_get(entry, "to")), '.')[2:(end - 1)], '.')

# The static shape environment of `comp` ("") and of each subsystem, by path. A
# subsystem that does not declare `_var` has the declaration `around` it.
function _shape_envs(
        comp, path::String = "", out = Dict{String, Dict{String, Vector{String}}}(), around = nothing
    )
    env = out[path] = _component_shape_env(comp)
    around === nothing || get!(env, PLACEHOLDER_VAR, around)
    around = get(env, PLACEHOLDER_VAR, nothing)
    subs = _raw_get(comp, "subsystems")
    for (k, sub) in pairs(_is_object(subs) ? subs : Dict{String, Any}())
        _is_object(sub) && _shape_envs(sub, isempty(path) ? string(k) : "$path.$(k)", out, around)
    end
    return out
end

_site_label(path::String, k) = isempty(path) ? string(k) : "subsystems.$path.$(k)"

# esm-spec §9.6.1 / §9.6.4 rule 5: an entry only subsystems own is written on
# the component as `reference_only`, so the written document's registry makes
# it no callable definition there and emit → load is a fixed point. A
# subsystem's `match` rule that no reference names has fired wherever it fires,
# and is dropped: on the component it would be a rule of the component.
function _mark_subsystem_owned!(comp, L::_Lowering)
    isempty(L.owners) && return comp
    block = _raw_get(comp, "operators")
    _is_object(block) || return comp
    for (n, places) in L.owners
        haskey(places, "") && continue
        d = _raw_get(block, n)
        (_is_object(d) && !_is_reference_only(d)) || continue
        if _raw_get(d, "match") !== nothing
            delete!(block, n)
            continue
        end
        nd = OrderedDict{String, Any}(string(k) => v for (k, v) in pairs(d))
        nd["reference_only"] = true
        block[n] = nd
        haskey(L.named, n) && (L.named[n] = nd)
    end
    return comp
end

"""
    _hoist_mounted_templates!(comp, cname) -> (owners, renames, mounted)

Merge into the component `comp`'s `operators` block the definitions its
subsystems carry on their own blocks. A model mounted as a subsystem (esm-spec
§4.7) keeps its references (the mount does not expand them) and its match-less
definitions, already closed in its own file; an authored subsystem may declare
or import its own, `match` rules included. Each such block, at any depth, joins
`comp`'s by the rule flatten uses to merge component registries
(`_merge_flat_registry`):
deep-equal entries are kept once, and a name two non-equal entries share is
renamed to `<owner path>.<name>`, one entry per distinct definition (named
after its first owner), with each owner's references renamed in lockstep. The
owner path of `comp`'s own entries is `cname`, of a mounted block its
subsystem path below `comp` (`Sub` or `Sub.Inner`).

A mounted body keeps the mounted model's own names: its free names are read in
the scope of the subsystem that owns the reference, as an authored body's are
at its call site (esm-spec §9.6.4 rule 1). So a leaf mounted twice brings two
identical blocks, which keep one definition. References follow the renames of
the owner they name (`_rename_subsystem_refs!`).

Returns the owners of each entry of the new block, the renames in force at each subsystem path, and the paths of
the subsystems whose block a mount left. Definitions are component-local
(esm-spec §9.6.3 constraint 4): an entry resolves a call, fires as a `match`
rule, and counts for an arity (§9.6.12), only at a site within one of its
owners, so one only subsystems own never does at `comp`'s own sites.
"""
function _hoist_mounted_templates!(comp::AbstractDict, cname::String)
    mounts = Tuple{String, Any}[]          # (subsystem path, subsystem)
    delete!(comp, _MOUNTED_KEY)
    _collect_mounted_blocks!(mounts, comp, "")
    mounted = Set{String}(path for (path, sub) in mounts if haskey(sub, _MOUNTED_KEY))
    isempty(mounts) && return _DefinitionOwners(), _RegistryRenames(), mounted
    newblock, renames, owners = _merge_mounted_blocks(_raw_get(comp, "operators"), cname, mounts)
    rn = renames[""]
    _rename_fields!(comp, rn)
    in_force = _RegistryRenames("" => rn)
    _rename_subsystem_refs!(comp, renames, in_force, rn, "")
    for (_, sub) in mounts
        delete!(sub, "operators")
        delete!(sub, _MOUNTED_KEY)
    end
    comp["operators"] = newblock
    return owners, in_force, mounted
end

# Per owner path ("": the component itself), old name => merged name.
const _RegistryRenames = Dict{String, Dict{String, String}}

# Rename the references in `node`'s own fields by `rn`.
function _rename_fields!(node, rn::Dict{String, String})
    isempty(rn) && return node
    for (k, v) in _dict_entries(node)
        k in ("operators", "subsystems") && continue
        node[k] = _rename_apply_refs(v, rn)
    end
    return node
end

# Rename the references in `node`'s subsystems. A reference in a subsystem names
# the entry of the innermost subsystem around it that owns the name, else the
# component's, so each follows its own owner's `renames` over those of the owners
# around it (`inherited`). `in_force` receives the result for each path.
function _rename_subsystem_refs!(
        node, renames::_RegistryRenames, in_force::_RegistryRenames,
        inherited::Dict{String, String}, prefix::String
    )
    subs = _raw_get(node, "subsystems")
    _is_object(subs) || return
    for (k, sub) in pairs(subs)
        _is_object(sub) || continue
        path = isempty(prefix) ? string(k) : "$prefix.$(k)"
        rn = merge(inherited, get(renames, path, Dict{String, String}()))
        _rename_fields!(sub, rn)
        in_force[path] = rn
        _rename_subsystem_refs!(sub, renames, in_force, rn, path)
    end
    return
end

# `decl` carrying its `defines` (inferred under `name` when absent).
function _with_defines(name::String, decl)
    (_is_object(decl) && _raw_get(decl, "defines") === nothing) || return decl
    nd = OrderedDict{String, Any}(string(k) => v for (k, v) in pairs(decl))
    nd["defines"] = _definition_defines(name, decl)
    return nd
end

# Record in `owners` the entries of `block`, in declaration order, as the owner
# `path`'s, each under the name the merge gave it (`renames`).
function _record_owner!(owners::_DefinitionOwners, path::String, block, renames)
    for (place, n) in enumerate(_key_names(block))
        merged = renames === nothing ? n : get(renames, n, n)
        get!(owners, merged, Dict{String, Int}())[path] = place
    end
    return owners
end

"""
    _merge_mounted_blocks(own, cname, mounts) -> (block, renames, owners)

The merge `_hoist_mounted_templates!` describes, shared with the typed mount
path (`resolve_subsystem_refs!`): the component `cname`'s registry `own` (raw,
or `nothing`) and that of each raw subsystem of `mounts` (`(path, subsystem)`,
still carrying its `operators`) merged by flatten's rule. The caller applies
`renames` to the references. `own`'s `match` rules are kept, ahead of the merged
entries. `owners` gives the owners of each entry of the block.
"""
function _merge_mounted_blocks(own, cname::String, mounts)
    blocks = OrderedDict{String, Any}()
    # Each entry records the defined operator it defines under the key it was
    # declared with, before a collision rename (esm-spec §9.6.12 "Provenance").
    # A subsystem key can equal the component name; NUL distinguishes their
    # rename maps and is forbidden in ESM names.
    own_path = "\0$cname"
    blocks["models.$own_path"] = OrderedDict{String, Any}(
        string(n) => _with_defines(string(n), d)
            for (n, d) in pairs(_is_object(own) ? own : Dict{String, Any}())
            if _raw_get(d, "match") === nothing
    )
    for (path, sub) in mounts
        blocks["models.$path"] = OrderedDict{String, Any}(
            string(n) => _with_defines(string(n), d) for (n, d) in pairs(_raw_get(sub, "operators"))
        )
    end
    rule_names = Set{String}(
        string(n) for (n, d) in pairs(_is_object(own) ? own : Dict{String, Any}())
            if _raw_get(d, "match") !== nothing
    )
    merged, rename = _merge_flat_registry(blocks; rule_names, around = own_path)
    rn = get(rename, own_path, nothing)
    owners = _DefinitionOwners()
    _is_object(own) && _record_owner!(owners, "", own, rn)
    for (path, sub) in mounts
        _record_owner!(owners, path, _raw_get(sub, "operators"), get(rename, path, nothing))
    end
    newblock = OrderedDict{String, Any}()
    if _is_object(own)
        for (n, d) in pairs(own)
            _raw_get(d, "match") === nothing && continue
            newblock[string(n)] = rn === nothing ? d : _rename_apply_refs(d, rn)
        end
    end
    merge!(newblock, merged)
    renames = _RegistryRenames(p => r for (p, r) in rename if p != own_path)
    renames[""] = rn === nothing ? Dict{String, String}() : rn
    return newblock, renames, owners
end

# The private key a component mounted from a file carries, beside the `operators`
# block its registry left there, until the component that mounts it is lowered.
const _MOUNTED_KEY = "__esm_mounted"

# The subsystems below `node` that carry a block, at any depth, with their
# paths, each before those below it.
function _collect_mounted_blocks!(out, node, prefix::String)
    subs = _raw_get(node, "subsystems")
    _is_object(subs) || return out
    for (k, sub) in pairs(subs)
        _is_object(sub) || continue
        path = isempty(prefix) ? string(k) : "$prefix.$(k)"
        _is_object(_raw_get(sub, "operators")) && push!(out, (path, sub))
        _collect_mounted_blocks!(out, sub, path)
    end
    return out
end

"""
    lower_expression_templates(raw_data) -> OrderedDict{String,Any}

Run the §9.6.3 rewrite fixpoint over `raw_data` against each component-local
`expression_templates` block (esm-spec §9.6.4, Option B): auto `match` rules
fire, EAGER (target-bearing) `apply_expression_template` references are
expanded, NON-EAGER references survive as leaves, and each component's
registered `expression_templates` block is RETAINED on the returned tree. The
output is the rewritten native `OrderedDict{String,Any}` document, ready for
`coerce_esm_file`. A file with no template machinery is returned UNCHANGED
(the same object, by identity — callers use that to detect the fast path).

Throws [`ExpressionTemplateError`](@ref) on any of:

- file declares `esm` < 0.4.0 but uses templates
- `apply_expression_template` references an undeclared template name, or a
  `match` rewrite rule (only match-less templates are invocable by name)
- bindings do not exactly match the template's `params`
- template-body references form a cycle or exceed
  `MAX_TEMPLATE_EXPANSION_DEPTH` (nested body references themselves are legal,
  esm-spec §9.7.3)
- the `match`-rule fixpoint fails to converge within `MAX_REWRITE_PASSES`
- declaration is malformed (params missing, body missing, etc.)

The returned tree carries no private load-provenance key: the fixed unit
expression a materialized `partial` / `integral` rule keeps for the unit
checker (`__esm_fixed_units`, `_match_stripped`) is removed, as every writer
removes it (the schema's `ExpressionTemplate` admits no additional property).
The load path, which reads it, calls `_lower_expression_templates_kept`.
"""
function lower_expression_templates(raw_data)
    loaded = _lower_expression_templates_kept(raw_data)
    # The no-machinery fast path returns its input by identity, and wrote no key.
    loaded === raw_data && return loaded
    return _strip_fixed_units(loaded)
end

# Walk only the document and component registries. A declaration name or a
# key in free-form metadata can use the same spelling as the private field.
function _strip_fixed_units(node)
    return _map_lowered_fields(node) do key, value
        if key == "operators"
            return _without_private_keys(value)
        elseif key in ("models", "reaction_systems", "subsystems")
            return _map_lowered_fields(value) do _, component
                _strip_fixed_units(component)
            end
        end
        return value
    end
end

# Keep an untouched object shared and copy only when a field changes.
function _map_lowered_fields(f, node)
    _is_object(node) || return node
    out = node
    for (k, v) in pairs(node)
        key = string(k)
        updated = f(key, v)
        updated === v && continue
        if out === node
            out = OrderedDict{String, Any}(string(name) => value for (name, value) in pairs(node))
        end
        out[key] = updated
    end
    return out
end

# [`lower_expression_templates`](@ref) keeping each materialized rule's private
# fixed unit expression (`_FIXED_UNITS_KEY`) on the returned tree: the load and
# mount paths, whose unit checker and mounting document read it.
function _lower_expression_templates_kept(raw_data)
    # Old spellings (esm-spec §9.6.12) when the caller skipped the wire boundary.
    raw_data = _wire_old_spellings(raw_data)
    reject_expression_templates_pre_v04(raw_data)

    # Fast path: files that neither declare `expression_templates` blocks
    # nor use any `apply_expression_template` op need no expansion at all.
    # Return raw_data unchanged — BY IDENTITY, which is the discriminator
    # `_lower_and_coerce` / `emit_document` use to tell the fast path from a
    # processed document.
    if !_has_template_machinery(raw_data)
        # No expansion to run, but the §9.6.4 expanded-form validator still
        # applies — the raw tree IS the expanded form.
        _reject_negative_index_set_sizes_in_document(raw_data)
        _validate_makearray_regions(raw_data)
        return raw_data
    end

    root = _to_ordered(raw_data)::OrderedDict{String, Any}

    # The consuming document's merged index_sets registry (post-§9.7.5): the
    # namespace `where` shape constraints resolve against at registration
    # (esm-spec §9.6.1 — `template_constraint_unknown_index_set` for a name
    # not declared here).
    iset_names = Set{String}()
    isets_raw = get(root, "index_sets", nothing)
    if isets_raw !== nothing && _is_object(isets_raw)
        for (k, _) in pairs(isets_raw)
            push!(iset_names, string(k))
        end
    end

    # Per-component rewrite state, captured so coupling `variable_map`
    # expression transforms (esm-spec §10.4) can be rewritten against the
    # RECEIVING component's rules below. Models are registered first; a
    # reaction system never overwrites a same-named model.
    enums = _raw_get(root, "enums")
    lowerings = Tuple{Any, _Lowering, Vector{Any}}[]
    by_name = Dict{String, Int}()

    for (compkind, cname, compraw) in _components(root)
        comp = compraw::OrderedDict{String, Any}
        # A model mounted as a subsystem keeps its references and brings its
        # template definitions; they join this component's registry here.
        owners, renames, mounted = _hoist_mounted_templates!(comp, cname)
        if !haskey(by_name, cname)
            for (_, entry, tr, receiver) in _variable_map_transforms(root)
                receiver == cname || continue
                rn = get(renames, _written_subsystem(entry), nothing)
                rn === nothing || isempty(rn) || (entry["transform"] = _rename_apply_refs(tr, rn))
            end
        end
        tplraw = get(comp, "operators", nothing)
        # `named`       — every template keyed by name, consulted by
        #                 `apply_expression_template` (order-independent).
        # `definitions` — the `match` rules and callable definitions, in
        #                 DECLARATION order (esm-spec §9.6.3).
        named = Dict{String, Any}()
        definitions = _RewriteRule[]
        arities = Tuple{String, Int, String}[]
        if _is_object(tplraw)
            # `root` is order-preserving (`_to_ordered`), so this map's key
            # order IS the authored declaration order — the `match`-rule
            # precedence tie-break (esm-spec §9.6.3) reads straight off it.
            templates = OrderedDict{String, Any}()
            for (tname, tdecl) in pairs(tplraw)
                templates[string(tname)] = tdecl
            end
            _validate_templates(templates, "$compkind.$cname")
            # Registration-time body CHECKING (esm-spec §9.7.3, Option B):
            # validate the body-reference DAG (acyclic, depth-bounded,
            # references resolve to match-less templates). Bodies are NOT
            # inlined — references are preserved (§9.6.4).
            _check_template_body_graph(templates, "$compkind.$cname")
            decl_index = 0
            for (tname, decl0) in templates
                decl_index += 1
                # esm 2.4.0 (esm-spec §9.6.12): every definition records the
                # defined operator it defines; a core operator's name is reserved.
                _check_defines_not_core(tname, decl0, "$compkind.$cname")
                decl = decl0
                if _raw_get(decl0, "defines") === nothing
                    decl = OrderedDict{String, Any}(string(k) => v for (k, v) in pairs(decl0))
                    decl["defines"] = _definition_defines(tname, decl0)
                    tplraw[tname] = decl
                end
                named[tname] = decl
                td = _TemplateDecl(decl)
                m = td.match
                defines = _definition_defines(tname, decl)
                rop = _match_root_op(decl)
                refonly = _is_reference_only(decl)
                if m === nothing && refonly
                    # reached only through an explicit reference (§9.6.1)
                elseif m === nothing || (rop !== nothing && !_is_core_op(rop))
                    op, operands = m === nothing ? (defines, td.params) : (rop, _raw_get(m, "args"))
                    push!(arities, (op, operands === nothing ? 0 : length(operands), tname))
                end
                if m === nothing && !refonly && !_is_core_op(defines) && defines != APPLY_EXPRESSION_TEMPLATE_OP
                    push!(
                        definitions,
                        _RewriteRule(
                            tname,
                            OrderedDict{String, Any}("op" => defines, "args" => Any[td.params...]),
                            Set{String}(td.params), String[td.params...], td.body,
                            _rule_priority(decl), decl_index,
                            _registered_where(decl, iset_names, "$compkind.$cname", tname),
                            true
                        )
                    )
                end
                if m !== nothing
                    # `where` registration: normalize constraints and
                    # resolve every referenced index-set name against the
                    # consuming document's registry (esm-spec §9.6.1;
                    # `template_constraint_unknown_index_set`).
                    where_c = _registered_where(
                        decl, iset_names,
                        "$compkind.$cname", tname
                    )
                    push!(
                        definitions,
                        _RewriteRule(
                            tname, m, Set{String}(td.params), String[td.params...], td.body,
                            _rule_priority(decl), decl_index, where_c, false
                        )
                    )
                end
            end
        end
        cscope = "$compkind.$cname"
        declared = _declared_names_by_path(comp)
        leaf_bodies = Set{String}(
            d.body for d in definitions
                if d.body isa AbstractString && any(names -> d.body in names, values(declared))
        )
        L = _Lowering(
            named, definitions, arities, owners, mounted, Ref(_Site("", "")),
            Dict{String, _Definitions}(), _shape_envs(comp),
            any(d -> d.where_clause !== nothing, definitions),
            declared, leaf_bodies,
            enums, cscope,
            IdDict{Any, Int}()
        )
        # Outermost-first, priority-ordered, bounded-fixpoint rewrite per
        # non-template field (esm-spec §9.6.3): each firing writes a reference
        # to its rule (constraint 7); references are leaves for matching and
        # the walk descends into their bindings (§9.6.4 rule 4).
        for (holder, k, path) in _component_sites(comp)
            holder[k], _ = _at_site(L, path) do
                _rewrite_to_fixpoint(holder[k], L, "$cscope.$(_site_label(path, k))")
            end
        end
        push!(lowerings, (comp, L, Any[]))
        haskey(by_name, cname) || (by_name[cname] = length(lowerings))
    end

    # Coupling `variable_map` expression transforms (esm-spec §10.4/§10.5) are
    # rewritten against the rules of the component that owns the entry's `to`
    # target — the receiving component, where a regridding library import
    # (§9.7) lives — exactly as a field of that component would be.
    for (i, entry, tr, comp_name) in _variable_map_transforms(root)
        idx = get(by_name, comp_name, nothing)
        idx === nothing && continue
        _, L, transforms = lowerings[idx]
        # A transform into a subsystem is an expression of that subsystem.
        entry["transform"], _ = _at_site(L, _written_subsystem(entry)) do
            _rewrite_to_fixpoint(tr, L, "coupling[$(i)].transform")
        end
        push!(transforms, entry)
    end

    # esm-spec §9.6.4 rule 3: the rules apply inside the bodies of the templates
    # the references reach, once per template instance, without expanding any
    # reference. esm-spec §9.6.4 rule 1 (Option B): the component's
    # `expression_templates` block is RETAINED — the registry emit
    # materializes (§9.6.4 rule 5) and Expand consumes (§9.6.4 rule 2).
    for (comp, L, transforms) in lowerings
        instances = _apply_rule3!(comp, L, transforms)
        # Call-site checks on surviving references (§9.6.9): unknown name /
        # bindings mismatch, against the registry as rule 3 left it.
        for (k, v) in pairs(comp)
            k == "operators" && continue
            _check_surviving_refs(v, L.named, "$(L.scope).$k")
        end
        for entry in transforms
            _check_surviving_refs(entry["transform"], L.named, "$(L.scope) coupling transform")
        end
        # esm-spec §9.6.12 "Arity": surviving calls in the component, in the
        # transforms it receives, and in the bodies its references reach.
        if !isempty(L.arities)
            for (holder, k, path) in _component_sites(comp)
                _at_site(L, path) do
                    _check_call_arity(holder[k], L, "$(L.scope).$(_site_label(path, k))")
                end
            end
            for entry in transforms
                _at_site(L, _written_subsystem(entry)) do
                    _check_call_arity(entry["transform"], L, "$(L.scope) coupling transform")
                end
            end
            for r in sort(instances, by = r -> r.name)
                _at_site(L, r.site) do
                    _check_call_arity(r.body, L, "$(L.scope).operators.$(r.name)")
                end
            end
        end
        bodies = _CalledBodies(L.named, L.scope, L)
        _check_definition_bodies(bodies)
        for (holder, k, path) in _component_sites(comp)
            _check_called_bodies(
                bodies, holder[k], L.declared[path], "$(L.scope).$(_site_label(path, k))"
            )
        end
        for entry in transforms
            declared = get(L.declared, _written_subsystem(entry), _NO_LOOPS)
            _check_called_bodies(
                bodies, entry["transform"], declared, "$(L.scope) coupling transform"
            )
        end
        _mark_subsystem_owned!(comp, L)
    end

    # Validation discharge (esm-spec §9.6.9): the makearray-region check on the
    # reference-preserving form. Region bounds cannot carry template params, so
    # it runs on the reference-preserving tree AND the retained folded template
    # bodies directly.
    _reject_negative_index_set_sizes_in_document(root)
    _validate_makearray_regions(root)
    _validate_makearray_regions_in_registries(L.named for (_, L, _) in lowerings)

    # Canonical arithmetic-operand literal narrowing (CONFORMANCE_SPEC §5.5.3.1
    # rule 1); see `_narrow_arg_literals!`.
    _narrow_arg_literals!(root)

    return root
end
