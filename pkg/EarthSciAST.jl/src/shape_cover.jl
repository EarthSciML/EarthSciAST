# Whether what defines an arrayed unknown covers its declared shape (esm-spec
# §6.3 `shape`, §4.3.1, §11.4.3), and whether an `output_idx` names each of its
# symbols once (§4.3.1).
#
# region_cover.jl reads the left-hand sides of the equations writing an unknown
# and counts a whole-variable one (`u`, `D(u)`) as covering everything. This
# file reads the right-hand side of such an equation: an array it builds has
# extents of its own, and they must be the declared ones. Checked at flatten by
# `_shape_cover_refusal` and by `validate`. Mirrors Rust's `shape_cover`.

# An array whose extents are not the declared ones. `covered` holds the
# inclusive positions it covers on each axis.
struct _ShapeMismatch
    declared::Vector{Int}
    covered::Vector{Tuple{Int, Int}}
end

_shape_mismatch_details(m::_ShapeMismatch, name, shape) = Dict{String, Any}(
    "variable" => name, "result_shape" => collect(String, shape),
    "declared_extents" => m.declared, "covered" => [[lo, hi] for (lo, hi) in m.covered]
)

function _shape_mismatch_text(m::_ShapeMismatch, name, shape, initial::Bool)
    covered = join(("$lo:$hi" for (lo, hi) in m.covered), ", ")
    what, rule = initial ?
        (
            "its initial condition",
            "an initial condition sets elements of its declared shape only (esm-spec §11.4.3)",
        ) :
        (
            "the right-hand side defining it",
            "each axis has the declared extent or one element, and only trailing axes may be " *
            "left out (esm-spec §6.3, §4.3.4)",
        )
    return "'$name' declares shape [$(join(shape, ", "))] with extents " *
        "[$(join(m.declared, ", "))], but $what covers [$covered]; $rule"
end

"""
What a template application binds to one parameter, as far as the cover reads
it: the mismatch it has as a whole initial condition and as an operand (`nothing`
for a binding that covers), and the index set it names. The mismatches are kept
by value because a refusal shows their extents.
"""
struct _CoverParam
    whole::Union{_ShapeMismatch, Nothing}
    operand::Union{_ShapeMismatch, Nothing}
    set::Union{String, Nothing}
end

# The body being read: its parameters, and the operands already read without a
# mismatch (a loaded expression shares its repeated subtrees).
struct _CoverFrame
    params::Dict{String, _CoverParam}
    clean::Base.IdSet{Any}
end
_CoverFrame(params = Dict{String, _CoverParam}()) = _CoverFrame(params, Base.IdSet{Any}())

# What of a frame decides the result of reading a body in it, by value. With `p`
# parameters and `c` distinct contributions in the document a body is read in at
# most `c^p` frames, whatever the depth. An argument that covers contributes
# `nothing`, so more than one frame takes arguments that do not cover, or that
# name index sets; a document reaches the bound only by passing several of those
# on in many orders, and is accepted if no value path reads them (a table that a
# definition reads through `index`).
function _cover_key(params::Dict{String, _CoverParam})
    sig(m) = m === nothing ? nothing : (m.declared, m.covered)
    return Set(Any[(k, sig(p.whole), sig(p.operand), p.set) for (k, p) in params])
end

_is_singleton_index(s) = s isa Integer && s == 1

