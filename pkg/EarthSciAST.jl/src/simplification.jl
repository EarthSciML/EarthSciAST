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

# A scalar FAQ position extends through elementwise operands. A fault-free
# condition can also contain the nullary `true` and `false` operators.
const _SIMP_ELEMENTWISE = let names = Set{String}(["ifelse"])
    for (name, spec) in _OP_INDEX
        spec.category in (:arithmetic, :comparison, :logical, :elementary) && push!(names, name)
    end
    names
end
const _SIMP_FAULT_FREE = union(_SIMP_ELEMENTWISE, Set(["true", "false"]))

mutable struct _Simplifier{T}
    fired::Int
    # (site, value path, scope) => (node => result); the site is `:plain`,
    # `:base` (a gather base or binding) or `:rounded` (the operand of `floor`
    # or `ceil`), and the value path says whether shape may be required.
    memos::Dict{Tuple{Symbol, Bool, Int}, IdDict{Any, Any}}
    fault_free::IdDict{Any, Bool}
    # The loop symbols and integration variables enclosing nodes bind around
    # the node being simplified (each one number), as an index into `scopes`.
    scope::Int
    scopes::Vector{Set{String}}
    scope_ids::Dict{Vector{String}, Int}
    scalars::Dict{Int, IdDict{Any, Bool}} # scope => (node => one number)
end
_Simplifier{T}() where {T} = _Simplifier{T}(
    0, Dict{Tuple{Symbol, Bool, Int}, IdDict{Any, Any}}(), IdDict{Any, Bool}(),
    1, [Set{String}()], Dict(String[] => 1), Dict{Int, IdDict{Any, Bool}}()
)

# The names node `e` binds for its subtree: a `faq` or `makearray` loop symbol
# (`output_idx`, a `ranges` key) and an `integral`'s integration variable.
function _simp_binds(s::_Simplifier{:json}, e)
    names = String[]
    oi = get(e, "output_idx", nothing)
    oi isa AbstractVector && append!(names, String(x) for x in oi if x isa AbstractString)
    r = get(e, "ranges", nothing)
    r isa AbstractDict && append!(names, String(k) for k in keys(r))
    v = get(e, "var", nothing)
    _simp_op(s, e) == "integral" && v isa AbstractString && push!(names, String(v))
    return names
end
function _simp_binds(::_Simplifier{:typed}, e::OpExpr)
    names = String[]
    e.output_idx === nothing || append!(names, String(x) for x in e.output_idx if x isa AbstractString)
    e.ranges === nothing || append!(names, keys(e.ranges))
    e.int_var === nothing || push!(names, e.int_var)
    return names
end

# The scope `names` adds to the current one.
function _simp_scope_with(s::_Simplifier, names)
    cur = s.scopes[s.scope]
    all(n -> n in cur, names) && return s.scope
    set = union(cur, names)
    key = sort!(collect(set))
    return get!(s.scope_ids, key) do
        push!(s.scopes, set)
        length(s.scopes)
    end
end

_simp_name(::_Simplifier{:json}, e) = e isa AbstractString ? String(e) : nothing
_simp_name(::_Simplifier{:typed}, e) = e isa VarExpr ? e.name : nothing

# Whether `e` is one number wherever it is evaluated: a literal, a name an
# enclosing node binds as a loop symbol or integration variable, or an
# elementwise operator, `true` or `false` over such operands alone.
function _simp_scalar(s::_Simplifier, e)
    _simp_lit(s, e) === nothing || return true
    name = _simp_name(s, e)
    name === nothing || return name in s.scopes[s.scope]
    _simp_plain(s, e) || return false
    memo = get!(() -> IdDict{Any, Bool}(), s.scalars, s.scope)
    return get!(memo, e) do
        op, a = _simp_op(s, e), _simp_args(s, e)
        (op in ("true", "false") && isempty(a)) ||
            (op in _SIMP_ELEMENTWISE && !isempty(a) && all(x -> _simp_scalar(s, x), a))
    end
end

# ---- the exact fold of two literals ----

_simp_binary32(x::Float64) = Float64(Float32(x)) == x

# The exact fold of literals `a` and `b` under `op`, or `nothing`: both finite
# binary32 values, the binary64 result exact (no rounding), finite and not -0;
# an integer when both are integers, `op` is not `/` and it fits in Int64.
function _simp_exact_fold(op::AbstractString, a::Real, b::Real)
    fa, fb = Float64(a)::Float64, Float64(b)::Float64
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

