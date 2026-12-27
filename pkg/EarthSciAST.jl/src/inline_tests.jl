# ===========================================================================
# inline_tests — the §6.6 inline-test runner over `esm_problem` + `solve`.
#
# A document's inline tests (esm-spec §6.6) assert values of its components at
# times: a scalar sample of a state or observed, or (§6.6.5) a REDUCTION of a
# spatial field — `reduce: L2_error | Linf_error` against a `reference` (an
# analytic expression or a `from_file` JSON snapshot), or the pure collapsers
# `integral | mean | max | min` — or a point sample of one via `coords`. Each
# test builds its problem through `esm_problem` under the compiler the caller
# names (`compiler`, default `:native`), solves it with the caller's algorithm
# (or the one the document's stiffness picks), and reads every asserted value
# off the solution through the problem's layout and its observed reader.
#
# Conventions pinned across the Julia, Python and Rust bindings:
#
# 1. `coords` point-sampling — coords values are positions in INDEX space
#    (1-based, fractional allowed) along the named interval index sets;
#    sampling picks the NEAREST grid index, with exact half-way ties rounding
#    DOWN toward the lower index (`idx = ceil(c - 1/2)`). Keys must name the
#    asserted field's index sets; a strict subset pins only when every
#    remaining dimension has exactly one sample; the resolved index must lie
#    in `1:size`. Mutually exclusive with `reduce`.
# 2. `integral` reduce — the uniform-cell Riemann sum under a UNIT total
#    domain measure per axis: `integral = Σ field / N_cells = mean(field)`.
# 3. `from_file` references — `{type: "from_file", path, format?}`: `path`
#    resolves relative to the .esm file's directory (`base_dir`, defaulting
#    to the loaded path's directory, else the working directory); the default
#    and only `format` is "json": a row-major nested JSON array matching the
#    field's shape (a mismatch is an error).
#
# The per-test frame (`_run_test_frame!`: the per-assertion loop, §6.6.4
# tolerance resolution, §6.6.3 pass predicate, wall-time split,
# `AssertionResult`, JUnit) lives in run_tests.jl; this file is the
# `SimulateTestEngine` it drives and the §6.6.5 field evaluation.
# ===========================================================================

"""
    InlineTestError(msg, code = "")

A §6.6.5 inline-test evaluation failed: an ill-formed `coords` / `reduce`
assertion, a `from_file` reference that is missing or shape-mismatched, an
asserted variable with no field, or a per-test discretization injection
(§9.7.10 form C) that could not build. `run_inline_tests` catches it per
assertion and records the message on the failing [`AssertionResult`](@ref).
Fields: `code` (an [`ERROR_CODES`](@ref) value, or `""`) and `msg`.
"""
struct InlineTestError <: EarthSciASTError
    code::String
    msg::String
    InlineTestError(msg::AbstractString, code::AbstractString = "") = new(String(code), String(msg))
end

# Both inline-test runners share one result type, [`AssertionResult`](@ref)
# (run_tests.jl), with one JUnit emitter. For results this runner produces, `container_kind` is `:model` or
# `:reaction_system` after the component the test hangs off (both carry
# `tests`); `file` is the document's path whenever the document came from one —
# on an assertion row as well as on the `<load>` row a batch emits for an
# unreadable file, so every row of a corpus run says which document it is about
# — and `""` for a document handed over as an in-memory `EsmFile`, which has no
# path to carry and which `write_junit_xml(...; file=...)` can label instead;
# and `reduce` / `rtol` / `atol` carry the assertion's declared reduction and
# the resolved §6.6.4 tolerances.


"""
    field_reduce(kind, actual; reference=nothing) -> Float64

Collapse a spatial field to the scalar a §6.6.5 `reduce` assertion compares
(esm-spec §6.6.5):

- `"L2_error"`  — `‖actual − reference‖₂ / ‖reference‖₂` (relative L2 over the
  domain; requires `reference`).
- `"Linf_error"` — `max |actual − reference|` (absolute supremum norm; requires
  `reference`).
- `"integral"` — the uniform-cell Riemann sum under a UNIT total domain
  measure per axis: `Σ field / N_cells`, i.e. exactly `mean`. This is the
  pinned cross-binding convention (the same measure convention under which
  the relative-L2 reduction is measure-free); non-unit physical domains must
  be scaled by the author until the spec grows a measure concept.
- `"mean" | "max" | "min"` — pure collapsers of `actual`.
"""
function field_reduce(
        kind::AbstractString, actual::AbstractVector{<:Real};
        reference::Union{Nothing, AbstractVector{<:Real}} = nothing
    )::Float64
    k = String(kind)
    if k == "L2_error" || k == "Linf_error"
        reference === nothing &&
            throw(ArgumentError("field_reduce: `$(k)` requires a reference field"))
        length(reference) == length(actual) ||
            throw(
            ArgumentError(
                "field_reduce: actual has $(length(actual)) cells " *
                    "but reference has $(length(reference))"
            )
        )
        diff = Float64[Float64(a) - Float64(r) for (a, r) in zip(actual, reference)]
        if k == "L2_error"
            refnorm = sqrt(sum(abs2(Float64(r)) for r in reference))
            refnorm == 0.0 &&
                throw(ArgumentError("field_reduce: L2_error reference has zero norm"))
            return sqrt(sum(abs2, diff)) / refnorm
        end
        return maximum(abs, diff)
    elseif k == "mean" || k == "integral"
        isempty(actual) && throw(ArgumentError("field_reduce: empty field"))
        return sum(Float64(a) for a in actual) / length(actual)
    elseif k == "max"
        return Float64(maximum(actual))
    elseif k == "min"
        return Float64(minimum(actual))
    end
    throw(ArgumentError("field_reduce: unsupported reduce kind '$(k)'"))
end

# The state names an assertion on `variable` of the component at `owner` reads:
# its qualified name, and for an unscoped assertion also the bare name a
# bare-keyed single-model registry carries. Only an exact name matches: a row of
# another component that shares the bare name never answers an assertion
# (`_refuse_unmatched_assertion`).
_assertion_names(owner::AbstractString, variable::AbstractString; scoped::Bool = false) =
    scoped ? String[String(owner) * "." * String(variable)] :
    String[String(owner) * "." * String(variable), String(variable)]

# The flat slot of the first of `names` the layout holds, else of the survivor
# an `operator_compose` renaming match folded the first renamed one onto
# (§4.7.1 step 4): a test is written against the component that owns a state,
# and a merge can fold that state onto another's. Renames are tried LAST, so a
# live row always wins (CONFORMANCE_SPEC §5.35). 0 if none.
function _slot_of(var_map::AbstractDict, names, renames::AbstractDict)::Int
    for n in names
        slot = get(var_map, n, 0)
        slot == 0 || return Int(slot)
    end
    for n in names
        survivor = get(renames, n, nothing)
        survivor === nothing && continue
        return Int(get(var_map, survivor, 0))
    end
    return 0
end

# Flat slot of the SCALAR `variable` of component `model` (unscoped assertion).
_scalar_slot(
    var_map::AbstractDict, variable::AbstractString, model::AbstractString,
    renames::AbstractDict = Dict{String, String}()
) = _slot_of(var_map, _assertion_names(model, variable), renames)

# Flat slot of the SCALAR `variable` of the component at `owner`, under the name
# that component owns only (scoped assertion).
_scoped_scalar_slot(
    var_map::AbstractDict, owner::AbstractString, variable::AbstractString,
    renames::AbstractDict = Dict{String, String}()
) = _slot_of(var_map, _assertion_names(owner, variable; scoped = true), renames)

# The `(cell, slot)` pairs of the array state stored under any of `names`,
# sorted by cell tuple so callers get a deterministic pairing.
function _cells_of(var_map::StateLayout, names)
    return _block_cell_pairs(_ArrayBlock[b for b in _layout_blocks(var_map) if b.name in names])
end
function _cells_of(var_map::AbstractDict, names)
    out = Tuple{Vector{Int}, Int}[]
    for (name, slot) in var_map
        # `_parse_cell_key` is the one inverse of the `"name[i,j]"` encoding.
        parsed = _parse_cell_key(String(name))
        parsed === nothing && continue
        stem, cell = parsed
        stem in names && push!(out, (cell, Int(slot)))
    end
    sort!(out; by = first)
    return out
end

# Every `(cell, slot)` of `blocks`, in slot order and then sorted by cell — the
# order the key-parsing form produces.
function _block_cell_pairs(blocks)
    out = Tuple{Vector{Int}, Int}[]
    for b in blocks
        for slot in b.base:(b.base + b.len - 1)
            push!(out, (_block_cell(b, slot), slot))
        end
    end
    sort!(out; by = first)
    return out
end

# The cells of the ARRAY `variable` of component `model` (unscoped assertion).
_state_cells(var_map::AbstractDict, variable::AbstractString, model::AbstractString) =
    _cells_of(var_map, _assertion_names(model, variable))

# The cells of the ARRAY `variable` of the component at `owner`, under the name
# that component owns only (scoped assertion).
_scoped_state_cells(var_map::AbstractDict, owner::AbstractString, variable::AbstractString) =
    _cells_of(var_map, _assertion_names(owner, variable; scoped = true))

# The state names of OTHER components that carry `variable` as a dotted suffix
# (`NameTable`): the candidates an unmatched unscoped assertion lists. Cell keys
# are reported once, by their stem.
function _assertion_candidates(var_map, variable::AbstractString)
    names = var_map isa StateLayout ?
        vcat(_layout_scalar_names(var_map), String[b.name for b in _layout_blocks(var_map)]) :
        String[String(k) for k in keys(var_map)]
    stems = Set{String}()
    for n in names
        parsed = _parse_cell_key(n)
        push!(stems, parsed === nothing ? n : first(parsed))
    end
    return copy(get(NameTable(stems).by_suffix, String(variable), String[]))
end

# An unscoped assertion whose variable has no exact match in the component
# under test, as a state or as an observed, is refused; a same-named variable
# of another component is named as a candidate, never read.
function _refuse_unmatched_assertion(
        var_map, variable::AbstractString, owner::AbstractString, loc::AbstractString, kind::String
    )
    cands = _assertion_candidates(var_map, loc)
    msg = "$kind '$variable' not found in component '$owner'"
    isempty(cands) || (
        msg *= "; a variable of that name exists in another component: " *
            join(cands, ", ") * " (scope the assertion to read it)"
    )
    throw(InlineTestError(msg))
end


