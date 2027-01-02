# Shares of a total (API_SPEC §5.8, "Shares of a total"): the 0-d states of an
# operator whose lanes are over index sets.
#
# A 0-d state whose rule is a total over the lane sets has one term per cell.
# The lane build gives the state the shape of the lane sets and its rule becomes
# the same expression with each total read, as an array over the lane sets, at
# the cell: `D(E) = faq{[], i, j; e}` becomes
# `D(E[a, b]) = index(faq{[i, j], i, j; e}, a, b)`. A 0-d state of zero rows that
# other rules read gets the shape of the first lane set, and a bare read of it is
# a read at the lane, as one of a 0-d observed of the time is. The rest of the
# lane build applies to both unchanged, and refuses what reads another cell.
# placed.jl does the same for the array states that do not fit the lanes.

# The loop a share's rule runs over along the lane set `s`.
_share_loop(s::String) = "__share_" * s

# Why an expression is no total over the lane sets.
struct _NotATotal <: EarthSciASTError
    why::String
end

struct _Totals
    sets::Vector{String}
    ext::Dict{String, Int}
    axes::Dict{String, Vector{String}}   # array → the index set of each axis
    defs::Dict{String, ASTExpr}          # the 0-d observeds
    by_cell::Set{String}                 # array states and the observeds that read one
    varying::Set{String}
    shared::Dict{String, ASTExpr}        # one definition per observed total
    arrays::Dict{String, Equation}       # the array observeds of one equation
    declared::Dict{String, Vector{String}}   # array → the index sets it is declared over
end

# The equation of each array observed in `eqs` that has one.
function _array_definitions(eqs, axes)
    out, twice = Dict{String, Equation}(), Set{String}()
    for eq in eqs
        (_d_target(eq.lhs) === nothing && !_is_ic_node(eq.lhs)) || continue
        n = _lane_def_name(eq.lhs)
        (n === nothing || isempty(get(axes, n, String[]))) && continue
        haskey(out, n) && push!(twice, n)
        out[n] = eq
    end
    return filter!(kv -> !(first(kv) in twice), out)
end

function _Totals(
        sets, ext, defs::Dict{String, ASTExpr}, arrays, axes, held, inputs,
        eqs = Equation[], declared = Dict{String, Vector{String}}()
    )
    scalars = Dict{String, ASTExpr}(n => d for (n, d) in defs if isempty(get(axes, n, String[])))
    varying = union(Set(["t"]), held, inputs)
    union!(varying, _lane_readers(defs, varying))
    T = _Totals(
        sets, ext, axes, scalars, copy(arrays), varying, Dict{String, ASTExpr}(),
        _array_definitions(eqs, axes), declared
    )
    for (n, d) in defs
        _varying_reduction(T, d) && push!(T.by_cell, n)
    end
    union!(T.by_cell, _lane_readers(defs, T.by_cell))
    return T
end

# A grid reduction retained in a factor would run once per lane.
function _varying_reduction(T::_Totals, e)
    e isa OpExpr || return false
    if _is_faq_op(e.op) && e.ranges !== nothing && _anyof(in(T.varying), _referenced_var_names(e))
        outs = _output_idx_strings(e)
        read = nothing
        for (i, r) in e.ranges
            i in outs && continue
            _lane_range_set(r) in T.sets && return true
            if r isa AbstractVector && length(r) == 2
                read === nothing && (read = _share_loop_axes(T, e; indirect = true))
                haskey(read, i) && any(in(T.sets), read[i]) && return true
                lo, hi = _lane_int(r[1]), _lane_int(r[2])
                lo !== nothing && hi !== nothing && any(s -> T.ext[s] == hi - lo + 1, T.sets) && return true
            end
        end
    end
    return any(c -> _varying_reduction(T, c), child_exprs(e))
end

_share_uniform(T::_Totals, e) = !_anyof(in(T.by_cell), _referenced_var_names(e)) && !_varying_reduction(T, e)