_simp_isnode(::_Simplifier{:json}, x) = x isa AbstractDict && get(x, "op", nothing) isa AbstractString
_simp_isnode(::_Simplifier{:typed}, x) = x isa OpExpr
_simp_op(::_Simplifier{:json}, e) = String(e["op"])
_simp_op(::_Simplifier{:typed}, e) = e.op
_simp_args(::_Simplifier{:json}, e) = get(e, "args", Any[])
_simp_args(::_Simplifier{:typed}, e) = e.args

# A plain node has no field but `op` and `args`.
_simp_plain(s::_Simplifier{:json}, e) =
    _simp_isnode(s, e) && all(k -> String(k) in ("op", "args"), keys(e)) &&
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
    (la !== nothing || lb !== nothing) && return la !== nothing && lb !== nothing && la == lb && (!iszero(la) || signbit(la) == signbit(lb))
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
    (la !== nothing || lb !== nothing) && return la !== nothing && lb !== nothing && la == lb && (!iszero(la) || signbit(la) == signbit(lb))
    return a === b || (
        a isa OpExpr && b isa OpExpr &&
            _opexpr_equal(a, b, (x, y) -> _simp_equal(s, x, y), true)
    )
end

# ---- the walk ----

# The site of an operand: `:base` for a gather base or binding (its
# computed-array category decides out-of-extent reads, so it never becomes a
# bare name or a `const`), `:rounded` for the operand of `floor` or `ceil` (an
# integer subscript reads `floor(a / b)` as one rounded division and a bare
# quotient there must be exact, so a quotient stays a quotient, folds to a
# representable integer literal, or drops a divisor of literal 1), and `:plain`
# otherwise.
function _simp_walk(s::_Simplifier, e, vp::Bool, site::Symbol = :plain)
    _simp_isnode(s, e) || return e
    memo = get!(() -> IdDict{Any, Any}(), s.memos, (site, vp, s.scope))
    return get!(memo, e) do
        op = _simp_op(s, e)
        args_vp = vp || !(op in _SIMP_ELEMENTWISE)
        outer = s.scope
        s.scope = _simp_scope_with(s, _simp_binds(s, e))
        mapped = try
            arg_site = op == "index" ? :base : op in ("floor", "ceil") ? :rounded : :plain
            _simp_map_operands(s, e, args_vp, op == "faq", arg_site)
        finally
            s.scope = outer
        end
        _simp_at(s, mapped, vp, site)
    end
end

# The site of argument `i` of a node whose arguments have site `arg_site`: an
# `index`'s base is its first argument alone.
_simp_arg_site(arg_site::Symbol, i::Int) =
    arg_site === :base ? (i == 1 ? :base : :plain) : arg_site

function _simp_map_operands(s::_Simplifier{:json}, e, args_vp, faq, arg_site)
    out = OrderedDict{String, Any}(e)
    for (k, v) in e
        if k == "args" && v isa AbstractVector
            out[k] = Any[_simp_walk(s, x, args_vp, _simp_arg_site(arg_site, i)) for (i, x) in enumerate(v)]
        elseif k == "values" && v isa AbstractVector
            out[k] = Any[_simp_walk(s, x, true) for x in v]
        elseif k == "bindings" && v isa AbstractDict
            out[k] = OrderedDict{String, Any}(name => _simp_walk(s, x, true, :base) for (name, x) in v)
        elseif k in ("expr", "filter", "lower", "upper", "key")
            out[k] = _simp_walk(s, v, !(faq && k in ("expr", "filter")))
        end
    end
    return out
end

function _simp_map_operands(s::_Simplifier{:typed}, e::OpExpr, args_vp, faq, arg_site)
    args = if arg_site !== :plain
        mapped = ASTExpr[_simp_walk(s, x, args_vp, _simp_arg_site(arg_site, i)) for (i, x) in enumerate(e.args)]
        all(x === y for (x, y) in zip(mapped, e.args)) ? e.args : mapped
    else
        _map_child_vec(c -> _simp_walk(s, c, args_vp), e.args)
    end
    children = Ref(0)
    foreach_child(_ -> (children[] += 1), e)
    if children[] == length(e.args)
        return args === e.args ? e : reconstruct(e; args)
    end
    expr_body = _simp_walk(s, e.expr_body, !faq)
    filter = _simp_walk(s, e.filter, !faq)
    bindings = e.bindings === nothing ? nothing :
        typeof(e.bindings)(k => _simp_walk(s, x, true, :base) for (k, x) in e.bindings)
    stripped = reconstruct(e; args = ASTExpr[], expr_body = nothing, filter = nothing, bindings = nothing)
    mapped = map_children(c -> _simp_walk(s, c, true), stripped)
    if mapped === stripped && args === e.args && expr_body === e.expr_body && filter === e.filter &&
            (bindings === e.bindings || all(bindings[k] === x for (k, x) in e.bindings))
        return e
    end
    return reconstruct(mapped; args, expr_body, filter, bindings)
