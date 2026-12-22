# ============================================================
# The simplification document pass (esm-libraries-spec §2.5.14, "Simplification")
# ============================================================
#
# The pass rewrites expression trees by a fixed table of rules, every one of
# which is exact: at every input the rewritten expression evaluates to the bits
# the expression as written evaluates to, except that a NaN may come out with
# another sign or payload. The rules remove double negations, move negations
# out of products, quotients and comparisons (never out of a sum, where
# `(-a) - b` is `+0` and `-(a + b)` is `-0` at `a = -b`), turn a sum of a
# negation into a difference, drop multiplications and divisions by one and
# subtractions of `+0`, fold two literals when binary64 computes the result
# without rounding, and decide an `ifelse` whose condition is a literal or is
# repeated in a branch.
#
# One engine serves both representations: the typed tree of a flattened system
# (`_Simplifier{:typed}`, memoized by node identity so a shared sub-tree is
# rewritten once and stays shared) and a document's JSON
# (`_Simplifier{:json}`, `simplify_expressions`, which the conformance corpus
# `tests/conformance/simplification/` pins). The pass runs on the flattened
# system of every prepared run, after power lowering (document_passes.jl).

const _SIMP_COMPARISONS = Dict(
    "==" => "==", "!=" => "!=", "<" => ">", "<=" => ">=", ">" => "<", ">=" => "<="
)

# The operators an expression's value path runs through (`broadcast`'s scalar
# operators and `ifelse`), and those a fault-free condition may hold (with the
# nullary `true`/`false`).
const _SIMP_ELEMENTWISE = let names = Set{String}(["ifelse"])
    for (name, spec) in _OP_INDEX
        spec.category in (:arithmetic, :comparison, :logical, :elementary) && push!(names, name)
    end
    names
end
const _SIMP_FAULT_FREE = union(_SIMP_ELEMENTWISE, Set(["true", "false"]))

mutable struct _Simplifier{T}
    fired::Int
    memo::IdDict{Any, Any}      # node => result, on the value path
    memo_off::IdDict{Any, Any}  # node => result, off it
end
_Simplifier{T}() where {T} = _Simplifier{T}(0, IdDict{Any, Any}(), IdDict{Any, Any}())

# ---- the exact fold of two literals ----

_simp_binary32(x::Float64) = Float64(Float32(x)) == x

# The exact fold of literals `a` and `b` under `op`, or `nothing`: both finite
# binary32 values, the binary64 result exact (no rounding), finite and not -0;
# an integer when both are integers, `op` is not `/` and it fits in Int64.
function _simp_exact_fold(op::AbstractString, a::Real, b::Real)
    fa, fb = Float64(a), Float64(b)
    (isfinite(fa) && isfinite(fb) && _simp_binary32(fa) && _simp_binary32(fb)) || return nothing
    if op == "+" || op == "-"
        y = op == "+" ? fb : -fb
        r = fa + y
        bb = r - fa
        exact = isfinite(r) && (fa - (r - bb)) + (y - bb) == 0  # TwoSum's error term
    elseif op == "*"
        r = fa * fb
        exact = isfinite(r) && fma(fa, fb, -r) == 0
    elseif op == "/"
        fb == 0 && return nothing
        r = fa / fb
        exact = isfinite(r) && fma(r, fb, -fa) == 0
    else
        return nothing
    end
    (exact && !(iszero(r) && signbit(r))) || return nothing
    a isa Integer && b isa Integer && op != "/" && abs(r) < 0x1p63 && return Int64(r)
    return r
end

# The negation of literal `c`; the most negative integer, which has no integer
# negation, negates to a float.
_simp_negated(c::Integer) = c == typemin(Int64) ? -Float64(c) : -c
_simp_negated(c::Real) = -c

# ---- reading and building nodes, per representation ----

_simp_lit(::_Simplifier{:json}, x) = (x isa Real && !(x isa Bool)) ? x : nothing
_simp_lit(::_Simplifier{:typed}, x) = x isa IntExpr ? x.value : x isa NumExpr ? x.value : nothing
_simp_mklit(::_Simplifier{:json}, v) = v
_simp_mklit(::_Simplifier{:typed}, v) = v isa Integer ? IntExpr(Int64(v)) : NumExpr(Float64(v))

