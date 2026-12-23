# ============================================================
# Named, switchable optimization passes (esm-libraries-spec §2.5.14)
# ============================================================
#
# A pass is a transformation a build applies on the way from a document to a
# program. Every pass has a name, a place in a fixed order, a default (on or
# off) and a statement of what it may change in a result. Two levels:
#
# * a DOCUMENT pass rewrites the document's expression trees before any
#   compiler sees them, so every compiler consumes the rewritten tree. Their
#   names, order and defaults are specified, and every binding applies the same
#   set;
# * a BACKEND pass changes how one backend executes the program and never what
#   it computes. It belongs to the backends it lists. Here they are passes of
#   the native compiler's build (the tree-walk intermediate representation and
#   the kernels emitted from it); the in-place kernels are what `:native` runs,
#   and the out-of-place form is what `:xla` lowers to StableHLO, so a pass
#   that exists for one form only lists one backend. A backend pass may change
#   what a backend does at run time as well as what it builds, as long as every
#   value keeps its bits; its build-time decisions then live in the program the
#   build hands that backend's executor.
#
# Each backend pass of this binding is one field of the compiler plan
# (`CompilerPlan`, compiler.jl): the switch turns that field off for the build,
# and the plan is the one place the build reads it from. A build reports what
# ran in `compiler_report(prob).passes`.

"""
    PassInfo

One optimization pass ([`optimization_passes`]):

* `name` — the name a switch and a report use;
* `level` — `:document` (rewrites the document before any compiler) or
  `:backend` (changes how a backend executes, never a result);
* `backends` — the backends a backend pass exists for (`:native`, the in-place
  kernels; `:xla`, the out-of-place form the StableHLO emitter lowers); empty
  for a document pass, which every compiler consumes;
* `default_on` — whether it runs when no switch names it;
* `may_change` — `:nothing`, `:last_bits` (a document pass only), or
  `:nan_payload` (a NaN result may have another sign and payload; every other
  value keeps its bits);
* `summary` — what it does.
"""
struct PassInfo
    name::String
    level::Symbol
    backends::Tuple{Vararg{Symbol}}
    default_on::Bool
    may_change::Symbol
    summary::String
    # The compiler-plan field a backend pass switches; `nothing` for a document
    # pass.
    plan_field::Union{Nothing, Symbol}
end

const _BOTH_FORMS = (:native, :xla)
const _IN_PLACE = (:native,)

# The passes of this binding, in the order a build runs them: the document passes
# first (their names, order and defaults are the specification's), then the
# native compiler's backend passes.
const _PASSES = (
    PassInfo(
        "projection_pushdown", :document, (), false, :nothing,
        "the projection-pushdown desugar of a binning `faq` over loaded records " *
            "(CONFORMANCE_SPEC §5.5.7); `pushdown_rewrite` is the same switch",
        nothing
    ),
    PassInfo(
        "power_lowering", :document, (), true, :last_bits,
        "a power whose exponent is a literal multiple of one half between -4 and 4 " *
            "becomes multiplications, a division and a square root (esm-libraries-spec " *
            "§2.5.14, \"Power lowering\")",
        nothing
    ),
    PassInfo(
        "simplification", :document, (), true, :nan_payload,
        "exact algebraic rewrites: double negation, signs, identities with one and zero, " *
            "exact literal folds, and an `ifelse` whose condition is known or repeated " *
            "(esm-libraries-spec §2.5.14, \"Simplification\")",
        nothing
    ),
    PassInfo(
        "interning", :backend, _BOTH_FORMS, true, :nothing,
        "structurally identical sub-trees of the model become one object, so every " *
            "identity-memoized build stage shares their work",
        :intern
    ),
    PassInfo(
        "count_fold", :backend, _BOTH_FORMS, true, :nothing,
        "a contraction summing `ifelse(axis[k] REL x, 1, 0)` is emitted as one count " *
            "of the axis window instead of the fold",
        :count_fold
    ),
    PassInfo(
        "taken_branch", :backend, _IN_PLACE, true, :nothing,
        "an emitted conditional (`ifelse`) evaluates only the operand its condition " *
            "selects, per element. Off, it evaluates both operands and picks one, " *
            "propagating an error only from the selected operand",
        :taken_branch
    ),
    PassInfo(
        "cadence_tiers", :backend, _IN_PLACE, true, :nothing,
        "prelude values that depend on no state are computed once per solve (constant) " *
            "or once per time (time-dependent) rather than on every call",
        :tiered
    ),
    PassInfo(
        "time_cadence_tier", :backend, _IN_PLACE, true, :nothing,
        "prelude values that depend on time and no state are computed once per time",
        :tcadence
    ),
    PassInfo(
        "cross_kernel_sharing", :backend, _IN_PLACE, true, :nothing,
        "a sub-tree several kernels compute alike becomes one prelude value they all read",
        :xcse
    ),
    PassInfo(
        "class_merge", :backend, _BOTH_FORMS, true, :nothing,
        "kernels with the same structure over different cells merge into one kernel " *
            "over per-lane tables",
        :oop_merge
    ),
)