# The lane's share of `e`: `e` with each total read at the lane's cell.
function _share(T::_Totals, e::ASTExpr)
    _lane_is_zero(e) && return e
    if e isa VarExpr
        n = (e::VarExpr).name
        d = get(T.defs, n, nothing)
        d === nothing && throw(_NotATotal("'$n' is not a total"))
        get!(T.shared, n) do
            try
                _share(T, d)
            catch err
                err isa _NotATotal || rethrow()
                throw(_NotATotal("in '$n', $(err.why)"))
            end
        end
        return OpExpr("index", ASTExpr[VarExpr(_share_loop(n)); ASTExpr[VarExpr(_share_loop(s)) for s in T.sets]])
    end
    e isa OpExpr || throw(_NotATotal("a term is a constant, which no cell owns"))
    o = e::OpExpr
    _is_faq_op(o.op) && return _share_total(T, o)
    n = length(o.args)
    over = if o.op == "+" || o.op == "-"
        collect(1:n)
    elseif o.op == "*"
        own = [k for k in 1:n if !_share_uniform(T, o.args[k])]
        length(own) > 1 &&
            throw(_NotATotal("more than one factor of a product depends on the cells"))
        # Where every factor is the same in every lane, the first that is a
        # total is the one the cells share.
        isempty(own) && (own = [k for k in 1:n if _is_total(T, o.args[k])][1:min(end, 1)])
        isempty(own) && throw(_NotATotal("no factor of a product is a total"))
        own
    elseif o.op == "/" && n == 2
        _share_uniform(T, o.args[2]) || throw(_NotATotal("a divisor depends on the cells"))
        [1]
    elseif o.op == "ifelse" && n == 3
        _share_uniform(T, o.args[1]) || throw(_NotATotal("a condition depends on the cells"))
        [2, 3]
    else
        throw(_NotATotal("`$(o.op)` of totals is not a total"))
    end
    return reconstruct(
        o; args = ASTExpr[k in over ? _share(T, a) : a for (k, a) in enumerate(o.args)]
    )
end

function _is_total(T::_Totals, e)
    try
        _share(T, e)
        return true
    catch err
        err isa _NotATotal || rethrow()
        return false
    end
end

# The term of the scalar `faq` `F` at the lane's cell.
function _share_total(T::_Totals, F::OpExpr)
    isempty(_output_idx_strings(F)) || throw(_NotATotal("an array is not a total"))
    return _total_over(T, F, T.sets, _share_loops(T, F, T.sets))
end

# The term of the sum `F` at the lane's cell along `sets`, over which its loops
# `loops` run.
function _total_over(T::_Totals, F::OpExpr, sets, loops)
    oplus, _ = _aggregate_oplus_identity(F.semiring, F.reduce)
    oplus == "+" || throw(_NotATotal("a reduction is not a sum"))
    _lane_faq_fields_ok(F) || throw(_NotATotal("a sum " * _LANE_FAQ_FIELDS_REFUSAL))
    array = reconstruct(F; output_idx = Any[loops...])
    return OpExpr("index", ASTExpr[array; ASTExpr[VarExpr(_share_loop(s)) for s in sets]])
end

# The loop of the sum `F` that runs over each lane set in `sets`, whole. A loop `from` a
# set runs over that set. A loop `[1, n]` runs over the set of the axis it
# subscripts, or, where it subscripts no axis of a set, over the first lane set
# left that has `n` cells.
function _share_loops(T::_Totals, F::OpExpr, sets)
    of = Dict{String, String}()
    free = Pair{String, Int}[]
    ranges = F.ranges === nothing ? Dict{String, Any}() : F.ranges
    for name in sort!(String[String(k) for k in keys(ranges)])
        r = ranges[name]
        set = _lane_range_set(r)
        if set !== nothing
            get!(of, set, name)
        elseif r isa AbstractVector && length(r) == 2
            lo, hi = _lane_int(r[1]), _lane_int(r[2])
            lo == 1 && hi !== nothing && push!(free, name => hi)
        end
    end
    read = _share_loop_axes(T, F)
    for named in (true, false), s in sets
        haskey(of, s) && continue
        at = findfirst(free) do (name, n)
            n == T.ext[s] && (haskey(read, name) ? named && s in read[name] : !named)
        end
        at === nothing || (of[s] = first(popat!(free, at)))
    end
    return map(sets) do s
        haskey(of, s) || throw(_NotATotal("a sum does not run over the whole lane set '$s'"))
        of[s]
    end