# The component a dotted component PATH names, or `nothing` (esm-spec §4.6): the
# first segment is a top-level `models` / `reaction_systems` key and each later
# one a key of its parent's `subsystems`; or an instance scope of an operator
# model, as a model of its unknowns (`_instance_scope`). An unresolved `SubsystemRef` is not a
# component and ends the walk. Identical to the Python `_component_at` and the
# Rust `component_at`.
function _component_at(file::EsmFile, path::AbstractString)
    segs = split(String(path), '.')
    head = String(segs[1])
    comp = file.models === nothing ? nothing : get(file.models, head, nothing)
    if comp === nothing && file.reaction_systems !== nothing
        comp = get(file.reaction_systems, head, nothing)
    end
    for seg in segs[2:end]
        (comp isa Model || comp isa ReactionSystem) || return nothing
        haskey(comp.subsystems, String(seg)) || return _instance_scope(file, path)
        comp = comp.subsystems[String(seg)]
    end
    return (comp isa Model || comp isa ReactionSystem) ? comp : nothing
end

# Split an assertion's `variable` into `(owner component path, local name)`.
#
# The schema documents `Assertion.variable` as a local name OR a scoped
# reference, and it resolves by the rule `namespace_expr` already applies to the
# same string in the same component's equations: a dotted name whose HEAD is a
# subsystem key of the asserting component is relative to it (`Leaf.u` in
# `Host` with a `Leaf` subsystem is `Host.Leaf.u`); any other dotted name is
# document-absolute (§4.6). Every per-component lookup then runs against the
# owner, so a mounted leaf's state, observed and declared shape are read from
# the leaf.
#
# A bare name, or a dotted one that walks to no component, is returned
# unchanged against `mname`, and the caller reports it.
# Identical to the Python `_resolve_asserted_name` and the Rust
# `resolve_asserted_name`.
function _resolve_asserted_name(
        file::EsmFile, mname::AbstractString,
        variable::AbstractString
    )
    m = String(mname)
    v = String(variable)
    cut = findlast('.', v)
    cut === nothing && return (m, v)
    prefix = v[1:prevind(v, cut)]
    loc = v[nextind(v, cut):end]
    head = String(split(prefix, '.')[1])
    asserting = _component_at(file, m)
    owner = (asserting !== nothing && haskey(asserting.subsystems, head)) ?
        m * "." * prefix : prefix
    _component_at(file, owner) === nothing && return (m, v)
    return (owner, loc)
end

# Whether `name` occurs FREE in `expr`: as a variable reference not bound by an
# enclosing `faq` / `makearray` loop symbol (`output_idx`, a
# `ranges` key) or an `integral`'s integration variable. A binder shadows the
# name for its whole subtree.
#
# Deliberately NOT `free_variables`: that function also reports a node's `wrt`,
# the symbol a derivative differentiates WITH RESPECT TO. `wrt` is a
# differentiation target named by the node, not a value read from the enclosing
# scope, and it is added AFTER binder subtraction — so a reference containing
# `deriv(u, wrt: "x")` would be wrapped here but by neither the Rust
# `mentions_free` nor the Python `_mentions_free`, which ignore `wrt`. That is
# exactly the kind of cross-binding divergence CONFORMANCE_SPEC §5.30 exists to
# close. Mirrors those two functions.
_mentions_free(::ASTExpr, ::AbstractString) = false
_mentions_free(expr::VarExpr, name::AbstractString) = expr.name == name
function _mentions_free(expr::OpExpr, name::AbstractString)::Bool
    String(name) in _bound_symbols(expr) && return false
    return _anyof(c -> _mentions_free(c, name), child_exprs(expr))
end

# The ARRAY half of the §6.6.5 build-time clash scope: every name the build's
# array registries bind, plus each one's UNAMBIGUOUS bare alias — the same alias
# rule `_param_scope_with_aliases` applies to the scalar half, and the rule under
# which a flattened `M.table` is readable as `table`. Accepts any number of
# name-keyed dictionaries or name sets, so a binding that keeps its build
# arrays in more than one place passes all of them: the runner passes `insp.const_arrays` (caller and inline const arrays, a
# shaped parameter's column, const-op and bare-alias array observeds),
# `insp.setup_arrays`, the live forcing buffers (`insp.forcing_buffer_index`) and
# the state-free array observeds (`_state_free_array_observeds`).
# The Python (`_array_scope_names`) and Rust (`array_scope_names`) mirrors derive
# the same set.
function _array_scope_names(regs...)::Set{String}
    names = Set{String}()
    for r in regs
        r === nothing && continue
        for k in (r isa AbstractDict ? keys(r) : r)
            push!(names, String(k))
        end
    end
    counts = Dict{String, Int}()
    for n in names
        b = _bare_param_name(n)
        b == n && continue
        counts[b] = get(counts, b, 0) + 1
    end
    out = copy(names)
    for n in names
        b = _bare_param_name(n)
        (b != n && counts[b] == 1 && !(b in out)) && push!(out, b)
    end
    return out
end

# The ARRAY observeds of a build that read no state and not the independent
# variable `iv`, by flattened name: the first array kind of the §6.6.5 clash
# scope (CONFORMANCE_SPEC §5.30), "a materialized state-free array observed".
# `evaluate_cellwise` does not read an observed by name, so no build registry
# carries one, but the clash scope is the document's, not the evaluator's.
# `var_map` names the states (`M.u`, `M.f[2]`); `insp.observed_exprs` holds each
# observed fully substituted, so a state read through another observed shows.
function _state_free_array_observeds(insp::BuildProducts, file::EsmFile, var_map, iv)
    states = Set{String}(String(first(split(String(k), '['; limit = 2))) for k in keys(var_map))
    push!(states, String(iv))
    out = Set{String}()
    for (name, expr) in insp.observed_exprs
        parts = rsplit(String(name), '.'; limit = 2)
        length(parts) == 2 || continue
        component = _component_at(file, parts[1])
        component isa Model || continue
        v = get(component.variables, String(parts[2]), nothing)
        (v !== nothing && _is_array_shape(v.shape)) || continue
        any(in(states), _referenced_var_names(expr)) || push!(out, String(name))
    end
    return out
end

# The refusal for a §6.6.5 analytic `reference` that mentions the independent
# variable.
#
# esm-spec §6.6.5 says what a reference may read: the asserted field's DIMENSION
# NAMES, free, plus the model's PARAMETERS. The independent variable is neither.
# It is not rejected by the evaluator either, because a reference is evaluated by
# the BUILD-TIME cellwise evaluator, whose time slot is `0.0` — so a reference of
# `t` would answer with the expression at the start of the span and report a
# plausible wrong number. Refusing names the mistake instead.
#
# For the independent variable `t` the text is BYTE-IDENTICAL in Rust
# (`REFERENCE_MENTIONS_TIME`) and Python (`REFERENCE_MENTIONS_TIME`); the three
# bindings must reject the same document with the same sentence. A document
# that renames its independent variable gets the same sentence with its name.
const _REFERENCE_MENTIONS_TIME = "inline `reference` mentions `t`, which esm-spec §6.6.5 does not admit: a reference's free variables are the field's dimension names, and its other names are the model's parameters. A reference is evaluated at build time, where the independent variable has no value, so `t` would silently read 0 rather than the asserted time."
_reference_mentions_time(iv::AbstractString) =
    iv == "t" ? _REFERENCE_MENTIONS_TIME : replace(_REFERENCE_MENTIONS_TIME, "`t`" => "`$iv`")

"""
    bind_dimension_names(expr, dims, scope=Dict{String,Float64}(),
                         arrays=Set{String}(); independent_variable="t") -> ASTExpr

esm-spec §6.6.5: an inline `reference`'s free variables are the domain DIMENSION
NAMES. For a field shaped over index sets those are the asserted variable's
`shape` entries, each bound at every grid point to the 1-based position along
its axis — the same index space `coords` reads (convention 1) — so
`index(table, lev)` reads the cell's entry of a lookup array and
`sin(pi * (x - 0.5) / N)` is the cell-centre analytic form, with no explicit
gather. A reference that mentions a dimension name FREE (`_mentions_free`, for
which every binder's own loop symbols shadow it) is turned into the whole field
by wrapping it in a `faq` whose output indices ARE the dimension names
(in shape order, each ranging over its index set); one that mentions none — a
literal, a parameter expression, or a `faq` that already produces the
field under its own loop symbols — is returned untouched, so nothing that
evaluated before evaluates differently. Mirrors the Python / Rust
`bind_dimension_names`.

"Nothing that evaluated before evaluates differently" holds only because a
dimension name the BUILD-TIME SCOPE ALREADY BINDS is rejected here: wrapping
would silently shadow that other meaning with the cell's index — the same
expression, a different number, no diagnostic. One name meaning two things in
one scope is an ill-formed document, so it is a fault. esm-spec §6.6.5 makes the
clash scope the WHOLE build-time scope, in two halves:

  * `scope` — the scalar parameter scope (flattened names plus their
    unambiguous bare aliases, `_param_scope_with_aliases`); and
  * `arrays` — the build-time ARRAY names, likewise with bare aliases
    (`_array_scope_names`): every variable of the four array kinds
    CONFORMANCE_SPEC §5.30 lists, whether or not `evaluate_cellwise` reads
    that kind by name.

The array half is not decorative here: Julia hands `evaluate_cellwise` its
`const_arrays`, so a `const` array named after a shape index set (an array `lev`
over the index set `lev`) is a name the reference could already read, and
checking only the parameter half would rebind it to the cell index in silence.
"""
function bind_dimension_names(
        expr::ASTExpr, dims::AbstractVector{<:AbstractString},
        scope::AbstractDict = Dict{String, Float64}(),
        arrays = Set{String}();
        independent_variable::AbstractString = "t"
    )::ASTExpr
    # esm-spec §6.6.5 names what a reference may read, and the independent
    # variable (`independent_variable`, `t` unless the document renames it) is not on the
    # list. Reaching the evaluator with it is not an error there — the
    # build-time evaluator has a time slot and it holds `0.0` — so without this
    # check a `t`-dependent reference would answer with its value at the start
    # of the span, a plausible wrong number. A reference
    # whose FIELD is shaped over an index set actually named `t` is a different
    # statement: there `t` IS a dimension name, §6.6.5 admits it, and it binds
    # to the cell index below. Checked BEFORE the `isempty(dims)` exit, so a
    # reference on an unshaped target is refused too.
    iv = String(independent_variable)
    (iv in dims || !_mentions_free(expr, iv)) ||
        throw(InlineTestError(_reference_mentions_time(iv)))
    isempty(dims) && return expr
    mentioned = String[String(d) for d in dims if _mentions_free(expr, String(d))]
    isempty(mentioned) && return expr
    clash = findfirst(d -> haskey(scope, d) || d in arrays, mentioned)
    clash === nothing || throw(
        InlineTestError(
            "inline `reference` mentions '$(mentioned[clash])', which is both a dimension " *
                "of the asserted field and a name the build-time scope already binds " *
                "($(haskey(scope, mentioned[clash]) ? "a parameter" : "a build-time array")). " *
                "esm-spec §6.6.5 binds a free dimension name to the cell's 1-based position, " *
                "which would shadow it. Rename one of them, or gather explicitly with " *
                "`aggregate(i from $(mentioned[clash]); …)`."
        )
    )
    names = String[String(d) for d in dims]
    return OpExpr(
        "faq", ASTExpr[];
        output_idx = Any[names...],
        ranges = Dict{String, Any}(d => IndexSetRef(d) for d in names),
        expr_body = expr
    )