"""
    optimization_passes() -> Tuple{Vararg{PassInfo}}

The optimization passes of this binding, in the order a build runs them
(esm-libraries-spec §2.5.14): the document passes, then the native compiler's
backend passes.
"""
optimization_passes() = _PASSES

_pass_info(name::AbstractString) = (i = findfirst(p -> p.name == name, _PASSES); i === nothing ? nothing : _PASSES[i])

"""
    PassRecord

What one pass did in one build: `name`, `level` (`:document` or `:backend`),
`backend` (the backend a backend pass ran for, `:native` or `:xla`; `nothing`
for a document pass), `ran` (whether it ran; a pass that ran may have found
nothing to do) and `fired` (how often it changed something, in the pass's own
unit: models rewritten, powers rewritten, simplification rules applied,
sub-trees merged, folds emitted, conditionals emitted to evaluate only their
taken operand, prelude values tiered or shared, kernels merged away).
"""
struct PassRecord
    name::String
    level::Symbol
    backend::Union{Nothing, Symbol}
    ran::Bool
    fired::Int
end

"""
    pass_switches(passes) -> Dict{String, Bool}

Check a set of optimization-pass switches without building anything, and
return them as `esm_problem(…; passes)` takes them: a validated `name => on`
map. `passes` is a dictionary or named tuple of booleans, a vector of pairs, the
text form `"fuse=off,narrow=on"` (`on`/`off`, `true`/`false`, `1`/`0`), or
`nothing` (no switch). An unknown name, or a switch that is not on or off, is a
`SimulateError` with code `invalid_argument`, the refusal `esm_problem` raises
for the same switches.

```julia
pass_switches("count_fold=off")            # Dict("count_fold" => false)
pass_switches((; interning = false))       # Dict("interning" => false)
pass_switches("no_such_pass=off")          # throws SimulateError (invalid_argument)
```
"""
pass_switches(passes) = _pass_switches(passes)

# `passes` as a build takes it: a validated `name => on` map. Accepts a
# dictionary or named tuple of booleans, a vector of pairs, or the text form
# `"fuse=off,narrow=on"` (`on`/`off`, `true`/`false`, `1`/`0`). An unknown name
# is refused, never ignored: a misspelled switch would measure nothing.
_pass_switches(::Nothing) = Dict{String, Bool}()
_pass_switches(nt::NamedTuple) = _pass_switches(pairs(nt))
function _pass_switches(text::AbstractString)
    out = Pair{String, Bool}[]
    for part in split(text, ',')
        part = strip(part)
        isempty(part) && continue
        kv = split(part, '='; limit = 2)
        length(kv) == 2 || throw(_pass_switch_error("`$part` is not a pass switch; write `name=on` or `name=off`"))
        v = strip(kv[2])
        on = v in ("on", "true", "1") ? true : v in ("off", "false", "0") ? false :
            throw(_pass_switch_error("`$part` is not a pass switch; write `name=on` or `name=off`"))
        push!(out, String(strip(kv[1])) => on)
    end
    return _pass_switches(out)
end
function _pass_switches(itr)
    out = Dict{String, Bool}()
    for (k, v) in itr
        name = String(string(k))
        _pass_info(name) === nothing && throw(
            _pass_switch_error(
                "no optimization pass is named `$name`; the passes are " *
                    join((p.name for p in _PASSES), ", ")
            )
        )
        v isa Bool || throw(_pass_switch_error("the switch of pass `$name` is $(repr(v)), not a Bool"))
        out[name] = v
    end
    return out
end

_pass_switch_error(msg) = SimulateError("esm_problem: passes: " * msg, ERROR_CODES.INVALID_ARGUMENT)