"""
    _shape_cover_mismatch(rhs, shape, initial, size, ctx) -> Union{_ShapeMismatch, Nothing}

The first array on the value path of `rhs` whose extents are not those of the
declared `shape`; `nothing` when there is none or an extent is unknown. `size`
gives an index set's extent or `nothing`; `ctx` (an [`_ElementwiseContext`](@ref))
holds the definitions of the template references read.

The value path is `rhs` itself, the operands of its elementwise operators, and
the body of a definition it applies. An aggregation over distinct index sets is
placed by name (esm-spec §4.3.4 rule 1), so it covers the shape in any order and
repeats along the axes it leaves out; one the shape lacks is refused where it is
placed ([`_place_named_producers`](@ref)). Any other array, a `makearray` and a
literal one included, is placed by position: it has the declared extents, or one
element on an axis, along which it repeats, and may leave out trailing axes (§4.3.4
rule 2). As a whole initial condition (`initial`) it lies within them.

A definition is read once for each distinct contribution of its parameters
([`_CoverParam`](@ref)): a chain of definitions that each apply the next twice
has `2^depth` paths. `bodies` holds the result of each such reading.
"""
function _shape_cover_mismatch(
        rhs::ASTExpr, shape, initial::Bool, size, ctx;
        bodies = Dict{Any, Union{_ShapeMismatch, Nothing}}()
    )
    (shape === nothing || isempty(shape)) && return nothing
    axes = collect(String, shape)
    declared = Union{Int, Nothing}[size(a) for a in axes]
    find(e, operand, frame) = nothing
    function find(e::VarExpr, operand, frame)
        # A parameter of the definition is what the application binds to it.
        p = get(frame.params, e.name, nothing)
        return p === nothing ? nothing : operand ? p.operand : p.whole
    end
    function param(v, operand, frame)
        # Below an operand everything is one.
        whole = operand ? nothing : find(v, false, frame)
        set = v isa VarExpr ? _bound_index_set(v.name, frame) : nothing
        named = set !== nothing && (set in axes || size(set) !== nothing)
        return _CoverParam(whole, find(v, true, frame), named ? set : nothing)
    end
    function find(e::OpExpr, operand, frame)
        if e.op == "apply_operator"
            t = _ew_template(ctx, e.name)
            t === nothing && return nothing
            params = Dict{String, _CoverParam}()
            e.bindings === nothing ||
                foreach(((k, v),) -> params[String(k)] = param(v, operand, frame), pairs(e.bindings))
            key = (e.name, operand, _cover_key(params))
            haskey(bodies, key) || (bodies[key] = find(last(t), operand, _CoverFrame(params)))
            return bodies[key]
        end
        if _is_faq_op(e.op)
            spans = _producer_spans(e, axes, size, frame; cells = initial && !operand)
            return spans === nothing ? nothing : _compare_spans(spans, declared, initial, operand)
        end
        covered = _assembled_extents(e)
        covered === nothing ||
            return _compare_spans(Any[(1, n) for n in covered], declared, initial, operand)
        _is_elementwise_node(e) || return nothing
        for a in e.args
            a in frame.clean && continue
            m = find(a, true, frame)
            m === nothing || return m
            a isa OpExpr && push!(frame.clean, a)
        end
        return nothing
    end
    return find(rhs, !initial, _CoverFrame())
end

# The extents of an array written out in place, a `makearray` (esm-spec §4.3.2) or
# a literal array: it covers `1:n` on each axis. `nothing` for any other node, a
# scalar literal, and extents that are not known yet.
function _assembled_extents(e::ASTExpr)::Union{Nothing, Vector{Int}}
    e isa OpExpr || return nothing
    extents = e.op == "makearray" ? _makearray_extents(e) :
        e.op == "const" ? _literal_extents(e.value) : nothing
    return extents === nothing || isempty(extents) ? nothing : extents
end

# The extents of a literal array's nested lists, `nothing` when ragged.
function _literal_extents(value)::Union{Nothing, Vector{Int}}
    value isa AbstractArray || return Int[]
    ndims(value) == 1 || return collect(Int, size(value))
    inner = [_literal_extents(item) for item in value]
    any(ext -> ext === nothing || ext != first(inner), inner) && return nothing
    return isempty(inner) ? [0] : Int[length(value); first(inner)]
end

"""
    _cells_set(value, axes, size) -> ASTExpr

`value`, the whole right-hand side of an initial condition, as an aggregation
over the cells it covers when it is a literal array, or a `makearray` that is
shorter than `axes`: it sets those cells (esm-spec §11.4.3), as an aggregation
over inline intervals does.
"""
function _cells_set(value::ASTExpr, axes::Vector{String}, size)
    covered = _assembled_extents(value)
    (covered === nothing || length(covered) != length(axes)) && return value
    # The build reads no whole literal array as an initial condition.
    value.op == "const" ||
        any(((n, axis),) -> n < something(size(axis), n), zip(covered, axes)) || return value
    syms = ["_$(d)_$axis" for (d, axis) in enumerate(axes)]
    return OpExpr(
        "faq", ASTExpr[]; output_idx = Any[syms...],
        ranges = Dict{String, Any}(s => [1, n] for (s, n) in zip(syms, covered)),
        expr_body = OpExpr("index", ASTExpr[value, (VarExpr(s) for s in syms)...])
    )
end

# The positions the `faq` `e` covers on each output axis: `(lo, hi)`,
# `:repeats` for a singleton output index, `:unknown` for a range without an
# extent here. `nothing` when `e` is not placed by position.
function _producer_spans(e::OpExpr, shape::Vector{String}, size, frame; cells::Bool)
    outs = e.output_idx
    (outs === nothing || isempty(outs) || _first_repeated_index(outs) !== nothing) && return nothing
    # A value-invention node's extent is the count of the values it finds.
    (e.distinct === true || (e.expr_body isa OpExpr && e.expr_body.op == "distinct")) &&
        return nothing
    sets = _producer_index_sets(e)
    if sets !== nothing
        sets = String[_bound_index_set(s, frame) for s in sets]
        allunique(sets) && (allunique(shape) || issubset(sets, shape)) && return nothing
    end
    return Any[_output_span(e, s, size, frame; cells) for s in outs]