end

# The asserted variable's declared spatial shape (ordered index-set names).
# Errors when the variable is missing or scalar — a `coords` assertion is
# ill-formed on a 0-D variable per esm-spec §6.6.5.
function _variable_shape(
        file::EsmFile, mname::AbstractString,
        variable::AbstractString
    )::Vector{String}
    component = _component_at(file, mname)
    model = component isa Model ? component : nothing
    if model === nothing
        # A reaction system declares SPECIES, and a species is 0-D. The answer
        # is therefore the coords-specific rejection, not "model not found":
        # the component exists, and what is ill-formed is asking a scalar for
        # a grid cell.
        component isa ReactionSystem &&
            throw(
            InlineTestError(
                "`coords` requires a spatially-shaped variable; '$(variable)' is scalar"
            )
        )
        throw(InlineTestError("model '$(mname)' not found", ERROR_CODES.UNDEFINED_SYSTEM))
    end
    v = get(model.variables, String(variable), nothing)
    v === nothing && throw(
        InlineTestError(
            "variable '$(variable)' is not declared in model '$(mname)'",
            ERROR_CODES.UNDEFINED_VARIABLE
        )
    )
    (v.shape === nothing || isempty(v.shape)) && throw(
        InlineTestError(
            "`coords` requires a spatially-shaped variable; '$(variable)' is scalar"
        )
    )
    return String[String(s) for s in v.shape]
end

# Resolve a §6.6.5 `coords` map to a concrete 1-based cell tuple over `shape`
# (the field's ordered index-set names), whose axes have the build's `extents`
# (`nothing` when some axis has none), per the pinned cross-binding convention:
# coords values are positions in INDEX space (1-based, fractional allowed);
# sampling = nearest grid index with exact half-way ties rounding DOWN
# (`idx = ceil(c - 1/2)`). A strict subset of dimensions may be pinned only
# when every remaining dimension is singleton. A `coords` that names no single
# cell is refused as `assertion_coords_invalid` by the rule `validate()` applies
# at load (`_coords_fault`), here with the extents the build gave every axis,
# including one sized only at build.
function _coords_cell(
        coords::AbstractDict, shape::Vector{String},
        extents::Union{Nothing, AbstractVector{<:Integer}}
    )::Vector{Int}
    extent = s -> extents === nothing ? nothing : extents[findfirst(==(s), shape)]
    fault = _coords_fault(coords, shape, extent)
    fault === nothing || throw(
        InlineTestError("$(fault.message) (esm-spec §6.6.5)", ERROR_CODES.ASSERTION_COORDS_INVALID)
    )
    extents === nothing && throw(
        InlineTestError(
            "`coords` sampling requires index sets with a known extent; " *
                "[$(join(shape, ", "))] has an axis without one"
        )
    )
    return Int[haskey(coords, s) ? ceil(Int, Float64(coords[s]) - 0.5) : 1 for s in shape]
end

# Walk a row-major nested JSON array to the value at 1-based `cell`,
# validating each level's extent against `exts` (the field's per-dimension
# extents). The full Cartesian cell sweep visits every node, so ragged or
# mis-sized payloads always surface a shape-mismatch error.
function _nested_at(data, cell::Vector{Int}, exts::Vector{Int})::Float64
    node = data
    for (d, i) in enumerate(cell)
        node isa AbstractVector ||
            throw(
            InlineTestError(
                "from_file reference shape mismatch along " *
                    "dimension $(d): expected a nested array of length $(exts[d])"
            )
        )
        length(node) == exts[d] ||
            throw(
            InlineTestError(
                "from_file reference shape mismatch along " *
                    "dimension $(d): expected length $(exts[d]), found $(length(node))"
            )
        )
        node = node[i]
    end
    (node isa Real && !(node isa Bool)) ||
        throw(
        InlineTestError(
            "from_file reference shape mismatch at cell " *
                "[$(join(cell, ","))]: expected a number"
        )
    )
    return Float64(node)
end

# Load a `{type: "from_file", path, format?}` reference (esm-spec §6.6.5) as
# the per-cell reference field over `cell_tuples`, per the pinned
# cross-binding convention: `path` resolves relative to `base_dir` (the .esm
# file's directory); the default and only v1 `format` is "json" — a row-major
# nested array exactly matching the field's shape.
function _from_file_reference(
        ref::AbstractDict, base_dir::AbstractString,
        cell_tuples::Vector{Vector{Int}}
    )::Vector{Float64}
    fmt_raw = get(ref, "format", nothing)
    fmt = fmt_raw === nothing ? "json" : lowercase(String(fmt_raw))
    fmt == "json" ||
        throw(
        InlineTestError(
            "from_file reference format '$(fmt)' is not supported " *
                "(v1 supports \"json\" only)"
        )
    )
    path_raw = get(ref, "path", nothing)
    path_raw === nothing && throw(InlineTestError("from_file reference is missing `path`"))
    p = String(path_raw)
    resolved = isabspath(p) ? p : joinpath(String(base_dir), p)
    isfile(resolved) ||
        throw(InlineTestError("from_file reference file not found: $(resolved)"))
    data = JSON3.read(read(resolved, String))
    isempty(cell_tuples) &&
        throw(InlineTestError("from_file reference: field has no cells"))
    nd = length(cell_tuples[1])
    exts = Int[maximum(c[d] for c in cell_tuples) for d in 1:nd]
    return Float64[_nested_at(data, c, exts) for c in cell_tuples]
end

"""
    _ephemeral_injected_file(file, source_path, mname, imports, base_dir) -> EsmFile

esm-spec §9.7.10 form C: build a throwaway [`EsmFile`](@ref) in which component
`mname` has the test's `imports` (raw §9.7.2 entries) appended to its own
`expression_template_imports`, so the ordinary import resolver + §9.6.3 fixpoint
lower its rewrite-targets under the test-chosen discretization. The persisted
`file` is never mutated. The raw base is re-read from `source_path` when `input`
was a path (relative `ref`s resolve against its directory), else re-serialized
from the loaded `file` (`base_dir` anchors the injected `ref`s). This is what
lets one test suite exercise a discretization-agnostic PDE leaf under several
schemes with no conflict between tests.
"""
function _ephemeral_injected_document(
        file::EsmFile, source_path::Union{Nothing, AbstractString},
        mname::AbstractString, imports
    )
    raw = source_path !== nothing ?
        _to_native_json(_parse_document_text(read(String(source_path), String), String(source_path))) :
        serialize_esm_file(file)
    # The old spellings read as the new ones first (esm-spec §9.6.12), so a
    # component's `expression_template_imports` and the test's appended
    # `operator_imports` are one list, not two spellings of one field.
    raw = _wire_old_spellings(raw)
    injected = false
    for kind in ("models", "reaction_systems")
        comps = get(raw, kind, nothing)
        comps isa AbstractDict || continue
        haskey(comps, String(mname)) || continue
        comp = comps[String(mname)]
        comp isa AbstractDict || continue
        existing = get(comp, "operator_imports", nothing)
        base = existing === nothing ? Any[] : Any[e for e in existing]
        for e in imports
            push!(base, _to_native_json(e))
        end
        comp["operator_imports"] = base
        injected = true
        break
    end
    injected || throw(
        InlineTestError(
            "component '$(mname)' not found for per-test injection (esm-spec §9.7.10)",
            ERROR_CODES.UNDEFINED_SYSTEM
        )
    )
    return raw
end

function _ephemeral_injected_file(
        file::EsmFile, source_path::Union{Nothing, AbstractString},
        mname::AbstractString, imports, base_dir::AbstractString
    )::EsmFile
    raw = _ephemeral_injected_document(file, source_path, mname, imports)
    f = load_string(JSON3.write(raw); base_path = String(base_dir))
    return resolve_subsystem_refs!(f, String(base_dir))
end

# Relative slack when matching an assertion's `time` against the solver's
# saved time points: `saveat` hits the requested times only to solver/Float64
# precision, so accept the nearest saved point within this relative tolerance
# (scaled by `max(1, |t|)`). 1e-9 sits far above Float64 roundoff accumulation
# yet far below any two distinct assertion times in practice.
const _SAVED_TIME_RTOL = 1.0e-9