end

# The rules at `e`, whose operands are simplified, until none applies.
function _simp_at(s::_Simplifier, e, vp::Bool, site::Symbol = :plain)
    while _simp_plain(s, e)
        fired = s.fired
        r = _simp_rule(s, e, vp)
        r === nothing && break
        if (
                site === :base && _simp_op(s, e) != "const" &&
                    (!_simp_isnode(s, r) || _simp_op(s, r) == "const")
            ) || (
                site === :rounded && _simp_op(s, e) == "/" &&
                    !(_simp_isnode(s, r) && _simp_op(s, r) == "/") &&
                    !_simp_unit_divisor(s, e) && !_simp_rounded_fold(s, e, r)
            )
            s.fired = fired
            break
        end
        s.fired += 1
        e = r
    end
    return e
end

# A computed dividend over literal 1, which is the dividend exactly.
function _simp_unit_divisor(s::_Simplifier, e)
    a = _simp_args(s, e)
    return length(a) == 2 && _simp_lit(s, a[1]) === nothing && _simp_lit(s, a[2]) == 1
end

# A binary64 fold must preserve the original literal operands' precision
# here because a subscript can evaluate them as exact integers.
function _simp_rounded_fold(s::_Simplifier, e, r)
    value = _simp_lit(s, r)
    value !== nothing && isinteger(value) && typemin(Int) <= value <= typemax(Int) || return false
    return all(_simp_args(s, e)) do arg
        x = _simp_lit(s, arg)
        x !== nothing && typemin(Int) <= x <= typemax(Int) && Float64(x) == x
    end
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
        acc = _simp_lit(s, ts[1][2])
        i = 2
        while i <= length(ts) && acc !== nothing
            sg, x = ts[i]
            lit = _simp_lit(s, x)
            lit === nothing && break
            folded = _simp_exact_fold(sg > 0 ? "+" : "-", acc, lit)
            folded === nothing && break
            acc = folded
            i += 1
        end
        i > 2 && (ts = Tuple{Int, Any}[(1, _simp_mklit(s, acc)); @view(ts[i:end])])
        if absorb && length(ts) >= 2 && _simp_is_neg(s, ts[1][2]) && ts[2][1] > 0
            # (-y) + b is b - y: IEEE addition is commutative.
            ts = Tuple{Int, Any}[ts[2]; (-1, _simp_operand(s, ts[1][2])); ts[3:end]]
            absorbed += 1
        end
        return ts, absorbed
    end
    # The operator nodes of the chain: one per run of equal signs.
    runs(ts::Vector{Tuple{Int, Any}}) = count(i -> i == 2 || ts[i][1] != ts[i - 1][1], 2:length(ts))
    same(ts::Vector{Tuple{Int, Any}}) = length(ts) == length(terms) &&
        all(ts[i][1] == terms[i][1] && ts[i][2] === terms[i][2] for i in eachindex(ts))
    chain, lost = rewrite(true)
    if same(chain) || runs(chain) > 1 + lost
        chain, _ = rewrite(false)
        same(chain) && return nothing
    end
    return _simp_chain(s, chain, vp)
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
    if !isempty(out)
        acc = _simp_lit(s, out[1])
        i = 2
        while i <= length(out) && acc !== nothing
            lit = _simp_lit(s, out[i])
            lit === nothing && break
            folded = _simp_exact_fold("*", acc, lit)
            folded === nothing && break
            acc = folded
            i += 1
        end
        i > 2 && (out = Any[_simp_mklit(s, acc); @view(out[i:end])])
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
    v !== nothing && return _simp_binary32(Float64(v)) ? v != 0 : nothing
    _simp_plain(s, c) || return nothing
    op, a = _simp_op(s, c), _simp_args(s, c)
    op in ("true", "false") && isempty(a) && return op == "true"
    if haskey(_SIMP_COMPARISONS, op) && length(a) == 2
        x, y = _simp_lit(s, a[1]), _simp_lit(s, a[2])
        (x === nothing || y === nothing) && return nothing
        x, y = Float64(x), Float64(y)
        (_simp_binary32(x) && _simp_binary32(y)) || return nothing
        return op == "==" ? x == y : op == "!=" ? x != y : op == "<" ? x < y :
            op == "<=" ? x <= y : op == ">" ? x > y : x >= y
    end
    return nothing
end

