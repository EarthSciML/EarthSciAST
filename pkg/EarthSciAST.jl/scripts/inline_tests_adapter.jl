# Julia adapter for the INLINE-TEST conformance tiers (CONFORMANCE_SPEC.md §5.45).
#
# The REFERENCE binding. For every fixture in the manifest it runs the
# document's own esm-spec §6.6 `tests` blocks through `run_inline_tests` under
# the compiler named on the command line, and reports, per assertion, whether
# this binding's §6.6.3 predicate passed and what the ACTUAL reduction value
# was. The runner gates both: `passed` against the document's authored
# expectation, `actual` against the committed Julia-`interpreter` golden.
#
# The contract (manifest schema, CLI, output JSON, the outcomes, the golden
# format) is each tier's README.md; the normative text is CONFORMANCE_SPEC.md
# §5.45.
#
#   julia pkg/EarthSciAST.jl/scripts/inline_tests_adapter.jl \
#         --manifest <manifest.json> --output <out.json> [--manifest ... --output ...] \
#         --compiler <value>
#
# ONE ADAPTER, EVERY COMPILER. `--compiler` is required and takes one member of
# API_SPEC §5.8's closed vocabulary. Its value is passed STRAIGHT to
# `run_inline_tests`, which hands it to `esm_problem`, and is never interpreted
# here: an adapter that read the value and chose a build itself would be
# reimplementing the thing under test.
#
# THE THREE OUTCOMES THIS ADAPTER DECIDES:
#
#   refused      this compiler cannot evaluate this document, and says which
#                coded diagnostic it refused with. Two shapes reach it — a
#                `compiler_refused_rule` thrown out of the build, and a run in
#                which EVERY assertion failed carrying ONE coded diagnostic (an
#                operator with no evaluation rule refuses at evaluation rather
#                than at build, and answering "every assertion failed" for it
#                would report a wrong ANSWER where the binding actually declined
#                to answer at all). Per fixture; the run continues.
#   unavailable  a `compiler_unavailable`: this compiler does not exist in this
#                binding, or its runtime is not configured here. A fact about
#                the BINDING, so it is the whole output and no fixture is
#                reported. `run_inline_tests` catches a build failure per
#                assertion, so the answer never arrives as an exception here:
#                it is asked for UP FRONT (`compiler_unavailable_reason`), and a
#                fixture whose every assertion failed on `compiler_unavailable`
#                alone reaches the same whole-output answer — the rule the Rust
#                adapter applies.
#   error        anything else the load, the build or the run threw. Per
#                fixture, and RED whatever the fixture's `required` map says.
#
# THE BUILD PROPERTIES (CONFORMANCE_SPEC §5.45.6). `run_inline_tests` builds one
# whole-model problem per test through `esm_problem`, and hands each one here
# before it integrates it. The adapter evaluates that problem's right-hand side
# at the run's initial state and reports the values, and under `native` the bytes
# a repeated call allocates. After each test it adds the compiled
# form of each `native` problem (`Internal.lowering_summary`), which by then
# includes how every asserted observed was compiled. It grades nothing: a problem it could not
# evaluate is reported with its error, and the runner decides.
#
# A refusal is never a fallback: nothing here retries a refused fixture under
# another compiler, and nothing here weakens an assertion to make one pass.

# The environment is compiler_agreement_adapter.jl's: this adapter needs exactly
# the same four packages (EarthSciAST, JSON3, Tsit5 for the ordinary arm and
# Rosenbrock for a document whose §2.2 `solver` block declares
# `stiffness: "high"`), and a second env carrying the same list would be one
# more Manifest to keep alive for no coverage.
include(joinpath(@__DIR__, "adapter_support.jl"))
if abspath(PROGRAM_FILE) == @__FILE__
    activate_adapter_env(normpath(joinpath(@__DIR__, "compiler_agreement_env")))
end

using EarthSciAST
using JSON3
import OrdinaryDiffEqTsit5
import OrdinaryDiffEqRosenbrock

const BINDING = "julia"

# `--manifest <m> --output <o>` may repeat: each `--output` belongs to the
# `--manifest` before it, and every pair is run in this ONE process under the
# one `--compiler`. A `--next` starts another batch with its own compiler
# and manifest/output pairs. The two baseline compilers share a Julia session
# so the setup and solve methods compiled by the first batch can be reused.
# The value after the flag at `args[i]`; a flag at the end of the line has none.
_flag_value(args, i) =
    i < length(args) ? args[i + 1] : error("$(PROGRAM_FILE): $(args[i]) needs a value")

