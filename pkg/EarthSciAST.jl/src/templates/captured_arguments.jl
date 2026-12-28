# Where the arguments of a call land in the body of the called definition
# (esm-spec §9.6.3 constraint 5, "Captured arguments").
#
# Substitution puts an argument where the body spells the parameter. When a loop
# is around the parameter there, and the argument reads a name that the loop
# binds, the expansion reads the loop index. What a definition's expansion puts
# around each of its parameters is computed once, without expanding anything.

# The definition whose body reads a parameter inside a loop, and the parameter.
const _Origin = Tuple{String, String}

# The loops around an expression, each with the parameter that brought the
# expression into it, or `nothing` for a loop of the body the expression is in.
const _Around = OrderedDict{String, Union{Nothing, _Origin}}

"""
    _Landing

What an expansion does with the names it is given. `params` holds, for each
parameter it reads, the loops around it; `names` the names it reads that are no
parameter and that no loop in it binds; `captured` the names its own calls pass
into a loop of that name; `loop_params` the parameters that name a loop.
"""
struct _Landing
    params::Dict{String, OrderedDict{String, _Origin}}
    always::Dict{String, Set{String}}  # loops surrounding every read
    names::Set{String}
    captured::Dict{String, _Origin}
    loop_params::Set{String}
end
_Landing() = _Landing(
    Dict{String, OrderedDict{String, _Origin}}(), Dict{String, Set{String}}(), Set{String}(), Dict{String, _Origin}(), Set{String}()
)

"""
    _CapturedArguments(named)

Finds the captured arguments of the calls that `named`, the registry of a
component, resolves ([`_captured_argument`](@ref)).
"""
struct _CapturedArguments
    named::AbstractDict
    landings::Dict{Tuple{String, Vector{Pair{String, String}}}, _Landing}
end
_CapturedArguments(named::AbstractDict) =
    _CapturedArguments(named, Dict{Tuple{String, Vector{Pair{String, String}}}, _Landing}())

"""
    _captured_argument(a, call, bound, declared) -> Union{Nothing, NTuple{3, String}}

The first name of `declared` that the reference `call`, or a call in the body it
names, passes into a loop of that name, with the definition and the parameter
that is read there. `call` stands inside loops over `bound`, whose names are loop
indices.
"""
function _captured_argument(a::_CapturedArguments, call, bound::Set{String}, declared)
    callee = _callee_landing(a, call, Dict{String, String}())
    captured = callee.captured
    if any(loops -> any(in(declared), keys(loops)), values(callee.params))
        out = _Landing()
        _land!(_LandingWalk(a, "", Dict{String, String}(), out), call, bound, _NO_LOOPS, _Around())
        captured = out.captured
    end
    names = [n for n in keys(captured) if n in declared]
    isempty(names) && return nothing
    name = minimum(names)
    return (name, captured[name]...)
end

# The `_Landing` of what the reference `call` names. The call stands in a body
# whose parameters give loops the names `loop_names`.
function _callee_landing(a::_CapturedArguments, call, loop_names::Dict{String, String})
    name = string(_raw_get(call, "name"))
    generic = _landing(a, name, Pair{String, String}[])
    isempty(generic.loop_params) && return generic
    bindings = _raw_get(call, "bindings")
    given = Pair{String, String}[]
    for p in (_is_object(bindings) ? sort!(collect(generic.loop_params)) : String[])
        v = _raw_get(bindings, p)
        v isa AbstractString && push!(given, p => get(loop_names, String(v), String(v)))
    end
    return _landing(a, name, given)
end

# The names, as `call` spells them, that it gives by other parameters to loops
# around `param`, and that no loop of the body itself has there. In the argument
# for `param` such a name is the index of that loop.
function _loops_named_by(a::_CapturedArguments, call, param::String, loop_names::Dict{String, String})
    generic = _landing(a, string(_raw_get(call, "name")), Pair{String, String}[])
    haskey(generic.params, param) || return Set{String}()
    loops = keys(generic.params[param])
    own = setdiff(loops, generic.loop_params)
    bindings = _raw_get(call, "bindings")
    named = Set{String}()
    for p in intersect(loops, generic.loop_params)
        v = _raw_get(bindings, p)
        v isa AbstractString || continue
        get(loop_names, String(v), String(v)) in own || push!(named, String(v))
    end
    return named
end

# The `_Landing` of the definition `name` for a call that binds `loop_names` to
# the parameters which name its loops. Computed once.
function _landing(a::_CapturedArguments, name::String, loop_names::Vector{Pair{String, String}})
    return get!(a.landings, (name, loop_names)) do
        out = _Landing()
        haskey(a.named, name) || return out
        decl = _TemplateDecl(a.named[name])
        params = merge!(Dict{String, String}(p => p for p in decl.params), Dict(loop_names))
        _land!(_LandingWalk(a, name, params, out), decl.body, _NO_LOOPS, _NO_LOOPS, _Around())
        out
    end