end

function _share_loop_axes(T::_Totals, F::OpExpr; indirect = false)
    read = Dict{String, Set{String}}()
    for e in (F.expr_body, F.filter)
        e === nothing || _share_subscripts!(read, T, e, indirect)
    end
    return read
end

# Record, for each name that subscripts an array in `e` and is not bound there,
# the index sets of the axes it subscripts.
function _share_subscripts!(out::Dict{String, Set{String}}, T::_Totals, e::ASTExpr, indirect)
    e isa OpExpr || return out
    o = e::OpExpr
    if o.op == "index" && !isempty(o.args) && o.args[1] isa VarExpr
        axes = get(T.axes, (o.args[1]::VarExpr).name, nothing)
        if axes !== nothing && length(axes) == length(o.args) - 1
            for (a, s) in zip(@view(o.args[2:end]), axes)
                if a isa VarExpr
                    push!(get!(Set{String}, out, a.name), s)
                elseif indirect
                    for name in free_variables(a)
                        push!(get!(Set{String}, out, name), s)
                    end
                end
            end
        end
    end
    inner = Dict{String, Set{String}}()
    for c in child_exprs(o)
        _share_subscripts!(inner, T, c, indirect)
    end
    o.ranges === nothing || foreach(k -> delete!(inner, String(k)), keys(o.ranges))
    for (n, s) in inner
        union!(get!(Set{String}, out, n), s)
    end
    return out
end

# The 0-d states of `op` that lanes over the non-empty sets `S` hold as one
# value each: those whose rule is a total, whose `du` is the lane's share of it,
# and those that some rule reads. A 0-d state whose rule is neither
# zero nor a total is `range_box_invalid`, naming it and why. `shapes` holds the
# index sets of every array's axes.
#
# Of the array states that do not fit the lanes (`arrays` holds every array
# state's index sets): those whose rows are not zero, each with a lane's
# contributions to it (placed.jl), and those of zero rows over some of the lane
# sets that a rule reads, which have the value at the lane's cell.
Base.@nospecializeinfer function _lane_scalar_states(
        @nospecialize(op::RhsProgram), kind::Symbol, S::Vector{String}, shapes, inputs, state_shapes, declared
    )
    shares = Set{String}()
    placed = Dict{String, Vector{_SharePiece}}()
    scalars = Set{String}(n for n in vcat(op.writes, op.aux_names) if haskey(op.internal.scalars, n))
    others = Set{String}(
        n for n in vcat(op.writes, op.aux_names)
            if haskey(state_shapes, n) && !_fits_lanes(state_shapes[n], kind, S)
    )
    isempty(scalars) && isempty(others) && return shares, scalars, placed, others
    eqs = _tpl_augmented_equations(op.flat.equations, op.flat.template_registry)
    defs = Dict{String, ASTExpr}()
    for eq in eqs
        _d_target(eq.lhs) === nothing || continue
        n = _lane_def_name(eq.lhs)
        n === nothing || (defs[n] = eq.rhs)
    end
    arrays = Set{String}(b.name for b in _layout_blocks(op.internal))
    T = _Totals(S, _program_sets(op), defs, arrays, shapes, scalars, inputs, eqs, declared)
    zero_rows = Set{String}()
    for (n, of) in _placed_equations(eqs, others)
        placed[n] = try
            _placed(T, n, of)
        catch err
            err isa _NotATotal || rethrow()
            throw(
                _range_error(
                    ERROR_CODES.RANGE_BOX_INVALID,
                    "lanes: the rule 'D($n)' of the state '$n', which is not over the lane sets " *
                        "$(join(S, ", ")) alone, is not a total over them with each of its " *
                        "positions fixed, free or the lane's own cell, so a lane has no share of " *
                        "it: $(err.why)"
                )
            )
        end
    end
    partial = filter(
        n -> !haskey(placed, n) && any(in(S), state_shapes[n]) &&
            (kind !== :cells || all(in(S), state_shapes[n])), others
    )
    for eq in eqs
        n = _d_target(eq.lhs)
        n !== nothing && n in others && !haskey(placed, n) && push!(zero_rows, n)
        (n !== nothing && n in scalars) || continue
        if _lane_is_zero(eq.rhs)
            push!(zero_rows, n)
            continue
        end
        try
            _share(T, eq.rhs)
        catch err
            err isa _NotATotal || rethrow()
            throw(
                _range_error(
                    ERROR_CODES.RANGE_BOX_INVALID,
                    "lanes: the rule 'D($n)' of the 0-d state '$n' is not a total over the lane " *
                        "sets $(join(S, ", ")), so a lane has no share of it: $(err.why)"
                )
            )
        end
        push!(shares, n)
    end
    names = Set{String}()
    for eq in eqs
        n = _d_target(eq.lhs)
        # A definition counts where it is read, and a zero row reads nothing.
        (n === nothing ? _lane_def_name(eq.lhs) !== nothing : n in zero_rows) && continue
        n in shares || (n !== nothing && haskey(placed, n)) || _referenced_var_names(eq.lhs, names)
        _referenced_var_names(eq.rhs, names)
    end
    reached = _lane_reachable(defs, collect(names))
    for n in sort!(collect(keys(placed)))
        n in reached && throw(
            _range_error(
                ERROR_CODES.RANGE_BOX_INVALID,
                "lanes: a lane holds its share of the array state '$n', and a rule reads '$n', " *
                    "which would need all of it"
            )
        )
    end
    return shares, intersect(scalars, reached), placed, intersect(partial, reached)