# Whether `name` runs under `switches`.
_pass_on(switches::AbstractDict, name::AbstractString) =
    get(switches, name, _pass_info(name).default_on)

# `plan` with the backend switches applied: a pass switched off turns its plan
# field off. A switch never turns ON a field the compiler's plan has off (the
# interpreter's plan has every tier off, and stays the reference).
function _apply_pass_switches(plan, switches::AbstractDict)
    isempty(switches) && return plan
    kw = Pair{Symbol, Bool}[]
    for p in _PASSES
        p.plan_field === nothing && continue
        _pass_on(switches, p.name) || push!(kw, p.plan_field => false)
    end
    return isempty(kw) ? plan : _plan_with(plan; kw...)
end

# Run `f` with `switches` as the caller's pass switches: every build `f` starts
# applies them to the plan it records (`_plan_for`), and the build's plan is
# what every stage and child of that build reads. They are kept apart from the
# build context so that holding them opens no build.
const _PASS_SWITCHES_KEY = :earthsci_pass_switches
const _NO_SWITCHES = Dict{String, Bool}()

_with_pass_switches(f, switches::AbstractDict) =
    isempty(switches) ? f() : task_local_storage(f, _PASS_SWITCHES_KEY, switches)

_pass_switches_now()::Dict{String, Bool} = get(task_local_storage(), _PASS_SWITCHES_KEY, _NO_SWITCHES)

# Run `f` and return `(f(), records)`: `records` are the backend-pass records of
# the builds `f` ran (`_build_evaluator_impl` notes each), merged into one list
# in pass order. A pass ran when it ran in any of them, and its firings add up.
# A program built after its Problem (a lane, cell or tile program) reports these.
const _PASS_CAPTURE_KEY = :earthsci_pass_capture

function _capturing_passes(f)
    sink = Vector{PassRecord}[]
    r = task_local_storage(f, _PASS_CAPTURE_KEY, sink)
    return r, _merge_pass_records(sink)
end

function _note_build_passes(rec)
    sink = get(task_local_storage(), _PASS_CAPTURE_KEY, nothing)
    sink === nothing || push!(sink, _backend_pass_records(rec))
    return nothing
end

function _merge_pass_records(lists)
    out = PassRecord[]
    for list in lists, r in list
        i = findfirst(x -> x.name == r.name && x.backend === r.backend, out)
        if i === nothing
            push!(out, r)
        else
            o = out[i]
            out[i] = PassRecord(o.name, o.level, o.backend, o.ran || r.ran, o.fired + r.fired)
        end
    end
    order = Dict(p.name => k for (k, p) in enumerate(_PASSES))
    return sort!(out; by = r -> order[r.name])
end

# The document-pass records among `records`.
_document_records(records) = PassRecord[r for r in records if r.level === :document]

# Note that the backend pass `name` ran in the open build and changed something
# `n` times (`n = 0`: ran, found nothing).
function _pass_fired!(name::AbstractString, n::Integer = 1)
    rec = _build_record()
    rec === nothing && return nothing
    rec.passes[name] = get(rec.passes, name, 0) + Int(n)
    return nothing
end

# The backend-pass records of a finished build: every backend pass of the
# backend `rec.plan` names, with whether it ran and how often it fired.
# `count_fold`, `interning` and `taken_branch` are consulted by every build
# whose plan has them on, so their plan field says whether they ran; the others
# note themselves where they act.
const _PASSES_CONSULTED_ALWAYS = ("count_fold", "interning", "taken_branch")

function _backend_pass_records(rec)
    backend = rec.plan.name
    backend in (:native, :xla) || return PassRecord[]
    out = PassRecord[]
    for p in _PASSES
        p.level === :backend && backend in p.backends || continue
        on = getfield(rec.plan, p.plan_field)
        ran = on && (p.name in _PASSES_CONSULTED_ALWAYS || haskey(rec.passes, p.name))
        push!(out, PassRecord(p.name, :backend, backend, ran, get(rec.passes, p.name, 0)))
    end
    return out
end

# The document-pass records of one build: `fired` maps the name of each document
# pass that ran to how often it fired.
_document_pass_records(fired::AbstractDict) = PassRecord[
    PassRecord(p.name, :document, nothing, haskey(fired, p.name), get(fired, p.name, 0))
        for p in _PASSES if p.level === :document
]