_simp_isnode(::_Simplifier{:json}, x) = x isa AbstractDict && haskey(x, "op")
_simp_isnode(::_Simplifier{:typed}, x) = x isa OpExpr
_simp_op(::_Simplifier{:json}, e) = String(e["op"])
_simp_op(::_Simplifier{:typed}, e) = e.op
_simp_args(::_Simplifier{:json}, e) = get(e, "args", Any[])
_simp_args(::_Simplifier{:typed}, e) = e.args

# A plain node has no field but `op` and `args`.
_simp_plain(::_Simplifier{:json}, e) =
    e isa AbstractDict && haskey(e, "op") && all(k -> String(k) in ("op", "args"), keys(e)) &&
    get(e, "args", Any[]) isa AbstractVector
const _SIMP_OTHER_FIELDS = Tuple(f for f in fieldnames(OpExpr) if !(f in (:op, :args)))
_simp_plain(::_Simplifier{:typed}, e) =
    e isa OpExpr && all(f -> getfield(e, f) === nothing, _SIMP_OTHER_FIELDS)

_simp_make(::_Simplifier{:json}, op, args) =
    OrderedDict{String, Any}("op" => String(op), "args" => Any[args...])
_simp_make(::_Simplifier{:typed}, op, args) = OpExpr(String(op), ASTExpr[args...])

_simp_has_id(::_Simplifier{:json}, v) = _json_has_power_base_id(v)
_simp_has_id(::_Simplifier{:typed}, e) =
    e isa OpExpr && _any_subexpr_once(n -> n isa OpExpr && n.id !== nothing, e)

# Equality: the same JSON value, numbers compared by value.
function _simp_equal(s::_Simplifier{:json}, a, b)
    la, lb = _simp_lit(s, a), _simp_lit(s, b)
    (la !== nothing || lb !== nothing) && return la !== nothing && lb !== nothing && la == lb
    if a isa AbstractDict && b isa AbstractDict
        length(a) == length(b) || return false
        for (k, v) in a
            haskey(b, String(k)) || return false
            _simp_equal(s, v, b[String(k)]) || return false
        end
        return true
    end
    a isa AbstractVector && b isa AbstractVector &&
        return length(a) == length(b) && all(_simp_equal(s, x, y) for (x, y) in zip(a, b))
    return typeof(a) == typeof(b) && a == b
end
function _simp_equal(s::_Simplifier{:typed}, a, b)
    la, lb = _simp_lit(s, a), _simp_lit(s, b)
    (la !== nothing || lb !== nothing) && return la !== nothing && lb !== nothing && la == lb
    return _expr_equal(a, b)
end

# ---- the walk ----

function _simp_walk(s::_Simplifier, e, vp::Bool)
    _simp_isnode(s, e) || return e
    memo = vp ? s.memo : s.memo_off
    hit = get(memo, e, nothing)
    hit === nothing || return hit
    args_vp = vp && _simp_op(s, e) in _SIMP_ELEMENTWISE
    out = _simp_at(s, _simp_map_operands(s, e, args_vp), vp)
    memo[e] = out
    return out
end

# `e` with its operands simplified: `args` on the value path when `args_vp`,
# every other expression field off it.
function _simp_map_operands(s::_Simplifier{:json}, e, args_vp::Bool)
    out = OrderedDict{String, Any}()
    for (k, v) in e
        k = String(k)
        out[k] = k == "args" && v isa AbstractVector ? Any[_simp_walk(s, x, args_vp) for x in v] :
            _simp_map_json(x -> _simp_walk(s, x, false), v)
    end
    return out
end
function _simp_map_operands(s::_Simplifier{:typed}, e::OpExpr, args_vp::Bool)
    new_args = _map_child_vec(c -> _simp_walk(s, c, args_vp), e.args)
    children = Ref(0)
    foreach_child(_ -> (children[] += 1), e)
    if children[] == length(e.args)
        return new_args === e.args ? e : reconstruct(e; args = new_args)
    end
    stripped = reconstruct(e; args = ASTExpr[])
    mapped = map_children(c -> _simp_walk(s, c, false), stripped)
    mapped === stripped && new_args === e.args && return e
    return reconstruct(mapped; args = new_args)