# Names, literals and elementwise operators alone: nothing that can fault.
function _simp_fault_free(s::_Simplifier, e)
    _simp_isnode(s, e) || return true
    return get!(s.fault_free, e) do
        _simp_plain(s, e) && _simp_op(s, e) in _SIMP_FAULT_FREE &&
            all(x -> _simp_fault_free(s, x), _simp_args(s, e))
    end
end

function _simp_ifelse(s::_Simplifier, a, vp::Bool)
    c, x, y = a[1], a[2], a[3]
    if _simp_plain(s, c) && _simp_op(s, c) == "not" && length(_simp_args(s, c)) == 1  # rule 8
        return _simp_make(s, "ifelse", Any[_simp_args(s, c)[1], y, x])
    end
    # Rules 9-11 drop operands: in a scalar FAQ position, or where the
    # conditional is one number whatever it keeps.
    if !vp || (_simp_scalar(s, c) && _simp_scalar(s, x) && _simp_scalar(s, y))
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
        if _simp_equal(s, x, y) && _simp_fault_free(s, c) &&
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

Simplify resolved document JSON or a standalone expression. Documents with
unresolved component mounts, match rules, operator imports, or pending calls
by name are returned unchanged to preserve load-time matching and substitution.
Returns the rewritten value and rule count.
"""
function simplify_expressions(doc)
    _simp_unresolved(doc) && return (doc, 0)
    s = _Simplifier{:json}()
    return (_simplify_json(s, doc), s.fired)
end

_simp_name_map(k) = k in _DOCUMENT_MAP_KEYS || k == "expression_templates"

function _simp_unresolved(doc)
    roots = Any[]
    callable_names = Set{String}()
    _simp_scan_document!(roots, callable_names, doc, false) && return true
    isempty(callable_names) && return false
    seen = IdDict{Any, Nothing}()
    return any(x -> _simp_has_pending_call(x, callable_names, seen), roots)
end

_simp_scan_document!(roots, callable_names, v, names) = false
_simp_scan_document!(roots, callable_names, v::AbstractVector, names) =
    any(x -> _simp_scan_document!(roots, callable_names, x, false), v)
function _simp_scan_document!(roots, callable_names, v::AbstractDict, names)
    if !names && get(v, "op", nothing) isa AbstractString
        push!(roots, v)
        return false
    end
    return any(v) do (k, x)
        !names && k in _DOCUMENT_FREE_KEYS && return false
        !names && k == "match" && x !== nothing && return true
        # A mount can supply definitions for load-time rewrites.
        if !names && k in ("models", "reaction_systems", "subsystems") && x isa AbstractDict
            any(c -> c isa AbstractDict && get(c, "ref", nothing) isa AbstractString, values(x)) &&
                return true
        end
        if !names && k in ("operator_imports", "expression_template_imports") &&
                x isa Union{AbstractVector, AbstractDict} && !isempty(x)
            return true
        end
        if !names && k in ("operators", "expression_templates") && x isa AbstractDict
            for (name, decl) in x
                if decl isa AbstractDict && !_is_reference_only(decl)
                    push!(callable_names, _definition_defines(name, decl))
                end
            end
        end
        return _simp_scan_document!(roots, callable_names, x, !names && _simp_name_map(k))
    end
end

_simp_has_pending_call(v, callable_names, seen) = false
_simp_has_pending_call(v::AbstractVector, callable_names, seen) =
    any(x -> _simp_has_pending_call(x, callable_names, seen), v)
function _simp_has_pending_call(v::AbstractDict, callable_names, seen)
    haskey(seen, v) && return false
    seen[v] = nothing
    get(v, "op", nothing) in callable_names && return true
    return any(v) do (k, x)
        if k == "bindings" && x isa AbstractDict
            return any(b -> _simp_has_pending_call(b, callable_names, seen), values(x))
        end
        return (k in _OPERAND_FIELDS || k in _OPERAND_LIST_FIELDS || k == "regions") &&
            _simp_has_pending_call(x, callable_names, seen)
    end
end

_simplify_json(s::_Simplifier, v, names = false) = v
_simplify_json(s::_Simplifier, v::AbstractVector, names = false) = Any[_simplify_json(s, x) for x in v]
function _simplify_json(s::_Simplifier, v::AbstractDict, names = false)
    !names && _simp_isnode(s, v) && return _simp_walk(s, v, true)
    return OrderedDict{String, Any}(
        String(k) => (
            !names && (k == "match" || k in _DOCUMENT_FREE_KEYS) ? x :
                _simplify_json(s, x, !names && _simp_name_map(k))
        ) for (k, x) in v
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