end

# Whether an array over `sh` is one element per lane, or, for columns, one run of
# elements: it has every lane set, and for `:cells` no other axis.
_fits_lanes(sh, kind::Symbol, S) = all(in(sh), S) && (kind !== :cells || all(in(S), sh))

# The equations of each state in `names` whose rows are not zero, by state.
function _placed_equations(eqs, names)
    out = OrderedDict{String, Vector{Equation}}()
    for eq in eqs
        n = _d_target(eq.lhs)
        (n !== nothing && n in names && !_lane_is_zero(eq.rhs)) && push!(get!(() -> Equation[], out, n), eq)
    end
    return out
end

# The state that holds the contributions of block `k` of `n`, and the index set of
# a free position of `m` elements.
_placed_name(n::String, k::Int) = "__share_$(k)_of_$n"
_placed_set(m::Int) = "__share_free_$m"
# `f()`, whose refusals name a state held as contributions by its own name.
function _naming_states(f::F) where {F}
    return try
        f()
    catch err
        (err isa TreeWalkError && startswith(err.rule, "__share_")) || rethrow()
        own(s) = replace(s, r"__share_\d+_of_" => "")
        throw(TreeWalkError(err.code, own(err.detail), own(err.rule)))
    end
end
# The index sets of the state that holds the contributions `p`.
_placed_shape(p::_SharePiece, S) = String[S; String[_placed_set(m) for (_, m) in p.free]]

# The value a lane holds of the 0-d state or observed `n` (`spec.promoted`): the
# element at the lane, whose other axes, those of a share, have one cell.
_lane_scalar_read(spec::_LaneSpec, n::String, sc::_LaneScope) = OpExpr(
    "index", ASTExpr[
        VarExpr(n); VarExpr(sc.first)
        ASTExpr[IntExpr(1) for _ in 2:length(get(spec.shapes, n, [""]))]
    ]
)