end

# `f` applied to every outermost expression node inside the JSON value `v`.
_simp_map_json(f, v) = v
_simp_map_json(f, v::AbstractVector) = Any[_simp_map_json(f, x) for x in v]
function _simp_map_json(f, v::AbstractDict)
    haskey(v, "op") && return f(v)
    return OrderedDict{String, Any}(String(k) => _simp_map_json(f, x) for (k, x) in v)
end

# The rules at `e`, whose operands are simplified, until none applies.
function _simp_at(s::_Simplifier, e, vp::Bool)
    while _simp_plain(s, e)
        r = _simp_rule(s, e, vp)
        r === nothing && break
        s.fired += 1
        e = r
    end
    return e
end

# A node a rule builds, simplified.
_simp_node(s::_Simplifier, op, args, vp::Bool) = _simp_at(s, _simp_make(s, op, args), vp)
_simp_neg(s::_Simplifier, x, vp::Bool) = _simp_node(s, "-", Any[x], vp)
_simp_is_neg(s::_Simplifier, e) =
    _simp_plain(s, e) && _simp_op(s, e) == "-" && length(_simp_args(s, e)) == 1
_simp_operand(s::_Simplifier, e) = _simp_args(s, e)[1]

# ---- the rules, in table order ----

function _simp_rule(s::_Simplifier, e, vp::Bool)
    op, a = _simp_op(s, e), _simp_args(s, e)
    n = length(a)
    op == "-" && n == 1 && return _simp_negation(s, a[1])
    op in ("+", "-") && n >= 2 && return _simp_sum(s, op, a, vp)
    op in ("+", "*") && n == 1 && return a[1]
    op == "*" && n >= 2 && return _simp_product(s, a, vp)
    op == "/" && n == 2 && return _simp_quotient(s, a, vp)
    haskey(_SIMP_COMPARISONS, op) && n == 2 && return _simp_comparison(s, op, a)
    op == "abs" && n == 1 && _simp_is_neg(s, a[1]) &&
        return _simp_make(s, "abs", Any[_simp_operand(s, a[1])])
    op == "ifelse" && n == 3 && return _simp_ifelse(s, a, vp)
    return nothing
end

function _simp_negation(s::_Simplifier, x)  # rule 1
    _simp_is_neg(s, x) && return _simp_operand(s, x)
    c = _simp_lit(s, x)
    c !== nothing && c != 0 && return _simp_mklit(s, _simp_negated(c))
    return nothing
end

# A literal zero term that leaves the sum as it is: `- (+0)` or `+ (-0)`.
_simp_neutral_zero(c, sign::Int) = c !== nothing && c == 0 && (sign < 0) != signbit(c)

function _simp_sum(s::_Simplifier, op, a, vp::Bool)  # rule 2
    terms = Tuple{Int, Any}[(1, a[1])]
    for x in a[2:end]
        push!(terms, (op == "+" ? 1 : -1, x))
    end
    # The terms written back, and how many negation nodes they lost.
    function rewrite(absorb::Bool)
        ts = Tuple{Int, Any}[terms[1]]
        absorbed = 0
        for (sg, x) in terms[2:end]
            if absorb && _simp_is_neg(s, x)
                sg, x = -sg, _simp_operand(s, x)
                absorbed += 1
            end
            _simp_neutral_zero(_simp_lit(s, x), sg) && continue
            push!(ts, (sg, x))
        end
        while length(ts) >= 2
            c1, c2 = _simp_lit(s, ts[1][2]), _simp_lit(s, ts[2][2])
            (c1 !== nothing && c2 !== nothing) || break
            folded = _simp_exact_fold(ts[2][1] > 0 ? "+" : "-", c1, c2)
            folded === nothing && break
            ts = Tuple{Int, Any}[(1, _simp_mklit(s, folded)); ts[3:end]]
        end
        if absorb && length(ts) >= 2 && _simp_is_neg(s, ts[1][2]) && ts[2][1] > 0
            # (-y) + b is b - y: IEEE addition is commutative.
            ts = Tuple{Int, Any}[ts[2]; (-1, _simp_operand(s, ts[1][2])); ts[3:end]]
            absorbed += 1
        end
        return ts, absorbed
    end
    # The operator nodes of the chain: one per run of equal signs.
    runs(ts) = count(i -> i == 2 || ts[i][1] != ts[i - 1][1], 2:length(ts))
    same(ts) = length(ts) == length(terms) &&
        all(ts[i][1] == terms[i][1] && ts[i][2] === terms[i][2] for i in eachindex(ts))
    ts, absorbed = rewrite(true)
    if same(ts) || runs(ts) > 1 + absorbed
        ts, _ = rewrite(false)
        same(ts) && return nothing
    end
    return _simp_chain(s, ts, vp)