# ---------------------------------------------------------------------------
# Per-assertion evaluation — the §6.6.5 scalar-selection / reduction machinery,
# split out of `run_inline_tests` so the driver stays a flat loop. Returns the
# scalar `actual`; throws [`InlineTestError`](@ref) on any spec-relevant failure
# (the driver records it as an `ERROR` result).
# ---------------------------------------------------------------------------
function _evaluate_assertion(
        a, sim, var_map::AbstractDict,
        insp::BuildProducts, eval_file::EsmFile,
        mname::AbstractString,
        resolved_base::AbstractString,
        renames::AbstractDict = Dict{String, String}();
        ctx = nothing, problem = nothing, forcing_time = nothing
    )::Float64
    # Both target forms require a saved sample at the requested time.
    isempty(sim.t) &&
        throw(InlineTestError("no saved state at t=$(a.time) (empty trajectory)"))
    ti = argmin(abs.(sim.t .- a.time))
    abs(sim.t[ti] - a.time) <= _SAVED_TIME_RTOL * max(1.0, abs(a.time)) ||
        throw(InlineTestError("no saved state at t=$(a.time) (nearest $(sim.t[ti]))"))
    if a.expression !== nothing
        values = Dict{String, Float64}("t" => a.time)
        for name in sort!(collect(free_variables(a.expression)))
            name == "t" && continue
            sample = Assertion(name, a.time, a.expected)
            values[name] = _evaluate_assertion(
                sample, sim, var_map, insp, eval_file, mname, resolved_base, renames;
                ctx, problem, forcing_time
            )
        end
        return evaluate_expr(a.expression, values)
    end
    state = sim.u[ti]
    # A scoped `variable` reads the component it names (schema
    # `Assertion.variable`); every lookup below runs against that owner.
    owner, loc = _asserted_instance(
        eval_file, problem, _resolve_asserted_name(eval_file, mname, String(a.variable))...
    )
    # A scoped name is read ONLY under the name its owner holds; the bare-name
    # fallbacks that serve an unscoped assertion would reach a same-named row
    # of another component.
    scoped = owner != String(mname)
    observed(variable) = _sample_observed(
        sim, ti, problem, insp, eval_file, owner, variable, var_map; ctx, forcing_time
    )

    if a.coords === nothing && a.reduce === nothing
        slot = scoped ? _scoped_scalar_slot(var_map, owner, loc, renames) :
            _scalar_slot(var_map, loc, owner, renames)
        slot == 0 || return state[slot]
        # Not an ODE state — so an OBSERVED, a variable the document defines by
        # an algebraic equation rather than a time derivative, which esm-spec
        # §6.6 makes as assertable as a state (`tests/valid/units_propagation.esm`).
        #
        # `_observed_field` already answers for one: it treats a SHAPELESS
        # observed as rank 0 (one empty cell index) precisely so a contracted
        # scalar is readable, and it puts the trajectory sample in scope, so a
        # state-DEPENDENT observed evaluates at the state the solver had. Same
        # function, same scope, same ordering as the `coords` / `reduce` path
        # below — this is a second entry to it, not a second evaluator.
        obs = observed(loc)
        if obs === nothing
            # An element name (`z[2,3]`) of an ARRAY observed reads that one
            # cell of its field (§6.6.5): its shape declared, or the one the
            # build gave a variable declared without one (esm-spec §4.3.4).
            elem = _parse_cell_key(loc)
            elem === nothing || (obs = observed(first(elem)))
            obs === nothing && _refuse_unmatched_assertion(var_map, a.variable, owner, loc, "scalar state")
            field, cell_tuples = obs
            pos = findfirst(==(last(elem)), cell_tuples)
            pos === nothing && throw(
                InlineTestError("no grid sample at cell [$(join(last(elem), ","))] of '$(a.variable)'")
            )
            return field[pos]
        end
        field, cell_tuples = obs
        # A SHAPED observed named by a bare assertion is a different error from
        # an absent one: §6.6.5 says pick a cell with `coords` or collapse the
        # field with `reduce`, and silently returning element one would answer a
        # question the author did not ask.
        length(field) == 1 || throw(
            InlineTestError(
                "'$(a.variable)' is a field of $(length(field)) cells; a scalar " *
                    "assertion on it needs `coords` or `reduce` (esm-spec §6.6.5)"
            )
        )
        isempty(cell_tuples) || isempty(first(cell_tuples)) || throw(
            InlineTestError(
                "'$(a.variable)' is a shaped variable; a scalar assertion on it " *
                    "needs `coords` or `reduce` (esm-spec §6.6.5)"
            )
        )
        return field[1]
    end

    # `coords` validation runs BEFORE field materialization so a coords
    # assertion on a scalar variable fails with the §6.6.5 coords-specific
    # message.
    coords_target = nothing
    if a.coords !== nothing
        shape = _asserted_shape(eval_file, problem, owner, loc)
        coords_target = _coords_cell(a.coords, shape, _shape_extents(insp, eval_file, shape))
    end

    field, cell_tuples = _sample_field(
        sim, ti, problem, insp, eval_file, mname, owner, loc, var_map, a.variable; ctx, forcing_time
    )

    if coords_target !== nothing
        pos = findfirst(==(coords_target), cell_tuples)
        pos === nothing && throw(
            InlineTestError(
                "no grid sample at cell " *
                    "[$(join(coords_target, ","))] of '$(a.variable)'"
            )
        )
        return field[pos]
    end

    ref = nothing
    if a.reference !== nothing
        if a.reference isa ASTExpr
            # Model parameters (load-time constants) are in scope for a §6.6.5
            # analytic `reference`; state is not. `insp.params` carries the
            # build's resolved scalar params (override-or-default). The field's
            # dimension names are in scope too, bound per cell
            # (`bind_dimension_names`).
            dims = try
                _asserted_shape(eval_file, problem, owner, loc)
            catch err
                err isa InlineTestError ? String[] : rethrow()
            end
            scope = _param_scope_with_aliases(insp.params, String(owner))
            # The ARRAY half of the §6.6.5 clash scope: `evaluate_cellwise`
            # binds `const_arrays` by name, so an array named after a shape
            # index set is a name the reference could already read and the
            # wrap would silently rebind it to the cell index (issue #226).
            # The reference belongs to the component that declares the test,
            # even if the asserted variable names a different component.
            reference = a.reference
            if eval_file.component_templates !== nothing
                root = first(split(mname, '.'; limit = 2))
                kind = _component_at(eval_file, root) isa ReactionSystem ?
                    "reaction_systems" : "models"
                reg = get(eval_file.component_templates, "$kind.$root", nothing)
                reg === nothing || (reference = _expand_expr_refs(reference, reg, nothing, _ExpandCache()))
            end
            const_arrays = insp.const_arrays
            factor_scope = _has_index_set_ref(reference) ?
                _ragged_factor_scope(eval_file.index_sets, const_arrays) : _EMPTY_FACTOR_SCOPE
            if !isempty(factor_scope)
                const_arrays = copy(const_arrays)
                for (name, qualified) in factor_scope
                    const_arrays[name] = const_arrays[qualified]
                end
            end
            arrays = _array_scope_names(
                const_arrays, insp.setup_arrays, insp.forcing_buffer_index,
                _state_free_array_observeds(insp, eval_file, var_map, _indep_var(eval_file))
            )
            # THE SPLIT between the model and the test's oracle. Everything above
            # is a value OF THE MODEL and runs under the plan of the compiler that
            # built it. An analytic `reference` is not: it is the expected value
            # the assertion compares against, written as an expression, so it is
            # evaluated by the interpreter whatever compiler is under test — an
            # oracle has no reason to be compiled, and a strict compiler refusing
            # the test's own answer key would be refusing nothing of the model's.
            ref = _with_compiler_plan(_plan(:interpreter)) do
                bound = bind_dimension_names(
                    reference, dims, scope, arrays;
                    independent_variable = _indep_var(eval_file)
                )
                # An expanded template may introduce named ranges that never pass through model lowering.
                if _has_index_set_ref(bound)
                    bound = _resolve_isr(bound, eval_file.index_sets, insp.derived_extents, factor_scope)
                end
                evaluate_cellwise(
                    bound, cell_tuples;
                    const_arrays, params = scope
                )
            end
        elseif a.reference isa AbstractDict &&
                string(get(a.reference, "type", "")) == "from_file"
            ref = _from_file_reference(a.reference, resolved_base, cell_tuples)
        else
            throw(InlineTestError("unsupported `reference` shape $(typeof(a.reference))"))
        end
    end
    return field_reduce(a.reduce, field; reference = ref)
end

# The observed `loc` of the component at `owner` at saved sample `ti` of
# `sim`, as `(values, cells)` in row-major cell order, or `nothing` when it is
# not an observed of that component (`_assertion_observed`). The live forcing
# is first moved to that sample's time.
function _sample_observed(
        sim, ti, problem, insp, eval_file, owner, loc, var_map; ctx = nothing, forcing_time = nothing
    )
    if sim isa _SampledStates && sim.parameters_changed && ti > 1
        throw(
            InlineTestError(
                "cannot evaluate observed '$loc' at t=$(sim.t[ti]): EarthSciIntegrator changed " *
                    "run parameters through a scheduled map and did not save parameter samples"
            )
        )
    end
    forcing_time === nothing || _seek_test_forcing!(problem, Float64(sim.t[ti]), forcing_time)
    return _assertion_observed(
        problem, insp, eval_file, owner, loc, ctx, sim.u[ti], Float64(sim.t[ti]), var_map;
        current_forcing = forcing_time !== nothing
    )
end

# The whole field of `loc` of the component at `owner` (resolved from
# `variable` by `_resolve_asserted_name` against `mname`) at saved sample `ti`
# of `sim`, as `(values, cells)` sorted by cell: an array state's elements, or
# else an ARRAY OBSERVED (§6.6.5). The trajectory sample is put in scope
# alongside the build's constants and parameters, so a STATE-DEPENDENT observed
# evaluates at the state the solver had; a state-free one never reads those
# names and is unaffected.
function _sample_field(
        sim, ti, problem, insp, eval_file, mname, owner, loc, var_map, variable;
        ctx = nothing, forcing_time = nothing
    )
    cells = owner != String(mname) ? _scoped_state_cells(var_map, owner, loc) :
        _state_cells(var_map, loc, owner)
    isempty(cells) || return Float64[sim.u[ti][slot] for (_, slot) in cells], [c for (c, _) in cells]
    obs = _sample_observed(sim, ti, problem, insp, eval_file, owner, loc, var_map; ctx, forcing_time)
    obs === nothing && _refuse_unmatched_assertion(var_map, variable, owner, loc, "array state")
    return obs
end

# The observed `loc` of the component at `owner`, at the sampled `state` and
# time, as `(values, cells)` in row-major cell order, or `nothing` when it is
# not an observed of that component. A compiler that built its own program
# (`:mtk`) answers out of its compiled system's observed
# equations, as `observed_field` does; otherwise `_observed_field` reads it, and
# the read is reported as one of `observed_field`'s is.
function _assertion_observed(
        prob, insp, file, owner, loc, ctx, state, t, var_map;
        current_forcing::Bool = false
    )
    backend = prob === nothing ? nothing : _compiler_backend(prob.f!)
    if backend === nothing
        return _observed_field(
            insp, file, owner, loc;
            ctx, u = state, t, var_map, data_problem = prob, current_forcing,
            output_name = prob === nothing ? nothing : "$owner.$loc"
        )
    end
    # Any variable the compiled system does not integrate is one of its
    # observeds (its compilation may eliminate a state the document declares).
    model = _component_at(file, owner)
    (model isa Model && haskey(model.variables, loc)) || return nothing
    vals = try
        _backend_observed_field(
            backend, prob, owner * "." * loc;
            u = state, t = t
        )
    catch err
        err isa SimulateError || rethrow()
        return nothing
    end
    shape = _observed_shape(model, model.variables[loc], ctx, owner, loc)
    exts = _shape_extents(insp, file, shape)
    cells = (exts === nothing || prod(exts; init = 1) != length(vals)) ?
        [Int[i] for i in eachindex(vals)] : _row_major_cells(exts)
    return (vals, cells)