# The model of a lane build that holds the 0-d states of `spec.shares` and
# `spec.scalars`, each an array over the lanes (above).
function _share_model(spec::_LaneSpec, model, index_sets)
    isempty(spec.shares) && isempty(spec.scalars) && isempty(spec.placed) && return model
    axes = copy(spec.axes)
    for (n, v) in model.variables
        _is_array_shape(v.shape) && get!(() -> String[string(s) for s in v.shape], axes, n)
    end
    defs = Dict{String, ASTExpr}()
    for eq in model.equations
        (_d_target(eq.lhs) === nothing && !_is_ic_node(eq.lhs)) || continue
        n = _lane_def_name(eq.lhs)
        n === nothing || (defs[n] = eq.rhs)
    end
    held = union(spec.shares, spec.scalars)
    arrays = Set{String}(n for n in keys(spec.shapes) if !(n in held))
    T = _Totals(spec.sets, spec.ext, defs, arrays, axes, held, spec.inputs, model.equations, spec.declared)
    vars = copy(model.variables)
    blocks = Equation[]
    for (n, of) in _placed_equations(model.equations, keys(spec.placed))
        found = _placed(T, n, of)
        [(p.positions, last.(p.free)) for p in found] ==
            [(p.positions, last.(p.free)) for p in spec.placed[n]] ||
            error("internal error: lanes: the positions of '$n' changed in the build")
        for (k, p) in enumerate(found)
            name, shape = _placed_name(n, k), _placed_shape(p, spec.sets)
            for (_, m) in p.free
                index_sets[_placed_set(m)] = IndexSet("interval"; size = m)
            end
            vars[name] = reconstruct(vars[n]; shape, default = 0.0)
            outs = String[_share_loop.(spec.sets); _free_loop.(eachindex(p.free))]
            over(e) = OpExpr(
                "faq", ASTExpr[]; output_idx = Any[outs...],
                ranges = Dict{String, Any}(o => IndexSetRef(s) for (o, s) in zip(outs, shape)), expr_body = e
            )
            at = OpExpr("index", ASTExpr[VarExpr(name); ASTExpr[VarExpr(o) for o in outs]])
            push!(blocks, Equation(over(OpExpr("D", ASTExpr[at]; wrt = "t")), over(p.body)))
        end
    end
    foreach(n -> delete!(vars, n), keys(spec.placed))
    for n in held
        vars[n] = reconstruct(vars[n]; shape = spec.shapes[n])
    end
    eqs = Equation[]
    for eq in model.equations
        n = _d_target(eq.lhs)
        n !== nothing && haskey(spec.placed, n) && continue
        if n === nothing || !(n in held)
            _is_ic_node(eq.lhs) &&
                _anyof(x -> x in held || haskey(spec.placed, x), _referenced_var_names(eq.lhs)) && continue
            push!(eqs, eq)
            continue
        end
        D = eq.lhs::OpExpr
        outs = String[_share_loop(s) for s in spec.shapes[n]]
        over(e) = OpExpr(
            "faq", ASTExpr[]; output_idx = Any[outs...],
            ranges = Dict{String, Any}(o => IndexSetRef(s) for (o, s) in zip(outs, spec.shapes[n])),
            expr_body = e
        )
        at = OpExpr("index", ASTExpr[VarExpr(n); ASTExpr[VarExpr(o) for o in outs]])
        rhs = n in spec.shares ? _share(T, eq.rhs) : eq.rhs
        push!(eqs, Equation(over(reconstruct(D; args = ASTExpr[at])), over(rhs); _comment = eq._comment))
    end
    append!(eqs, blocks)
    if !isempty(T.shared)
        outs = _share_loop.(spec.sets)
        for (n, body) in T.shared
            name = _share_loop(n)
            vars[name] = reconstruct(vars[n]; shape = spec.sets)
            rhs = OpExpr(
                "faq", ASTExpr[]; output_idx = Any[outs...],
                ranges = Dict{String, Any}(o => IndexSetRef(s) for (o, s) in zip(outs, spec.sets)),
                expr_body = body
            )
            push!(eqs, Equation(VarExpr(name), rhs))
        end
        # Keep the original scalar only for readers outside the shares.
        names = Set{String}()
        for eq in eqs
            eq.lhs isa VarExpr && (eq.lhs::VarExpr).name in keys(T.shared) && continue
            _referenced_var_names(eq.rhs, names)
        end
        kept = _lane_reachable(defs, collect(names))
        gone = Set{String}(n for n in keys(T.shared) if !(n in kept))
        filter!(eq -> !(eq.lhs isa VarExpr && (eq.lhs::VarExpr).name in gone), eqs)
        foreach(n -> delete!(vars, n), gone)
    end
    isempty(spec.placed) && return reconstruct(model; variables = vars, equations = eqs)
    gone(x) = haskey(spec.placed, x)
    return reconstruct(
        model; variables = vars, equations = eqs,
        initialization_equations = Equation[
            eq for eq in model.initialization_equations if !_anyof(gone, _referenced_var_names(eq.lhs))
        ],
        guesses = Dict{String, Union{Float64, ASTExpr}}(k => v for (k, v) in model.guesses if !gone(k))
    )
end