end

# The first term's sign is always `+`: a negation there stays a node unless it
# changed places with a positive second term.
function _simp_chain(s::_Simplifier, ts, vp::Bool)
    acc = ts[1][2]
    i = 2
    while i <= length(ts)
        j = i
        while j <= length(ts) && ts[j][1] == ts[i][1]
            j += 1
        end
        acc = _simp_node(s, ts[i][1] > 0 ? "+" : "-", Any[acc; Any[x for (_, x) in ts[i:(j - 1)]]], vp)
        i = j
    end
    return acc
end

function _simp_product(s::_Simplifier, a, vp::Bool)  # rule 4
    out = Any[]
    negs = 0
    for x in a
        if _simp_is_neg(s, x)
            negs += 1
            x = _simp_operand(s, x)
        end
        c = _simp_lit(s, x)
        if c !== nothing && (c == 1 || c == -1)
            c == -1 && (negs += 1)
            continue
        end
        push!(out, x)
    end
    while length(out) >= 2
        c1, c2 = _simp_lit(s, out[1]), _simp_lit(s, out[2])
        (c1 !== nothing && c2 !== nothing) || break
        folded = _simp_exact_fold("*", c1, c2)
        folded === nothing && break
        out = Any[_simp_mklit(s, folded); out[3:end]]
    end
    negs == 0 && length(out) == length(a) && all(out[i] === a[i] for i in eachindex(out)) &&
        return nothing
    r = isempty(out) ? _simp_mklit(s, 1) : length(out) == 1 ? out[1] : _simp_node(s, "*", out, vp)
    return isodd(negs) ? _simp_neg(s, r, vp) : r
end

function _simp_quotient(s::_Simplifier, a, vp::Bool)  # rule 5
    x, y = a[1], a[2]
    negs = 0
    _simp_is_neg(s, x) && (x = _simp_operand(s, x); negs += 1)
    _simp_is_neg(s, y) && (y = _simp_operand(s, y); negs += 1)
    cx, cy = _simp_lit(s, x), _simp_lit(s, y)
    folded = cx !== nothing && cy !== nothing ? _simp_exact_fold("/", cx, cy) : nothing
    if cy !== nothing && cy == 1
        r = x
    elseif folded !== nothing
        r = _simp_mklit(s, folded)
    elseif negs == 0
        return nothing
    else
        r = _simp_node(s, "/", Any[x, y], vp)
    end
    return isodd(negs) ? _simp_neg(s, r, vp) : r
end

function _simp_comparison(s::_Simplifier, op, a)  # rule 6
    x, y = a[1], a[2]
    mirror = _SIMP_COMPARISONS[op]
    cx, cy = _simp_lit(s, x), _simp_lit(s, y)
    flip(c) = _simp_mklit(s, c != 0 ? _simp_negated(c) : c)  # a zero literal is kept as written
    _simp_is_neg(s, x) && _simp_is_neg(s, y) &&
        return _simp_make(s, mirror, Any[_simp_operand(s, x), _simp_operand(s, y)])
    _simp_is_neg(s, x) && cy !== nothing &&
        return _simp_make(s, mirror, Any[_simp_operand(s, x), flip(cy)])
    cx !== nothing && _simp_is_neg(s, y) &&
        return _simp_make(s, mirror, Any[flip(cx), _simp_operand(s, y)])
    return nothing
end