end

# esm-spec §9.7.10 form C: resolve the file test `t` runs against. A test
# that injects a discretization runs against an EPHEMERAL instance of
# component `mname` with the test's imports appended to its scope and its
# rewrite-targets lowered; the persisted `file` is never mutated. A test with
# no injection runs against the file as loaded. Returns an `_EngineFailure`
# when the ephemeral build could not be built.
function _resolve_test_target(
        file::EsmFile, input, mname::AbstractString, t,
        resolved_base::AbstractString
    )::Union{EsmFile, _EngineFailure}
    isempty(t.expression_template_imports) && return file
    try
        src = input isa AbstractString ? String(input) : nothing
        return _ephemeral_injected_file(
            file, src, String(mname),
            t.expression_template_imports, resolved_base
        )
    catch err
        _is_resource_error(err) && rethrow()
        return _EngineFailure("per-test discretization injection failed: ", err)
    end
end

# ---------------------------------------------------------------------------
# Simulate engine — the tree-walk execution strategy plugged into the unified
# per-test frame (`_run_test_frame!`, run_tests.jl). Per test: resolve the
# §9.7.10 form-C injection target, `solve` with the assertion times as
# `saveat`, then evaluate each assertion against the saved fields. The solve
# flattens the file (models + coupling) into ONE runnable system named
# "Flattened", so no model_name is passed; element names keep their
# owning-model prefix, which the `_state_cells` / `_scalar_slot` lookups
# resolve per assertion.
# ---------------------------------------------------------------------------
struct SimulateTestEngine
    file::EsmFile            # document as loaded
    input::Any               # original `run_inline_tests` input (path or EsmFile)
    mname::String
    resolved_base::String
    alg::Any
    reltol::Union{Nothing, Float64}
    abstol::Union{Nothing, Float64}
    # Caller-supplied SEEDS from an `InlineTestOptions` (empty when there is
    # none). They sit BENEATH each test's own maps — see `_engine_setup`.
    seed_p::AbstractDict
    seed_u0::AbstractDict
    # Which compiler builds each test's problem (API_SPEC §5.8). A runner that
    # could not name one could only ever exercise the default, which is the
    # single compiler a compiler-agreement fixture has no need to re-check.
    compiler::Symbol
    # `file` loaded, checked and flattened once for every test that runs
    # against it (`_prepare_tests_document`), or why that failed.
    prep::Union{PreparedRun, _EngineFailure}
    provider_cache::Union{Nothing, String}
    # Called as `on_problem(test, prob)` with each problem the engine builds,
    # before it is integrated or evaluated (`nothing`: no call).
    on_problem::Any
end

# Per-test handle: the successful simulation plus the build-observability sink
# (assertions on ARRAY OBSERVEDS evaluate their resolved expression from
# `insp` — see `_observed_field`) and the file the assertions resolve shapes
# against (the ephemeral injected file when the test injects a discretization).
struct _SimulateHandle
    sim::Any                      # the SciML solution `solve(prob, alg)` returned
    var_map::AbstractDict{String, Int}     # state-element name → flat index (from the problem)
    insp::BuildProducts
    eval_file::EsmFile
    # The states an `operator_compose` renaming match DELETED, mapped onto the
    # survivors (issue #230). An assertion names its component's LOCAL variable,
    # which a merge may have folded onto another component's.
    merged_renames::Dict{String, String}
    # The compiler that built the problem. Every model-side value an assertion
    # reads is evaluated under this compiler's plan (esm-libraries-spec
    # §2.5.10), so a strict build refuses here exactly what it refuses at
    # `observed_field(prob, name)`.
    compiler::Symbol
    # The problem's compiled-observed-program context (observed_program.jl):
    # an assertion on an observed reads it through the same program
    # `observed_field(prob, name; u, t)` runs.
    ctx::Any
    # The problem owns the ingested data and any compiler-specific observeds.
    problem::EsmProblem
    forcing_time::Base.RefValue{Union{Nothing, Float64}}
end

# A state trajectory sampled at given times: what the runner reads from a
# solution, and all it reads. Duck-typed on `.t` / `.u` / `.retcode`, the three
# members `_evaluate_assertion` and `_engine_setup` read, so this file stays
# solver-free; a SciML solution satisfies the same three. `u[i]` is the state
# at `t[i]` in the problem's own layout (`prob.var_map`). `message` says why a
# run that is not `:Success` stopped, for the error row; empty otherwise.
#
# Two producers build one. The first is the stand-in for a solution when the
# document has NOTHING TO INTEGRATE (`_static_solution`): the asserted times,
# an empty state vector at each, and a successful retcode. A document whose
# equations are all algebraic declares no state, and handing its zero-length
# `u0` to an ODE integrator is not a degenerate solve that returns the initial
# state — OrdinaryDiffEq's dense interpolant reads element one of the state
# and throws `BoundsError: attempt to access 0-element Vector{Float64} at index
# [1]` as soon as a saved time is not the span's start. Such a document's
# answers are its OBSERVED graph, which `_evaluate_assertion` already evaluates
# out of the build's `BuildProducts` with `t` bound to the sampled time, so the
# runner needs nothing from a solver here except the time grid.
#
# The second is an integrator that is not SciML's (`_integrate_test`), which
# hands back its states at the assertion times. Observeds are then evaluated
# here from those states, by the same path a SciML solution's states take.
struct _SampledStates
    t::Vector{Float64}
    u::Vector{Vector{Float64}}
    retcode::Symbol
    message::String
    parameters_changed::Bool
end
_SampledStates(t, u, retcode::Symbol, message = "") = _SampledStates(t, u, retcode, message, false)

_static_solution(times::Vector{Float64}) =
    _SampledStates(times, [Float64[] for _ in times], :Success)

# Why a solution that is not `:Success` stopped, when it says.
_failure_detail(sim) = ""
_failure_detail(sim::_SampledStates) = sim.message

"""
    EarthSciIntegratorAlg()

The `alg` that runs [`run_inline_tests`](@ref) on EarthSciIntegrator instead of
a SciML ODE solver. Pass it as `run_inline_tests(path; alg = EarthSciIntegratorAlg())`
or in an [`InlineTestOptions`](@ref). It needs EarthSciIntegrator loaded
(`using EarthSciIntegrator`), which activates the `EarthSciASTEarthSciIntegratorExt`
extension.

Each test with states to integrate is planned and run on EarthSciIntegrator over
the test's `time_span`, sampled at exactly its assertion times:

* If the document's `solver.external` names a run configuration (esm-spec
  §2.2.6), its model must be the document under test. Its schedule runs over
  the test's interval with in-memory assertion samples. Configured output,
  restart and adjoint settings are skipped. On a fixed-step composition
  schedule, an off-grid assertion can split a macro step unless the schedule
  contains discrete `every` or `map` nodes.
* Otherwise the run is one adaptive leaf over every operator, or one `coupled`
  node when the model has algebraic equations, at the runner's integration
  tolerances (`reltol` / `abstol`, resolved as for any `alg`).
  When the planner cannot infer stiffness because the Jacobian reads forcing
  data, the runner uses Tsit5 for ODEs and TRBDF2 for coupled systems.

The test's `initial_conditions` and `parameter_overrides` are applied to the
integrator's run as they are to the SciML problem: the initial state is the
one `esm_problem` resolved for the test, and each overridden scalar parameter
is set in the run's parameter vector. EarthSciIntegrator builds from a file, so
an override it cannot take that way (an array-valued parameter, or one its plan
does not read as a parameter) or a per-test discretization (esm-spec §9.7.10)
is written into a temporary copy of the document beside its source, so its
relative references resolve, and the copy is removed after the run. A
per-test discretization uses the runner's `base_dir` for its temporary model.
An in-memory document without injected imports is written to a temporary
directory. An external configuration whose output, restart or adjoint
settings are skipped also needs a temporary copy of the configuration and model.

Observeds and every assertion are evaluated by this package from the
integrator's states, as for a SciML solution. After a scheduled map changes
run parameters, observed assertions after the initial sample report an error
because EarthSciIntegrator does not save parameter samples. A test with
nothing to integrate is evaluated without any integrator.
"""
struct EarthSciIntegratorAlg end

# ---------------------------------------------------------------------------
# The seam between the inline-test runner and the integrator that runs a test.
# The runner builds the test's `EsmProblem` (it evaluates every observed and
# assertion from it) and asks `_integrate_test(alg, req)` for the states at the
# assertion times: anything with `.t` / `.u` / `.retcode`, like
# `_SampledStates`. The default hands the problem to SciML's `solve` through
# `_solve_problem`. An integrator that reads the model itself, rather than the
# problem's right-hand side, needs to know which document and which test it is
# running, which `solve(prob, alg)` does not carry; that is what
# `_InlineTestSolve` adds.
# ---------------------------------------------------------------------------
struct _InlineTestSolve
    problem::EsmProblem
    # The sorted, deduplicated assertion times.
    saveat::Vector{Float64}
    # Integration tolerances; `nothing` leaves a default plan at the planner's
    # own (an analysis has no tolerance field).
    reltol::Union{Nothing, Float64}
    abstol::Union{Nothing, Float64}
    # The document as loaded, and the path it was loaded from (`nothing` for
    # an in-memory `EsmFile`).
    file::EsmFile
    source::Union{Nothing, String}
    model_name::String
    test::InlineTest
    # The test's override maps as handed to `esm_problem`: the caller's seeds
    # merged under the test's own, keys scoped to the flattened system.
    parameter_overrides::AbstractDict
    initial_conditions::AbstractDict
    base_path::String
    # Plans shared between the runs of one analysis (`_RunPlans`), or
    # `nothing`: each test plans its own run.
    plans::Any
end

_integrate_test(alg, r::_InlineTestSolve) = _solve_problem(
    r.problem, alg; reltol = r.reltol, abstol = r.abstol, saveat = r.saveat
)