function parse_args(args)
    pairs = Vector{Vector{Union{Nothing, String}}}()
    compiler = nothing
    i = 1
    while i <= length(args)
        if args[i] == "--manifest"
            push!(pairs, [_flag_value(args, i), nothing]); i += 2
        elseif args[i] == "--output"
            isempty(pairs) && error("--output must follow the --manifest it belongs to")
            pairs[end][2] === nothing ||
                error("--manifest $(pairs[end][1]) was given two --output paths")
            pairs[end][2] = _flag_value(args, i); i += 2
        elseif args[i] == "--compiler"
            compiler = _flag_value(args, i); i += 2
        else
            error("$(PROGRAM_FILE): unrecognised argument $(repr(args[i]))")
        end
    end
    isempty(pairs) && error("--manifest is required")
    for (m, o) in pairs
        o === nothing && error("--output is required (for --manifest $m)")
    end
    compiler === nothing && error("--compiler is required")
    check_compiler(compiler, EarthSciAST.COMPILER_VOCABULARY)
    return ([(String(m), String(o)) for (m, o) in pairs], compiler)
end

# Manifest `path` resolves against the manifest's OWN directory first (a
# document the tier authored) and then against the repository's `tests/`
# directory (a document another tier already owns). The same two-step rule the
# runner applies, so a tier is free to reference rather than copy.
function tests_root(manifest_path)
    d = dirname(abspath(manifest_path))
    while true
        basename(d) == "tests" && return d
        parent = dirname(d)
        parent == d && return dirname(abspath(manifest_path))
        d = parent
    end
    return
end

function fixture_path(manifest_path, fx)
    rel = String(fx.path)
    local_path = normpath(joinpath(dirname(abspath(manifest_path)), rel))
    isfile(local_path) && return local_path
    return normpath(joinpath(tests_root(manifest_path), rel))
end

# The algorithm this fixture integrates with. esm-spec §2.2's `solver` block is
# the document's declaration about ITSELF, and `stiffness: "high"` selects the
# stiff family; the TOLERANCES are the manifest's, because a conformance tier
# has an opinion about the integrator's error and states it per tier.
function solver_alg(file)
    blk = file.solver
    if blk !== nothing && getproperty(blk, :stiffness) == "high"
        return OrdinaryDiffEqRosenbrock.Rodas5P()
    end
    return OrdinaryDiffEqTsit5.Tsit5()
end

# Why this binding cannot answer for `compiler` at all, or `nothing` if it can.
# The question goes to the library's own first step — `esm_problem` resolves
# the compiler's plan before it loads anything — so the adapter never decides
# availability itself, and a compiler that is unavailable here is reported once
# rather than once per assertion of every fixture.
function compiler_unavailable_reason(compiler)
    try
        EarthSciAST._plan_for(Symbol(compiler))
    catch err
        err isa SimulateError && err.code == ERROR_CODES.COMPILER_UNAVAILABLE &&
            return sprint(showerror, err)
        rethrow()
    end
    return nothing
end

# The whole-output `unavailable` answer.
unavailable_payload(compiler, reason) = Dict{String, Any}(
    "binding" => BINDING, "compiler" => compiler,
    "status" => "unavailable", "reason" => first(reason, 400)
)

# Thrown out of `run_fixture` when a fixture's run says the COMPILER is
# unavailable, so `main` can replace the whole output.
struct CompilerUnavailable <: Exception
    reason::String
end

# A value as JSON carries it: a finite number (a `-0.0` keeps its sign), or one
# of the three names of CONFORMANCE_SPEC §5.45.7.
json_number(x::Float64) = isfinite(x) ? x : isnan(x) ? "NaN" : x > 0 ? "Infinity" : "-Infinity"

# The bytes one call of `f!` allocates once it is warm: the least of five calls
# after three, so an allocation every call makes is never missed and a stray one
# of the runtime's is not reported.
function steady_state_bytes(f!::F, du, u, p::P, t) where {F, P}
    for _ in 1:3
        f!(du, u, p, t)
    end
    best = typemax(Int)
    for _ in 1:5
        best = min(best, @allocated f!(du, u, p, t))
    end
    return best
end

# What §5.45.6 asks of one test's problem: its right-hand side at the run's
# initial state, keyed by state element. `du` starts as NaN, so an element the
# right-hand side never writes does not read as a zero tendency.
function build_properties(test, prob, compiler)
    row = Dict{String, Any}("test_id" => String(test.id))
    try
        u = copy(prob.u0)
        du = fill(NaN, length(u))
        t0 = first(prob.tspan)
        prob.f!(du, u, prob.p, t0)
        row["rhs"] = Dict{String, Any}(String(n) => json_number(du[i]) for (n, i) in prob.var_map)
        if compiler == "native"
            row["allocated_bytes"] = steady_state_bytes(prob.f!, du, u, prob.p, t0)
        end
    catch err
        row["error"] = first(sprint(showerror, err), 400)
    end
    return row
end