end

# Fills `out` from the body of `definition`, whose parameters are `params`, each
# with the name it gives a loop; or from a call in a field of a component, which
# has no parameters.
struct _LandingWalk
    arguments::_CapturedArguments
    definition::String
    params::Dict{String, String}
    out::_Landing
end

# Record what the expression `x` reads. `bound` holds the names of the loops
# around it where it is written, and `indices` the names that are a loop's index
# there: those of the parameters that name one, and those the call gives a loop.
# `around` holds the loops that are around it in the expansion: those same loops,
# and those of the definitions it is passed to.
function _land!(
        w::_LandingWalk, x, bound::Set{String}, indices::Set{String}, around::_Around,
        always::Set{String} = _NO_LOOPS, mixed::Set{String} = _NO_LOOPS
    )
    if x isa AbstractString
        name = String(x)
        name in indices && return
        if !haskey(w.params, name)
            _land_name!(w, name, bound, name in mixed ? _Around() : around)
        else
            # Capture the current set without boxing the reassigned argument.
            let always = always
                intersect!(get!(() -> copy(always), w.out.always, name), always)
            end
            lands = get!(() -> OrderedDict{String, _Origin}(), w.out.params, name)
            for (loop, origin) in around
                name in mixed && loop == w.params[name] && continue
                get!(lands, loop, something(origin, (w.definition, name)))
            end
        end
        return
    end
    _is_object(x) || return
    op = _raw_get(x, "op")
    op isa AbstractString || return
    _is_apply_node(x) && return _land_call!(w, x, bound, indices, around, always, mixed)
    op == "enum" && return  # its `args` name an enum and a member
    symbols = _names_bound_in(x, _NO_LOOPS, _BodyView(Set(keys(w.params)), Dict{String, Any}(), Dict{String, String}()))
    ranges = _raw_get(x, "ranges")
    # A `ranges` key is no substitution site (esm-spec §9.6.1).
    keyed = _is_object(ranges) ? _key_names(ranges) : String[]
    if isempty(symbols) && isempty(keyed)
        return _each_read(v -> _land!(w, v, bound, indices, around, always, mixed), x)
    end
    # The loops of `x` get names of their own: a closure above captures `always`,
    # which would lose its type if it were reassigned.
    own = Set{String}(s for s in symbols if haskey(w.params, s))
    union!(w.out.loop_params, own)
    loops = union(Set{String}(get(w.params, s, s) for s in symbols), keyed)
    inner_always = union(always, loops)
    inner_bound = union(bound, loops)
    inner_indices = isempty(own) ? indices : union(indices, own)
    inner_around = merge(around, _Around(s => nothing for s in sort!(collect(loops))))
    _each_read(v -> _land!(w, v, inner_bound, inner_indices, inner_around, inner_always, mixed), x)
    return
end

# Record a read of `name`, which is no parameter of the body.
function _land_name!(w::_LandingWalk, name::String, bound::Set{String}, around::_Around)
    name in bound && return
    push!(w.out.names, name)
    origin = get(around, name, nothing)
    origin === nothing || get!(w.out.captured, name, origin)
    return
end

function _land_call!(
        w::_LandingWalk, x, bound::Set{String}, indices::Set{String}, around::_Around,
        always::Set{String} = _NO_LOOPS, mixed::Set{String} = _NO_LOOPS
    )
    callee = _callee_landing(w.arguments, x, w.params)
    foreach(name -> _land_name!(w, name, bound, around), callee.names)
    mergewith!((first, _) -> first, w.out.captured, callee.captured)
    bindings = _raw_get(x, "bindings")
    _is_object(bindings) || return
    for (k, given) in pairs(bindings)
        param = string(k)
        given isa AbstractString && param in callee.loop_params && haskey(w.params, String(given)) &&
            push!(w.out.loop_params, String(given))
        # The expansion does not hold an argument the called body does not read.
        haskey(callee.params, param) || continue
        named = _loops_named_by(w.arguments, x, param, w.params)
        lands = callee.params[param]
        certain = callee.always[param]
        resolved(v) = get(w.params, v, v)
        inner = copy(indices)
        # Mixed reads survive outside the named loop, exempt from that loop alone.
        exempt = Set{String}(v for v in mixed if !haskey(lands, resolved(v)))
        for v in named
            if resolved(v) in certain
                push!(inner, v)
            elseif !haskey(around, resolved(v)) || v in mixed
                push!(exempt, v)
            end
        end
        _land!(w, given, bound, inner, merge(_Around(lands), around), union(always, certain), exempt)
    end
    return
end