# Implemented by EarthSciASTEarthSciIntegratorExt.
function _earthsci_integrator_solve end

function _integrate_test(alg::EarthSciIntegratorAlg, r::_InlineTestSolve)
    Base.get_extension(@__MODULE__, :EarthSciASTEarthSciIntegratorExt) === nothing && throw(
        SimulateError(
            "EarthSciIntegratorAlg needs the EarthSciIntegrator extension; add " *
                "`using EarthSciIntegrator` so EarthSciASTEarthSciIntegratorExt is active",
            ERROR_CODES.EXTENSION_UNAVAILABLE
        )
    )
    return _earthsci_integrator_solve(alg, r)
end

# The times a document with NOTHING TO INTEGRATE is evaluated at: the asserted
# times inside the declared span, plus the span's own endpoints.
#
# esm-spec §6.6.3 constrains an assertion's `time` to `[time_span.start,
# time_span.end]`. An INTEGRATED document enforces that incidentally — the
# trajectory stops at the span's end, so an assertion past it is refused by the
# saved-time lookup in `_evaluate_assertion` — and Python's runner, which
# samples a dense grid over the span, refuses the same assertion on a STATIC
# document too. A static evaluation has no boundary of its own: evaluating the
# observed graph at whatever number the assertion names would answer `t = 100`
# on a span of `[0, 1]` and report a PASS, a plausible wrong number, and would
# put this binding on a different verdict from Python for one document.
#
# The endpoints are kept whatever the assertions say, so that the refusal names
# the span ("nearest 1.0") instead of reducing over an empty collection, and so
# that a test whose asserted times are ALL out of span — or which has no
# assertions at all — still produces a well-formed evaluation.
function _static_evaluation_times(
        times::AbstractVector{<:Real},
        tstart::Real, tstop::Real
    )::Vector{Float64}
    lo, hi = minmax(Float64(tstart), Float64(tstop))
    out = Float64[lo, hi]
    for x in times
        lo <= x <= hi && push!(out, Float64(x))
    end
    return sort!(unique!(out))
end

# Qualify a test's override keys with the component that OWNS the test.
#
_overrides_or_empty(o) = o === nothing ? Dict{String, Any}() : o

# Lay a caller's SEED under a test's own override map (esm-spec §6.6.2). The
# document is authoritative about its own test, so the test's key wins; the
# seed only supplies what the document left unsaid.
#
# The merge happens BEFORE `_scope_to_component`, so a seed key and a test key
# naming the same variable collide on the one spelling. Merging afterwards
# would instead hand `esm_problem` both `T` and `M.T` — two keys designating
# one parameter, with two values.
function _seeded_overrides(seed::AbstractDict, authored)
    isempty(seed) && return authored
    out = Dict{String, Any}()
    for (k, v) in seed
        out[String(k)] = v
    end
    authored === nothing && return out
    for (k, v) in authored
        out[String(k)] = v
    end
    return out
end

# esm-spec §6.6.2 keys `parameter_overrides` / `initial_conditions` by LOCAL
# name — local to the ENCLOSING component, since a test "exercises one model in
# isolation" (§6.6). The runner hands them to `esm_problem`, which resolves against
# the WHOLE flattened document, where that locality is gone: two mounted
# components that each declare a `T` flatten to `M1.T` / `M2.T`, and the bare
# `T` in `M2`'s test is then AMBIGUOUS document-wide even though it is
# unambiguous where it was written.
#
# So re-attach the scope the runner still knows: a key whose `<model>.<key>`
# form names a real variable of the flattened system is rewritten to it. A key
# that does not (already qualified, a scoped reference the prefix would double
# up, or simply wrong) passes through untouched, so `esm_problem` reports on it
# exactly as it would have.
#
# `scope` is `_test_name_scope(target)`: the flattened system's parameter and
# state names and its merged renames, or `nothing` when the target does not
# flatten (the keys then pass through and `esm_problem` reports the failure).
function _scope_to_component(overrides, mname, scope)
    (overrides === nothing || isempty(overrides) || scope === nothing) && return overrides
    known, renames = scope
    table = NameTable(known)
    out = Dict{String, Any}()
    aliases = Dict{String, Vector{String}}()
    for (rawk, v) in overrides
        key = String(rawk)
        parsed = _parse_cell_key(key)
        stem = parsed === nothing ? key : first(parsed)
        hit = _component_override_key(table, renames, mname, stem)
        if hit.how === :exact || hit.name === nothing
            out[key] = v
        else
            name = parsed === nothing ? hit.name : _cell_key(hit.name, Tuple(last(parsed)))
            push!(get!(aliases, name, String[]), key)
        end
    end
    for (name, keys) in aliases
        haskey(out, name) && continue
        length(keys) == 1 || throw(
            InlineTestError(_override_collision_message("overrides", "variable", name, sort!(keys)))
        )
        out[name] = overrides[only(keys)]
    end
    return out
end

function _component_override_key(table, renames, mname, key)
    key in table.names && return KeyResolution(key, :exact, String[])
    qualified = string(mname, ".", key)
    for spelling in (qualified, key)
        survivor = get(renames, spelling, spelling)
        survivor in table.names && return KeyResolution(survivor, :suffix, String[])
    end
    return resolve_key(table, key)
end

function _test_name_scope(target::Union{EsmFile, PreparedRun, _EngineFailure})
    target isa _EngineFailure && return nothing
    flat = target isa PreparedRun ? target.flat : try
            flatten(target)
    catch err
            err isa EarthSciASTError || rethrow()
            return nothing
    end
    known = union(
        Set{String}(String(n) for n in keys(flat.parameters)),
        Set{String}(String(n) for n in keys(flat.state_variables))
    )
    return (known, flat.metadata.merged_variable_renames)
end

# `file` loaded, checked and flattened once for all of its tests: the
# document-level refusals and `flatten`, without a compiler's own refusals,
# which each test's `esm_problem` applies to the prepared run. A failure is
# every such test's failure, reported as its build would have reported it.
function _prepare_tests_document(file::EsmFile)
    return try
        _prepare_run(file; refuse_file = (_, _) -> nothing, refuse_flat = _ -> nothing)
    catch err
        _is_resource_error(err) && rethrow()
        _EngineFailure("simulation failed: ", err)
    end
end

function _test_providers(target::EsmFile, time_span, cache_root, scoped_p, scope, extent_providers)
    target.data_sources === nothing && return nothing
    cache_root === nothing && return nothing
    origin = time_origin(target)
    window = (origin + time_span.start, origin + time_span.stop)
    # The test times are already relative to the model's clock. Record the
    # default Unix epoch explicitly so EarthSciIO uses the window to bound
    # its refreshes without making the test's start a different time origin.
    domain = something(target.domain, Domain())
    temporal = something(domain.temporal, Dict{String, Any}())
    if all(key -> isempty(something(get(temporal, key, nothing), "")), ("reference_time", "start"))
        clock = merge(temporal, Dict("reference_time" => "1970-01-01T00:00:00Z"))
        target = reconstruct(target; domain = reconstruct(domain; temporal = clock))
    end
    # Only the sources with a reader, declared or inferred from the location,
    # are read. The consumers of the rest are left unbound, as every binding's
    # runner leaves them without EarthSciIO (CONFORMANCE_SPEC §5.46); naming
    # the readable ones is what keeps `providers_from_document` from refusing
    # the others (esm-spec §8.1.1).
    loaders = [
        name for (name, ds) in target.data_sources
            if reader_format(ds.metadata, ds.source.url_template) !== nothing
    ]
    isempty(loaders) && return nothing
    pins = _overrides_or_empty(scoped_p)
    renames = scope === nothing ? nothing : last(scope)
    pin_key(key) = renames === nothing ? key : get(renames, key, key)
    # Whole-parameter overrides supply the values. The source may still size
    # the grid when no active provider can discover its extent.
    skip_consumer = isempty(pins) ? nothing : key -> haskey(pins, pin_key(key))
    function pin_supplies_extent(key, shape, mp)
        value = pins[pin_key(key)]
        value isa AbstractArray && !isempty(value) || return false
        shape isa AbstractVector && !isempty(shape) || return false
        # Extent discovery reads the leading delivered axis. A whole pin that
        # fills that axis on the resolved grid can also supply its length.
        axis_metaparameters = target.extent_axis_metaparameters
        axis_metaparameters === nothing && return false
        get(axis_metaparameters, first(shape), nothing) == mp || return false
        extents = _declared_shape_extents(shape, target.index_sets, _EMPTY_DERIVED_EXTENTS)
        return extents !== nothing && size(value) == Tuple(extents)
    end
    return providers_from_document(
        target; cache_root, window, loaders, _skip_consumer = skip_consumer,
        _pin_supplies_extent = pin_supplies_extent, _extent_providers = extent_providers
    )
end

# A typed document has no open metaparameters. Check the discovered samples
# against its bound parameter shapes and give the builder fixed samples.
struct _InlineTestExtentSample{T}
    field::T
end
provider_refresh_times(::_InlineTestExtentSample) = Float64[]
provider_sample(p::_InlineTestExtentSample, ::Real) = p.field

function _prebound_test_providers(target::EsmFile, providers::AbstractDict, t0)
    traits = _describe_providers(providers)
    _, discovered = _discover_loader_extents(providers, traits, Dict{String, Int}(), Float64(t0))
    isempty(discovered) && return providers
    shapes = _provider_declared_shapes(flatten(target), keys(discovered))
    out = Dict{String, Any}(providers)
    for (key, field) in discovered
        shape = get(shapes, key, nothing)
        shape === nothing && throw(
            InlineTestError(
                "cannot check the discovered extent of '$key' against this loaded file; " *
                    "run its tests from the document path",
                ERROR_CODES.INVALID_ARGUMENT
            )
        )
        _check_forcing_shape(field, key, shape)
        out[key] = _InlineTestExtentSample(field)
    end
    return out
end

# Each test owns its problem. After the solve, move its live forcing buffers
# and caches to the last refresh at or before the saved assertion time.
function _seek_test_forcing!(prob::EsmProblem, t::Float64, forcing_time)
    isempty(prob.discrete_providers) && return nothing
    forcing_time[] === t && return nothing
    lo, hi = prob.tspan
    samples = IdDict{Any, Any}()
    for (key, provider) in prob.discrete_providers
        sample = get!(samples, provider) do
            anchor = maximum(
                (q for q in provider_refresh_times(provider) if lo <= q <= min(t, hi)); init = lo
            )
            provider_sample(provider, anchor)
        end
        _write_forcing!(prob.param_buffers[key], key, sample)
    end
    notify_forcing_refresh!(prob)
    prob.dm.refresh!()
    forcing_time[] = t
    return nothing