end

# An index set a definition's parameter names is the one bound to it.
function _bound_index_set(set::String, frame::_CoverFrame)
    p = get(frame.params, set, nothing)
    return p === nothing || p.set === nothing ? set : p.set
end

# A stepped range has one element per value, numbered `1:n` (esm-spec §4.3.1);
# with `cells`, the whole right-hand side of an initial condition, it sets the
# cells its values name.
function _output_span(e::OpExpr, sym, size, frame; cells::Bool)
    _is_singleton_index(sym) && return :repeats
    r = (sym isa AbstractString && e.ranges !== nothing) ? get(e.ranges, String(sym), nothing) : nothing
    if r isa IndexSetRef
        n = isempty(r.of) ? size(_bound_index_set(String(r.from), frame)) : nothing
        return n === nothing ? :unknown : (1, n)
    end
    (r isa AbstractVector && _is_const_int_range(r)) || return :unknown
    length(r) == 2 && return (Int(r[1]), Int(r[2]))
    (length(r) == 3 && r[2] != 0) || return :unknown
    r[2] == 1 && return (Int(r[1]), Int(r[3]))
    values = Int(r[1]):Int(r[2]):Int(r[3])
    return cells && !isempty(values) ? extrema(values) : (1, length(values))
end

function _compare_spans(spans, declared, initial::Bool, operand::Bool)
    function differs(span, want)
        (span isa Tuple && want !== nothing) || return false
        lo, hi = span
        extent = max(hi - lo + 1, 0)
        operand && return extent != want && extent != 1
        return initial ? extent > 0 && (lo < 1 || hi > want) : extent != want
    end
    fits = length(spans) == length(declared) || (operand && length(spans) < length(declared))
    fits && !any(((s, w),) -> differs(s, w), zip(spans, declared)) && return nothing
    (any(isnothing, declared) || :unknown in spans) && return nothing
    return _ShapeMismatch(
        Int[declared...], Tuple{Int, Int}[s === :repeats ? (1, 1) : s for s in spans]
    )
end

# The first symbol an `output_idx` names twice, or `nothing` (`1` is a singleton
# axis, not a symbol).
function _first_repeated_index(outs)
    seen = Set{String}()
    for s in outs
        s isa AbstractString || continue
        s in seen && return String(s)
        push!(seen, String(s))
    end
    return nothing
end

# An unresolved parameter, known by its position, so that a literal in a callee
# is never taken for a parameter of its caller.
struct _OpenAxis
    position::Int
end

# What an output index is: a symbol, a singleton axis or an unresolved parameter.
# `nothing` is a parameter bound to what names no axis.
const _OutputAxis = Union{String, Int, _OpenAxis, Nothing}
const _OutputAxisBindings = Dict{String, _OutputAxis}
const _OutputFault = @NamedTuple{code::String, symbol::String, text::String}

# The output indices of a `faq`, and which symbols it has ranges for. A value
# invention's axis is over what it finds, so it needs no range.
struct _OutputIndices
    symbols::Vector{_OutputAxis}
    ranged::Set{String}
    invents::Bool
end

function _OutputIndices(e::OpExpr)
    symbols = _OutputAxis[]
    if e.output_idx !== nothing
        for s in e.output_idx
            push!(symbols, s isa AbstractString ? String(s) : 1)
        end
    end
    body = e.expr_body
    return _OutputIndices(
        symbols,
        e.ranges === nothing ? Set{String}() : Set{String}(keys(e.ranges)),
        e.key !== nothing || e.distinct === true || (body isa OpExpr && body.op == "distinct")
    )
end