# One fixture's answer. Throws `CompilerUnavailable` for a run in which the
# compiler, not the document, was what failed.
function run_fixture(manifest, fx, manifest_path, compiler)
    path = fixture_path(manifest_path, fx)
    isfile(path) || error("fixture document not found at $path")
    file = load_path(path)
    integ = manifest.integrators.julia
    builds = Dict{String, Any}[]
    pending = Ref{Union{Nothing, EsmProblem}}(nothing)
    function finish_build!()
        prob = pending[]
        prob === nothing && return
        last(builds)["lowering"] = EarthSciAST.Internal.lowering_summary(prob)
        pending[] = nothing
        return
    end
    results = run_inline_tests(
        file;
        model_name = String(fx.model),
        alg = solver_alg(file),
        reltol = Float64(integ.reltol),
        abstol = Float64(integ.abstol),
        base_dir = dirname(path),
        compiler = Symbol(compiler),
        on_problem = (test, prob) -> begin
            finish_build!()
            row = build_properties(test, prob, compiler)
            push!(builds, row)
            if compiler == "native" && !haskey(row, "error")
                pending[] = prob
            end
        end
    )
    isempty(results) && error(
        "the document declares no inline assertions for model " *
            String(fx.model)
    )

    finish_build!()

    entries = [
        Dict{String, Any}(
            "test_id" => r.test_id,
            "assertion_idx" => r.assertion_idx,
            "variable" => r.variable,
            "passed" => r.passed,
            "actual" => r.actual === nothing ? nothing : json_number(Float64(r.actual)),
            "message" => r.message,
        ) for r in results
    ]

    # A run in which EVERY assertion failed carrying ONE refusal code (the
    # result's `code`, read off the error) is this compiler declining the
    # document, not this compiler getting every number wrong. Reporting it as
    # failures would put a refusal in the same bucket as a numeric defect, which
    # is the one conflation §5.45.3 forbids.
    codes = [r.code for r in results if !r.passed]
    if length(codes) == length(results) && !isempty(codes) &&
            all(c -> c == "compiler_unavailable" || is_refusal_code(c), codes) &&
            length(unique(codes)) == 1
        codes[1] == "compiler_unavailable" &&
            throw(CompilerUnavailable(results[1].message))
        return Dict{String, Any}(
            "status" => "refused",
            "code" => codes[1],
            "reason" => first(results[1].message, 400),
        )
    end
    return Dict{String, Any}("assertions" => entries, "builds" => builds)
end

write_payload(output_path, payload) = write_report(output_path, JSON3.write(payload))

function run_batch(argv)
    pairs, compiler = parse_args(argv)
    rc = 0
    for (manifest_path, output_path) in pairs
        # One tier's failure to even start (an unreadable manifest) must not
        # cost the others their reports: it writes none, which the runner
        # grades as `no_output` for THAT tier.
        this_rc = try
            run_manifest(manifest_path, output_path, compiler)
        catch err
            println(stderr, "inline_tests_adapter: $manifest_path: ", sprint(showerror, err))
            1
        end
        rc = max(rc, this_rc)
    end
    return rc
end

function main(argv)
    start = 1
    rc = 0
    for stop in Iterators.flatten((findall(==("--next"), argv), (length(argv) + 1,)))
        rc = max(rc, run_batch(argv[start:(stop - 1)]))
        start = stop + 1
    end
    return rc
end

function run_manifest(manifest_path, output_path, compiler)
    manifest = JSON3.read(read(manifest_path, String))

    reason = compiler_unavailable_reason(compiler)
    if reason !== nothing
        write_payload(output_path, unavailable_payload(compiler, reason))
        return 0
    end

    fixtures = Dict{String, Any}()
    failed = String[]
    for fx in manifest.fixtures
        id = String(fx.id)
        entry = try
            run_fixture(manifest, fx, manifest_path, compiler)
        catch err
            o = outcome(err)
            if err isa CompilerUnavailable || o.kind === :unavailable
                # A fact about the BINDING, not about a document: it is the
                # whole output and the remaining fixtures are not attempted.
                why = err isa CompilerUnavailable ? err.reason : sprint(showerror, err)
                write_payload(output_path, unavailable_payload(compiler, why))
                return 0
            end
            msg = sprint(showerror, err)
            if o.kind === :refused
                Dict{String, Any}(
                    "status" => "refused", "code" => o.code,
                    "reason" => first(msg, 400)
                )
            else
                push!(failed, id)
                Dict{String, Any}("error" => first(msg, 800))
            end
        end
        fixtures[id] = entry
    end

    write_payload(
        output_path, Dict{String, Any}(
            "binding" => BINDING, "compiler" => compiler,
            "fixtures" => fixtures
        )
    )
    # A non-zero exit WITH a parsable report is legal and is how a run that
    # broke on one fixture still hands the runner the rest.
    isempty(failed) && return 0
    println(
        stderr, "inline_tests_adapter: $(length(failed)) fixture(s) errored: " *
            join(failed, ", ")
    )
    return 1
end

if abspath(PROGRAM_FILE) == @__FILE__
    exit(main(ARGS))
end