end

# Build and run test `t`'s problem, sampled at `times`. An analysis run
# (`analysis = true`) is integrated even when it has no states, and shares the
# plans in `plans` with the other runs of its analysis.
function _engine_setup(
        e::SimulateTestEngine, t;
        times = sort!(unique(Float64[a.time for a in t.assertions])),
        analysis::Bool = false, plans = nothing
    )
    local prob, sim, eval_file
    # An analysis run that cannot be built or planned is an error for its
    # whole analysis; only a run that integrates and fails is its own failure.
    refuse(f::_EngineFailure) = analysis ? throw(InlineTestError(f.message, something(f.code, ""))) : f
    try
        p = _seeded_overrides(e.seed_p, t.parameter_overrides)
        u0 = _seeded_overrides(e.seed_u0, t.initial_conditions)
        # With a path, a provider may have to discover extents before the test's
        # injected document can load. Use the loaded document's names in that case.
        target = e.input isa AbstractString ? e.file :
            _resolve_test_target(e.file, e.input, e.mname, t, e.resolved_base)
        target isa _EngineFailure && return refuse(target)
        needs_scope = !isempty(something(p, ())) || !isempty(something(u0, ()))
        scope = needs_scope ? _test_name_scope(target === e.file ? e.prep : target) : nothing
        scoped_p = _scope_to_component(p, e.mname, scope)
        extent_providers = e.input isa AbstractString && !isempty(something(scoped_p, ())) ?
            Dict{String, Any}() : nothing
        providers = _test_providers(e.file, t.time_span, e.provider_cache, scoped_p, scope, extent_providers)
        metaparameters = Dict{String, Int}()
        if extent_providers !== nothing && !isempty(extent_providers)
            metaparameters, _ = _discover_loader_extents(
                extent_providers, _describe_providers(extent_providers), metaparameters, Float64(t.time_span.start)
            )
        end
        has_data = !isempty(metaparameters) || !isempty(something(providers, ()))
        if has_data && e.input isa AbstractString
            # Let the problem loader bind discovered extents on the original
            # source, including the raw document with per-test imports.
            input = isempty(t.expression_template_imports) ? e.input :
                _ephemeral_injected_document(target, e.input, e.mname, t.expression_template_imports)
        else
            if e.input isa AbstractString
                target = _resolve_test_target(e.file, e.input, e.mname, t, e.resolved_base)
                target isa _EngineFailure && return refuse(target)
                if target !== e.file && needs_scope
                    scope = _test_name_scope(target)
                    scoped_p = _scope_to_component(p, e.mname, scope)
                end
            end
            if providers !== nothing && !isempty(providers)
                providers = _prebound_test_providers(target, providers, t.time_span.start)
                input = target
            elseif target === e.file
                e.prep isa _EngineFailure && return refuse(e.prep)
                input = e.prep
            else
                input = target
            end
        end
        scoped_u0 = _scope_to_component(u0, e.mname, scope)
        strip = ()
        if e.alg isa EarthSciIntegratorAlg && e.compiler in (:native, :interpreter) &&
                Base.get_extension(@__MODULE__, :EarthSciASTEarthSciIntegratorExt) !== nothing
            prep = target === e.file ? e.prep : _prepare_tests_document(target)
            if prep isa PreparedRun && any(eq -> _strippable_implicit(eq.lhs), prep.flat.equations)
                # EarthSciIntegrator solves the full algebraic system. The
                # core only needs a state layout and an observed evaluator,
                # which the regular strip/expose path provides.
                strip = ("algebraic",)
                input isa PreparedRun && (input = target)
            end
        end
        prob = esm_problem(
            input, (t.time_span.start, t.time_span.stop);
            p = _overrides_or_empty(scoped_p), u0 = scoped_u0,
            compiler = e.compiler, providers, metaparameters, base_path = e.resolved_base, strip
        )
        e.on_problem === nothing || e.on_problem(t, prob)
        # The problem's prepared file carries any provider-discovered extents.
        eval_file = prob.build.seed === nothing || !has_data ?
            target : something(prob.build.seed.prep.file, target)
        # A document with NOTHING TO INTEGRATE is EVALUATED, not solved.
        #
        # esm-spec §6.6.3 defines an assertion's `time` as "Simulation time at
        # which to evaluate the assertion; must lie in `[time_span.start,
        # time_span.end]`": it constrains the value and says *evaluate*, not
        # *integrate to*. An algebraic document is still a function of `t` — the
        # diurnal solar-geometry component that found this is declination, hour
        # angle and zenith cosine, all algebraic in `t` — and
        # `_evaluate_assertion` binds `t` to each sampled time before reading
        # the observed graph, so every asserted time answers on its own terms.
        # The grid is restricted to the declared span, because the same clause
        # says the time "must lie in `[time_span.start, time_span.end]`" and a
        # static evaluation is the one path with no boundary of its own
        # (`_static_evaluation_times`).
        sim = isempty(prob.u0) && !analysis ?
            _static_solution(
                _static_evaluation_times(
                    times, t.time_span.start,
                    t.time_span.stop
                )
            ) :
            _integrate_test(
                e.alg, _InlineTestSolve(
                    prob, times, e.reltol, e.abstol, e.file,
                    e.input isa AbstractString ? String(e.input) : nothing,
                    e.mname, t, _overrides_or_empty(scoped_p),
                    _overrides_or_empty(scoped_u0), e.resolved_base, plans
                )
            )
    catch err
        (analysis || _is_resource_error(err)) && rethrow()
        return _EngineFailure("simulation failed: ", err)
    end
    # `retcode` is a SciML `ReturnCode` (§2.5.3); compare it by name so this
    # core file stays solver-free.
    if !analysis
        failure = _sample_failure(sim)
        failure === nothing || return failure
    end
    return _SimulateHandle(
        sim, prob.var_map, prob.build.products, eval_file,
        Dict{String, String}(prob.merged_renames),
        compiler(prob), _obs_ctx(prob), prob, Ref{Union{Nothing, Float64}}(nothing)
    )
end

function _sample_failure(sim)
    Symbol(sim.retcode) === :Success && return nothing
    detail = _failure_detail(sim)
    return _EngineFailure(
        "solver retcode $(sim.retcode)" * (isempty(detail) ? "" : ": " * detail), nothing
    )
end

# Under the plan of the compiler that BUILT the problem, not the process default:
# the observeds and states an assertion reads are evaluations of the model, and
# §2.5.10 puts every one of them under that compiler's refusal rule.
_engine_actual(e::SimulateTestEngine, h::_SimulateHandle, a) =
    _with_compiler_plan(_problem_plan(h.problem)) do
    _evaluate_assertion(
        a, h.sim, h.var_map, h.insp, h.eval_file, e.mname,
        e.resolved_base, h.merged_renames; ctx = h.ctx, problem = h.problem,
        forcing_time = h.forcing_time
    )
end

_engine_error_message(::SimulateTestEngine, err) =
    "assertion evaluation failed: $(sprint(showerror, err))"

"""
    InlineTestOptions(; model_name=nothing, alg=nothing, reltol=nothing,
                      abstol=nothing, base_dir=nothing,
                      initial_conditions=nothing, parameter_overrides=nothing)

Per-document overrides for [`run_inline_tests`](@ref), returned by its
`options_for` callback.

Every field is optional, and a field left `nothing` INHERITS the value passed
to `run_inline_tests` itself — so a callback that cares about one document's
solver and nothing else returns `InlineTestOptions(alg=Rodas5())` and the rest
of the run is unchanged.

This record exists so that site-specific policy stays at the site. A CI gate
over a model corpus routinely carries basename-keyed tables — a stiff-solver
map, an initial-condition seed for the documents whose tests do not state one
— and each of those is a reason the gate could not call the library entry and
re-implemented esm-spec §6.6 instead. One callback absorbs all of them without
this module learning anything about the corpus.

`initial_conditions` / `parameter_overrides` are SEEDS: they are laid BENEATH
each test's own maps, so a test that states a value keeps it and a test that is
silent gets the caller's. They are merged with the test's map before
`_scope_to_component` runs, and so are keyed and resolved exactly like a test's
own keys — which is what makes the precedence well defined.
"""
Base.@kwdef struct InlineTestOptions
    model_name::Union{Nothing, AbstractString} = nothing
    alg::Any = nothing
    reltol::Union{Nothing, Float64} = nothing
    abstol::Union{Nothing, Float64} = nothing
    base_dir::Union{Nothing, AbstractString} = nothing
    initial_conditions::Union{Nothing, AbstractDict} = nothing
    parameter_overrides::Union{Nothing, AbstractDict} = nothing
    # Which compiler builds this document's problems (API_SPEC §5.8); `nothing`
    # defers to the `run_inline_tests` keyword, which itself defaults to the
    # strict `:native`.
    compiler::Union{Nothing, Symbol} = nothing
end

# The document's TEST-BEARING components, models first and then reaction
# systems, each in the document's own key order.
#
# esm-spec §6.6 hangs `tests` off a component, and the schema gives
# `reaction_systems` the same `tests` / `tolerance` members it gives `models`.
# Both maps are walked: a component with no rows and a component that was
# never looked at are indistinguishable in the result list.
#
# Reaction-system species are 0-D, so their assertions take the pointwise
# (scalar-slot) form; nothing about the build changes, because the whole
# document is flattened either way and a species becomes an ordinary state.
function _test_components(file::EsmFile, model_name)
    out = Tuple{String, Symbol, Any}[]
    for (kind, container) in (
            (:model, file.models),
            (:reaction_system, file.reaction_systems),
        )
        container === nothing && continue
        for (name, component) in container
            model_name !== nothing && String(name) != String(model_name) && continue
            isempty(component.tests) && continue
            push!(out, (String(name), kind, component))
        end
    end
    return out
end