"""
    _output_index_faults(o::_OutputIndices, axes = o.symbols) -> Vector{_OutputFault}

What is wrong with the output indices `o` (esm-spec §4.3.1): a symbol named twice, and
the first one with no range, which a value invention may have. `axes` gives what each
stands for where `o` is in the body of a definition.
"""
function _output_index_faults(o::_OutputIndices, axes::Vector{_OutputAxis} = o.symbols)
    # An unresolved parameter goes by its own name.
    names = String[]
    for (axis, symbol) in zip(axes, o.symbols)
        shown = axis isa _OpenAxis ? symbol : axis
        push!(names, shown isa String ? shown : "1")
    end
    faults = _OutputFault[]
    function fault!(code, i, problem)
        text = "output_idx [$(join(names, ", "))] names the symbol '$(names[i])'$problem (esm-spec §4.3.1)"
        push!(faults, _OutputFault((code, names[i], text)))
        return nothing
    end
    seen = Set{Union{String, _OpenAxis}}()
    for (i, axis) in enumerate(axes)
        axis isa Union{String, _OpenAxis} || continue
        if axis in seen
            fault!(
                ERROR_CODES.REPEATED_OUTPUT_INDEX, i,
                " more than once; a symbol names one loop, so each output axis needs its own"
            )
            break
        end
        push!(seen, axis)
    end
    missing_range = findfirst(axis -> axis isa String && !(axis in o.ranged), axes)
    missing_range === nothing || o.invents || fault!(
        ERROR_CODES.OUTPUT_INDEX_WITHOUT_RANGE, missing_range,
        ", which has no `ranges` entry; give the range of every output axis"
    )
    return faults
end

# The state of the check of the output indices of one system. `naming` holds, per
# definition, its parameters that name an output index, there or in a definition it
# calls: only these tell two calls of it apart.
struct _OutputCheck{C}
    ctx::C
    naming::Dict{String, Set{String}}
    checked::Set{Tuple{String, _OutputAxisBindings}}
end

_OutputCheck(ctx) =
    _OutputCheck(ctx, Dict{String, Set{String}}(), Set{Tuple{String, _OutputAxisBindings}}())

function _naming_params(check::_OutputCheck, name::String, params::Vector{String}, body::ASTExpr)
    haskey(check.naming, name) && return check.naming[name]
    check.naming[name] = Set{String}()
    names = Set{String}()
    foreach_subexpr_once(body) do x
        x isa OpExpr || return nothing
        if _is_faq_op(x.op)
            x.output_idx === nothing || union!(names, String[s for s in x.output_idx if s isa AbstractString])
        elseif x.op == "apply_operator" && x.name !== nothing && x.bindings !== nothing
            t = _ew_template(check.ctx, x.name)
            t === nothing && return nothing
            for p in _naming_params(check, x.name, t...)
                b = get(x.bindings, p, nothing)
                b isa VarExpr && push!(names, b.name)
            end
        end
        nothing
    end
    return check.naming[name] = intersect!(names, params)
end

# The first fault in `e` and in the definitions it calls. `env` gives what each
# parameter of the body `e` stands for.
function _output_fault(e::ASTExpr, check::_OutputCheck, env::_OutputAxisBindings)
    found = Ref{Union{Nothing, _OutputFault}}(nothing)
    foreach_subexpr_once(e) do x
        (found[] === nothing && x isa OpExpr) || return nothing
        if _is_faq_op(x.op)
            o = _OutputIndices(x)
            axes = _OutputAxis[s isa String ? get(env, s, s) : s for s in o.symbols]
            any(isnothing, axes) && return nothing
            faults = _output_index_faults(o, axes)
            isempty(faults) || (found[] = first(faults))
        elseif x.op == "apply_operator" && x.name !== nothing
            t = _ew_template(check.ctx, x.name)
            t === nothing && return nothing
            params, body = t
            bindings = _OutputAxisBindings()
            for p in _naming_params(check, x.name, params, body)
                b = x.bindings === nothing ? nothing : get(x.bindings, p, nothing)
                bindings[p] = b isa VarExpr ? get(env, b.name, b.name) :
                    b isa IntExpr ? Int(b.value) : nothing
            end
            key = (x.name, bindings)
            if !(key in check.checked)
                push!(check.checked, key)
                found[] = _output_fault(body, check, bindings)
            end
        end
        nothing
    end
    return found[]
end