# The value of a condition known as written, or `nothing`.
function _simp_truth(s::_Simplifier, c)
    v = _simp_lit(s, c)
    v !== nothing && return v != 0
    _simp_plain(s, c) || return nothing
    op, a = _simp_op(s, c), _simp_args(s, c)
    op in ("true", "false") && isempty(a) && return op == "true"
    if haskey(_SIMP_COMPARISONS, op) && length(a) == 2
        x, y = _simp_lit(s, a[1]), _simp_lit(s, a[2])
        (x === nothing || y === nothing) && return nothing
        x, y = Float64(x), Float64(y)
        return op == "==" ? x == y : op == "!=" ? x != y : op == "<" ? x < y :
            op == "<=" ? x <= y : op == ">" ? x > y : x >= y
    end
    return nothing
end

# Names, literals and elementwise operators alone: nothing that can fault.
_simp_fault_free(s::_Simplifier, e) =
    !_simp_isnode(s, e) || (
    _simp_plain(s, e) && _simp_op(s, e) in _SIMP_FAULT_FREE &&
        all(x -> _simp_fault_free(s, x), _simp_args(s, e))
)

function _simp_ifelse(s::_Simplifier, a, vp::Bool)
    c, x, y = a[1], a[2], a[3]
    if _simp_plain(s, c) && _simp_op(s, c) == "not" && length(_simp_args(s, c)) == 1  # rule 8
        return _simp_make(s, "ifelse", Any[_simp_args(s, c)[1], y, x])
    end
    if !vp  # the rules that drop an operand: off the value path only
        truth = _simp_truth(s, c)  # rule 9
        truth !== nothing && !_simp_has_id(s, truth ? y : x) && return truth ? x : y
        for k in (2, 3)  # rule 10
            b = a[k]
            (_simp_plain(s, b) && _simp_op(s, b) == "ifelse" && length(_simp_args(s, b)) == 3) ||
                continue
            ba = _simp_args(s, b)
            keep, drop = k == 2 ? (2, 3) : (3, 2)
            if _simp_equal(s, ba[1], c) && !_simp_has_id(s, ba[1]) && !_simp_has_id(s, ba[drop])
                out = Any[a...]
                out[k] = ba[keep]
                return _simp_make(s, "ifelse", out)
            end
        end
        if _simp_equal(s, x, y) && _simp_fault_free(s, c) && !_simp_has_id(s, c) &&
                !_simp_has_id(s, y)
            return x  # rule 11
        end
    end
    if _simp_is_neg(s, x) && _simp_is_neg(s, y)  # rule 12
        inner = _simp_node(s, "ifelse", Any[c, _simp_operand(s, x), _simp_operand(s, y)], vp)
        return _simp_neg(s, inner, vp)
    end
    return nothing
end

# ---- entry points ----

"""
    simplify_expressions(doc) -> (rewritten, fired)

The simplification pass over a document's JSON (esm-libraries-spec §2.5.14,
"Simplification"): every expression of `doc`, wherever it sits, the bodies of
operator definitions included, rewritten by the pass's exact rules, except the
`match` pattern of an expression template. Returns the rewritten document and
how many times a rule applied. `doc` is not changed; a document with nothing
to rewrite comes back equal to it.

Not [`simplify`](@ref), which folds constants and applies identities such as
`x * 0 → 0` that change a value at some inputs, and which no build runs.
"""
function simplify_expressions(doc)
    s = _Simplifier{:json}()
    return (_simplify_json(s, doc), s.fired)
end

_simplify_json(s::_Simplifier, v) = v
_simplify_json(s::_Simplifier, v::AbstractVector) = Any[_simplify_json(s, x) for x in v]
function _simplify_json(s::_Simplifier, v::AbstractDict)
    haskey(v, "op") && return _simp_walk(s, v, true)
    return OrderedDict{String, Any}(
        String(k) => (String(k) == "match" ? x : _simplify_json(s, x)) for (k, x) in v
    )
end

# `flat` with every expression and every operator-definition body of its
# template registry simplified (esm-libraries-spec §2.5.14), each equation per
# contribution, and how many times a rule applied.
function _simplify_flattened(flat::FlattenedSystem)
    s = _Simplifier{:typed}()
    js = _Simplifier{:json}()
    out = _map_flattened_expressions(e -> _simp_walk(s, e, true), body -> _simplify_json(js, body), flat)
    return out, s.fired + js.fired
end