# Resolve `run_inline_tests`' `inputs` to a flat vector of documents: a path
# stays a path, a directory expands to the `.esm` files under it, an `EsmFile`
# stays itself. An `AbstractString` and an `EsmFile` are SINGLE inputs — neither
# is iterated element-wise.
function _expand_inputs(inputs)
    items = (inputs isa AbstractString || inputs isa EsmFile) ? Any[inputs] :
        (
            applicable(iterate, inputs) ? collect(Any, inputs) :
            throw(
                ArgumentError(
                    "run_inline_tests expects a path, an EsmFile, a " *
                    "directory or an iterable of those, got $(typeof(inputs))"
                )
            )
        )
    out = Any[]
    for item in items
        if item isa EsmFile
            push!(out, item)
        elseif item isa AbstractString
            p = String(item)
            isdir(p) ? append!(out, discover_esm_files([p]; root = p, exclude = String[])) :
                push!(out, p)
        else
            throw(ArgumentError("run_inline_tests: $(typeof(item)) is not a path or EsmFile"))
        end
    end
    return out
end

# The one ERROR row a document that could not be LOADED contributes to a batch.
# A corpus run must not lose a file to one bad document, and must not lose it
# SILENTLY either — a document that vanishes from the result list is
# indistinguishable from one that passed.
_load_failure_result(path::AbstractString, err) = AssertionResult(
    String(path), :file, String(path), "<load>", 0, "", NaN, NaN, nothing,
    ERROR, "load failed: $(sprint(showerror, err))", 0.0, nothing, 0.0, 0.0,
    _result_code(err)
)

# Fold one document's `InlineTestOptions` onto the call-level defaults: a field
# the override left `nothing` inherits, every other field wins.
_opt_or(::Nothing, _field, fallback) = fallback
_opt_or(o::InlineTestOptions, field::Symbol, fallback) =
    (v = getfield(o, field); v === nothing ? fallback : v)
_opt_dict(::Nothing, _field) = Dict{String, Any}()
_opt_dict(o::InlineTestOptions, field::Symbol) =
    (v = getfield(o, field); v === nothing ? Dict{String, Any}() : v)

"""
    run_inline_tests(inputs; model_name=nothing, alg=nothing, reltol=nothing,
                     abstol=nothing, base_dir=nothing, compiler=:native,
                     options_for=nothing, on_problem=nothing)
        -> Vector{AssertionResult}

Run every inline test (esm-spec §6.6, including the §6.6.5 field assertions) of
the selected component(s) of `inputs` through [`esm_problem`](@ref) and `solve`,
and return one [`AssertionResult`](@ref) per assertion, carrying the actual
value alongside pass/fail.

`inputs` is a path to a `.esm` file, a loaded [`EsmFile`](@ref), a directory
(walked recursively for `*.esm`, sorted), or any iterable of those. Results are
concatenated in input order; `models` run before `reaction_systems`.

Per test: `solve(esm_problem(input, (time_span.start, time_span.stop); compiler),
alg; reltol, abstol, saveat=<assertion times>)` with the test's
`initial_conditions` / `parameter_overrides` applied. Each assertion then reads
the asserted variable at its time: a scalar sample, a point sample per `coords`
(1-based index space, nearest index, exact ties rounding down), or a reduction
per `reduce` (error norms against a `reference`: an analytic expression,
evaluated with [`evaluate_cellwise`](@ref), or a
`{type: "from_file", path, format?}` JSON snapshot resolved against `base_dir`).
`base_dir` defaults to the `.esm` file's directory, else the working directory.
If EarthSciIO is loaded, declared data sources feed the integration and can be
asserted by their consuming parameter names. Load the EarthSciIO reader
extension required by the declared format, such as Parquet2 for Parquet.

Assertion tolerances resolve per field over four levels (esm-spec §6.6.4:
assertion > test > model > `rel=1e-6`), and the pass predicate, wall-time
accounting and JUnit output ([`write_junit_xml`](@ref)) are those of
[`run_esm_tests`](@ref) (both runners share `_run_test_frame!`).

Keywords:
* `alg` — the ODE algorithm for every document. Left `nothing`, each document
  gets `Rodas5P` when it declares `solver.stiffness: "high"` (esm-spec §2.2),
  else `Tsit5`; that needs OrdinaryDiffEqRosenbrock or OrdinaryDiffEqTsit5
  loaded, and a document with tests and no available solver raises an
  `ArgumentError`. [`EarthSciIntegratorAlg`](@ref) runs the tests on
  EarthSciIntegrator instead.
* `reltol` / `abstol` — integration tolerances (not the assertion tolerances
  above). Each resolves most-specific first: an `options_for` override, this
  keyword, the document's `solver.reltol` / `solver.abstol`, then
  `DEFAULT_TEST_RELTOL` / `DEFAULT_TEST_ABSTOL`.
* `compiler` — passed to `esm_problem` for every test.
* `options_for` — called once per document, before it is loaded, with its path
  (or the `EsmFile` when there is none); returns an [`InlineTestOptions`](@ref)
  whose non-`nothing` fields override the keywords for that document, or
  `nothing`.
* `on_problem` — called as `on_problem(test, prob)` with the [`EsmProblem`](@ref)
  built for each test, before it is integrated, so a caller can check the build
  the assertions run on. It must not modify `prob`. An error it throws fails the
  test's assertions as a build error would.

A document that fails to load throws when `inputs` names a single document; in
a batch (an iterable or a directory) it contributes one error row with
`container_kind = :file`, `test_id = "<load>"`, and the path in both `file`
and `container_name` (also exposed as `model`). For other rows, `file` is the
path the document was loaded from (`""` for an in-memory `EsmFile`).
"""
function run_inline_tests(
        inputs; model_name::Union{Nothing, AbstractString} = nothing,
        alg = nothing,
        reltol::Union{Float64, Nothing} = nothing,
        abstol::Union{Float64, Nothing} = nothing,
        base_dir::Union{Nothing, AbstractString} = nothing,
        compiler::Symbol = :native,
        options_for = nothing,
        on_problem = nothing
    )
    documents = _expand_inputs(inputs)
    batch = !(
        (inputs isa EsmFile) ||
            (inputs isa AbstractString && !isdir(String(inputs)))
    )
    results = AssertionResult[]
    for document in documents
        o = options_for === nothing ? nothing : options_for(document)
        (o === nothing || o isa InlineTestOptions) || throw(
            ArgumentError(
                "options_for must return an InlineTestOptions or nothing, got $(typeof(o))"
            )
        )
        file = document
        if document isa AbstractString
            file = try
                load_path(String(document))
            catch err
                batch || rethrow()
                push!(results, _load_failure_result(document, err))
                continue
            end
        end
        file isa EsmFile || throw(
            ArgumentError(
                "run_inline_tests expects a path or EsmFile, got $(typeof(document))"
            )
        )
        _run_document_tests!(
            results, file, document, o;
            model_name, alg, reltol, abstol, base_dir, compiler, on_problem
        )
    end
    return results
end

# Run one document's inline tests, appending to `results`. `document` is the
# path it was loaded from, or the `EsmFile` itself — it anchors `from_file`
# references and the §9.7.10 per-test injection. The per-document body of
# `run_inline_tests`.
function _run_document_tests!(
        results, file::EsmFile, document, o;
        model_name, alg, reltol, abstol, base_dir, compiler, on_problem
    )
    d_model_name = _opt_or(o, :model_name, model_name)
    # Resolved BEFORE anything is picked or built for this document, because a
    # document with no tests is most of a corpus and must cost nothing — and,
    # more sharply, must not be able to fail: picking a solver for it below can
    # throw when no OrdinaryDiffEq package is loaded, and a document with
    # nothing to integrate has no business demanding an integrator.
    components = _test_components(file, d_model_name)
    isempty(components) && return results
    d_alg = _opt_or(o, :alg, alg)
    if d_alg === nothing
        # Nobody named an algorithm, so the DOCUMENT's own stiffness
        # declaration chooses one (esm-spec §2.2: `stiffness` is advisory and a
        # binding MAY select an implicit / BDF-family integrator on `"high"`;
        # §2.2.3 is why the document cannot simply name the algorithm itself —
        # an algorithm name is not portable, so the block has no `alg` field).
        # The pick goes through the same `_pick_solver` the MTK runner uses, so
        # the two Julia runners answer a stiff document with the same
        # integrator instead of one of them hitting `MaxIters`. (Python's
        # `_method_for` has always done this; this binding required an `alg`
        # from the caller, and a corpus gate can only pass ONE for every
        # document, which makes a stiff one unrunnable there.)
        d_alg, _ = _pick_solver(
            document isa AbstractString ? String(document) : "";
            stiffness = (
                file.solver === nothing ? nothing :
                    file.solver.stiffness
            )
        )
    end
    # esm-spec §2.2.2, most-specific first: an `options_for` override, then the
    # keyword, then THIS DOCUMENT's `solver` block, then the runner defaults
    # (which `_test_integration_tolerances` supplies as its own fallback). A
    # `nothing` at either of the first two levels is what lets the next one
    # speak. INTEGRATION tolerances; the §6.6.4 assertion tolerance is separate.
    doc_reltol, doc_abstol = _test_integration_tolerances(file.solver)
    d_reltol = Float64(_opt_or(o, :reltol, reltol === nothing ? doc_reltol : reltol))
    d_abstol = Float64(_opt_or(o, :abstol, abstol === nothing ? doc_abstol : abstol))
    d_base_dir = _opt_or(o, :base_dir, base_dir)
    seed_p = _opt_dict(o, :parameter_overrides)
    seed_u0 = _opt_dict(o, :initial_conditions)
    resolved_base = d_base_dir !== nothing ? String(d_base_dir) :
        (document isa AbstractString ? dirname(abspath(String(document))) : pwd())
    # The row's `file` is the document it came from, so a BATCH's results say
    # which document each row is about — the same field the MTK runner fills,
    # and the only thing that made a corpus run's rows tellable apart. It was
    # `""` while this entry ran one document at a time; a load failure has
    # always named its path (`_load_failure_result`), so the empty string also
    # made the failures of a document inconsistent with each other.
    source = document isa AbstractString ? String(document) : ""
    d_compiler = _opt_or(o, :compiler, compiler)
    prep = _prepare_tests_document(file)
    provider_cache = Base.get_extension(@__MODULE__, :EarthSciASTEarthSciIOExt) === nothing ||
        file.data_sources === nothing ? nothing : mktempdir()
    try
        for (mname, kind, component) in components
            engine = SimulateTestEngine(
                file, document, mname, resolved_base,
                d_alg, d_reltol, d_abstol, seed_p, seed_u0,
                d_compiler, prep, provider_cache, on_problem
            )
            _run_test_frame!(
                results, engine, source, kind, mname,
                component.tolerance, component.tests
            )
        end
    finally
        provider_cache === nothing || rm(provider_cache; recursive = true, force = true)
    end
    return results
end