"""
    _shape_cover_refusal(st::FlattenState) -> Union{FlattenRefusal, Nothing}

The refusal of an `output_idx` that names a symbol twice or one without a range
(`repeated_output_index`, `output_index_without_range`, esm-spec §4.3.1), or of a
definition, a `D(u)` right-hand side or a solved initial condition that does not
cover the declared shape (`array_shape_mismatch`, §6.3, §11.4.3).

Reads the equations as they stand before the elementwise lift
(`_lift_elementwise_applications_flat!`): a lifted right-hand side is a `faq`
over the declared shape whatever its body holds, so an array of another extent
inside it would go unseen.
"""
function _shape_cover_refusal(st::FlattenState)
    equations = _pool_equations(st.equations)
    ctx = _ElementwiseContext(isempty(st.template_registry) ? nothing : st.template_registry)
    check = _OutputCheck(ctx)
    function outputs(site, e::ASTExpr, params::Vector{String} = String[])
        env = _OutputAxisBindings(p => _OpenAxis(i) for (i, p) in enumerate(params))
        found = _output_fault(e, check, env)
        if found !== nothing
            return FlattenRefusal(found.code, "[$(found.code)] $(site()): $(found.text)")
        end
        return nothing
    end
    for eqs in (equations, st.init_equations), eq in eqs, e in (eq.lhs, eq.rhs)
        r = outputs(() -> "the equation of $(_ic_text(eq.lhs))", e)
        r === nothing || return r
    end
    for (name, e) in st.field_ics
        r = outputs(() -> "the initial condition of $name", e)
        r === nothing || return r
    end
    for name in keys(st.template_registry)
        t = _ew_template(ctx, name)
        r = t === nothing ? nothing : outputs(() -> "the definition `$name`", last(t), first(t))
        r === nothing || return r
    end
    sizes = _index_set_sizes(st.index_sets)
    size(s) = get(sizes, s, nothing)
    function short(name, e, initial)
        v = get(st.states, name, get(st.observeds, name, nothing))
        shape = v === nothing ? nothing : v.shape
        m = _shape_cover_mismatch(e, shape, initial, size, ctx)
        m === nothing && return nothing
        code = ERROR_CODES.ARRAY_SHAPE_MISMATCH
        return FlattenRefusal(code, "[$code] $(_shape_mismatch_text(m, name, shape, initial))")
    end
    for eq in equations
        name = _equation_target(eq.lhs)
        r = name === nothing ? nothing : short(name, eq.rhs, false)
        r === nothing || return r
    end
    for (name, e) in st.field_ics
        r = short(name, e, true)
        r === nothing || return r
    end
    # An equation of the initialization system in solved form gives its unknown's
    # starting value too.
    for eq in st.init_equations
        left = _ic_lhs_variable(eq.lhs)
        name = left === nothing ? _ic_lhs_variable(eq.rhs) : left
        name === nothing && continue
        r = short(name, left === nothing ? eq.lhs : eq.rhs, true)
        r === nothing || return r
    end
    return nothing
end

"""
    _place_initial_value(e, name, shape, sizes) -> ASTExpr

The value of an initial condition of `name` with its aggregations in `name`'s
frame (esm-spec §11.4.3, §4.3.4 rule 1): on the axes their index sets name, and
repeated along the others and along singletons, as in an equation's right-hand
side. An array written out in place becomes an aggregation over the cells it sets
([`_cells_set`](@ref)); `sizes` holds the index-set sizes. Done at flatten, so
that every reader of the system sees one box per axis.
"""
function _place_initial_value(e::ASTExpr, name, shape, sizes)
    (shape === nothing || isempty(shape)) && return e
    axes = collect(String, shape)
    return _place_named_producers(
        _cells_set(e, axes, s -> get(sizes, s, nothing)), String(name), axes
    )
end

# An equation of the initialization system in solved form (`ic(u) ~ e`, `e`
# reading starting values), with `e` in `u`'s frame too.
function _place_solved_form(eq::Equation, role, shape_of, sizes)
    role.target === nothing && return eq
    flipped = _ic_lhs_variable(eq.lhs) != role.target
    value = flipped ? eq.lhs : eq.rhs
    placed = _place_initial_value(value, role.target, shape_of(role.target), sizes)
    placed === value && return eq
    return flipped ? Equation(placed, eq.rhs; _comment = eq._comment) :
        Equation(eq.lhs, placed; _comment = eq._comment)
end

# The `validate` check of the same rule, for one component's equations. A
# template reference is opaque here and an axis without a load-time extent is
# skipped; flatten checks both.
function _check_declared_shape_cover!(
        errors::Vector{StructuralError}, file::EsmFile, model::Model, path::String
    )
    size(s) = _load_time_extent(file, s)
    for (i, eq) in enumerate(model.equations)
        role = _ic_role(eq)
        initial = role.kind !== :dynamics
        name = initial ? role.target : _equation_target(eq.lhs)
        var = name === nothing ? nothing : get(model.variables, name, nothing)
        var === nothing && continue
        rhs = initial ? role.oriented.rhs : eq.rhs
        m = _shape_cover_mismatch(rhs, var.shape, initial, size, nothing)
        m === nothing && continue
        _report!(
            errors, ERROR_CODES.ARRAY_SHAPE_MISMATCH,
            _pointer(path, "equations", i, rhs === eq.rhs ? "rhs" : "lhs"),
            _shape_mismatch_text(m, "$(_component_scope(path)).$name", var.shape, initial),
            _shape_mismatch_details(m, name, var.shape)
        )
    end
    return errors
end
