# ============================================================
# The power-lowering document pass (esm-libraries-spec §2.5.14, "Power lowering")
# ============================================================
#
# A `^` node whose exponent is a numeric literal `c` with `2c` an integer and
# `1 <= |2c| <= 8` (so `c` is one of ±1/2, ±1, ±3/2, …, ±4) is replaced by
# multiplications, a division, a square root and an absolute value, in one
# fixed form per exponent. Every operation of the form is correctly rounded and
# an n-ary `*` is the left fold of its operands (esm-spec §4.2), so every
# backend of every binding computes the same bits for the rewritten tree.
#
# With `m = |c|`, `n = floor(m)`, `r = x` when `c > 0` and `r = 1/x` when
# `c < 0`, and `P` the product of `n` copies of `r` (`r` itself when `n = 1`):
#
#   integer c        P
#   c = n + 1/2      abs(P * sqrt(x)), or abs(sqrt(x)) when n = 0
#   c = -(n + 1/2)   abs(P / sqrt(x)), or abs(1 / sqrt(x)) when n = 0
#
# The base is repeated as written (the language cannot name a value inside an
# expression); the copies are one object, which the native compiler's
# interning and common-subexpression slots evaluate once where the base occurs
# outside a lazily evaluated `ifelse` branch.
#
# The pass runs on the flattened system of every prepared run
# (`_prepare_run`), so every build route evaluates the rewritten tree, and so
# does every program built later from the prepared run. `lower_powers` is the
# same rewrite over a document's JSON, which the conformance corpus
# (`tests/conformance/power_lowering/`) pins.

# The largest `|2c|` the pass rewrites: `|c| <= 4`.
const _POWER_LOWERING_MAX_TWICE = 8.0

# `(reciprocal, n, half)` for `x ^ c`, or `nothing` when the pass leaves the
# power to `^`.
function _power_form(c::Real)
    c isa Bool && return nothing
    twice = 2.0 * Float64(c)
    (isfinite(twice) && isinteger(twice) && twice != 0.0) || return nothing
    abs(twice) <= _POWER_LOWERING_MAX_TWICE || return nothing
    m = abs(Float64(c))
    return (reciprocal = c < 0, n = Int(trunc(m)), half = !isinteger(m))
end

"""
    lowers_exponent(c) -> Bool

Whether the power-lowering pass (esm-libraries-spec §2.5.14) rewrites a power
whose exponent is the literal `c`.
"""
lowers_exponent(c::Real) = _power_form(c) !== nothing

_power_const_array(x) = false
_power_const_array(x::OpExpr) = x.op == "const" && x.value isa AbstractVector
_power_const_array(x::AbstractDict) =
    get(x, "op", nothing) == "const" && get(x, "value", nothing) isa AbstractVector

# The rewritten tree of `x ^ c` for `form`, from a node constructor
# `op(name, operands)`, the literal one, and a scalar const node for one.
function _lowered_power(x, form, op::F, one::O, const_one::C) where {F, O, C}
    if form.n == 1 && !form.reciprocal && !form.half && _power_const_array(x)
        # Canonicalization retains the const node as a product operand.
        return op("*", Any[x, const_one()])
    end
    r = form.reciprocal ? op("/", Any[one(), x]) : x
    integer_part = form.n == 0 ? nothing : form.n == 1 ? r : op("*", Any[r for _ in 1:form.n])
    form.half || return integer_part
    root = op("sqrt", Any[x])
    joined = integer_part === nothing ?
        (form.reciprocal ? op("/", Any[one(), root]) : root) :
        op(form.reciprocal ? "/" : "*", Any[integer_part, root])
    return op("abs", Any[joined])
end

_typed_power_op(name, args) = OpExpr(String(name), ASTExpr[a for a in args])

# The literal value of an exponent operand, or `nothing`.
_power_literal(e::NumExpr) = e.value
_power_literal(e::IntExpr) = e.value
_power_literal(::ASTExpr) = nothing

_repeats_power_base(form) = form.n > 1 || (form.half && form.n > 0)

_has_power_base_id(::ASTExpr) = false
function _has_power_base_id(e::OpExpr)
    found = e.id !== nothing
    foreach_child(c -> (found = found || _has_power_base_id(c)), e)
    return found
end

_json_has_power_base_id(v) = false
_json_has_power_base_id(v::AbstractVector) = any(_json_has_power_base_id, v)
_json_has_power_base_id(v::AbstractDict) =
    (haskey(v, "op") && haskey(v, "id")) || any(_json_has_power_base_id, values(v))

# `e` with every power the pass rewrites rewritten, innermost first. `memo`
# maps each rewritten node to its result by identity, so a shared sub-tree is
# rewritten once and stays shared; `fired` counts the powers rewritten.
_lower_powers_expr(e::ASTExpr, memo::IdDict{Any, ASTExpr}, fired::Ref{Int}) = e
function _lower_powers_expr(e::OpExpr, memo::IdDict{Any, ASTExpr}, fired::Ref{Int})
    hit = get(memo, e, nothing)
    hit === nothing || return hit
    mapped = map_children(c -> _lower_powers_expr(c, memo, fired), e)
    out = mapped
    if mapped isa OpExpr && mapped.op == "^" && length(mapped.args) == 2 &&
            mapped.id === nothing && mapped.expect_cadence === nothing
        c = _power_literal(mapped.args[2])
        form = c === nothing ? nothing : _power_form(c)
        if form !== nothing && (!_repeats_power_base(form) || !_has_power_base_id(e.args[1]))
            fired[] += 1
            const_one = () -> OpExpr("const", ASTExpr[]; value = 1)
            out = _lowered_power(mapped.args[1], form, _typed_power_op, () -> IntExpr(1), const_one)
        end
    end
    memo[e] = out
    return out
end

"""
    lower_powers(doc) -> (rewritten, fired)

The power-lowering pass over a document's JSON (esm-libraries-spec §2.5.14,
"Power lowering"): every `^` node of `doc`, wherever it sits, whose exponent is
a literal the pass rewrites, replaced by its rewritten form, innermost first.
Returns the rewritten document and how many powers were rewritten. `doc` is
not changed; a document with nothing to rewrite comes back equal to it.
"""
function lower_powers(doc)
    fired = Ref(0)
    return (_lower_powers_json(doc, fired), fired[])
end

_lower_powers_json(v, fired::Ref{Int}) = v
_lower_powers_json(v::AbstractVector, fired::Ref{Int}) = Any[_lower_powers_json(x, fired) for x in v]
function _lower_powers_json(v::AbstractDict, fired::Ref{Int})
    mapped = OrderedDict{String, Any}(String(k) => _lower_powers_json(x, fired) for (k, x) in v)
    if get(mapped, "op", nothing) == "^" && !any(k -> haskey(mapped, k), EXPRESSION_NODE_ANNOTATIONS)
        args = get(mapped, "args", nothing)
        if args isa AbstractVector && length(args) == 2 && args[2] isa Real && !(args[2] isa Bool)
            form = _power_form(args[2])
            if form !== nothing && (!_repeats_power_base(form) || !_json_has_power_base_id(args[1]))
                fired[] += 1
                # Each operand a copy of its own, so no two places of the
                # document share one mutable object.
                op = (name, a) -> OrderedDict{String, Any}("op" => name, "args" => Any[deepcopy(x) for x in a])
                const_one = () -> OrderedDict{String, Any}("op" => "const", "args" => Any[], "value" => 1)
                return _lowered_power(args[1], form, op, () -> 1, const_one)
            end
        end
    end
    return mapped
end

# `flat` with every expression and every operator-definition body of its
# template registry rewritten (esm-libraries-spec §2.5.14), and how many powers
# were rewritten.
function _lower_powers_flattened(flat::FlattenedSystem)
    memo = IdDict{Any, ASTExpr}()
    fired = Ref(0)
    f = e -> _lower_powers_expr(e, memo, fired)
    equations, contributions = _rewrite_flat_equations(f, flat)
    registry = OrderedDict{String, Any}()
    for (name, body) in flat.template_registry
        registry[name] = _lower_powers_json(body, fired)
    end
    guesses = OrderedDict{String, Any}(
        k => (g isa ASTExpr ? f(g) : g) for (k, g) in flat.guesses
    )
    lowered = FlattenedSystem(
        flat;
        equations = equations,
        equation_contributions = contributions,
        initialization_equations = _map_equation_sides(f, flat.initialization_equations),
        field_ics = Pair{String, ASTExpr}[name => f(rhs) for (name, rhs) in flat.field_ics],
        guesses = guesses,
        continuous_events = _map_event_exprs(f, flat.continuous_events),
        discrete_events = _map_event_exprs(f, flat.discrete_events),
        state_variables = _map_variable_sites(f, flat.state_variables),
        parameters = _map_variable_sites(f, flat.parameters),
        observed_variables = _map_variable_sites(f, flat.observed_variables),
        template_registry = registry,
    )
    return lowered, fired[]
end

# `prep` with the pass applied when the open build runs it and it has not run
# on `prep` already (a prepared run handed back to `_prepare_run`).
function _lower_powers_prepared(prep::PreparedRun)
    prep.lowered_powers === nothing || return prep
    _pass_on(_pass_switches_now(), "power_lowering") || return prep
    flat, fired = _lower_powers_flattened(prep.flat)
    return PreparedRun(flat, prep.coordinates, prep.solver, prep.coupling_reads, prep.file, fired)
end
