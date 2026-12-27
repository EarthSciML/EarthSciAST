# Conformance harness adapter — the intermediate equations of an operator model
# (Julia).
#
# Driven by the shared manifest at
# tests/conformance/placeholder_instances/manifest.json (esm-spec §6.4,
# "Intermediate equations"; CONFORMANCE_SPEC §5.63): an observed unknown of an
# operator model that depends on `_var` exists once per matched state, in the
# instance scope of that state (`Advection.Chemistry.O3.flux`).
#
# The testsets below the manifest's pin what it leaves to each binding: that
# `validate` resolves an instance's name as `flatten` does, and that the places
# outside an equation which can name an intermediate follow the same rule.

using Test
using EarthSciAST
using JSON3
using Logging
using OrderedCollections: OrderedDict
import OrdinaryDiffEqTsit5

include("testutils.jl")  # TESTUTILS_REPO_ROOT, canonical_expr_json

const _PI_DIR = joinpath(TESTUTILS_REPO_ROOT, "tests", "conformance", "placeholder_instances")
const _PI_MANIFEST = JSON3.read(read(joinpath(_PI_DIR, "manifest.json"), String))

const _PI_ERRORS = Dict(
    "placeholder_instance_ambiguous" => PlaceholderInstanceAmbiguousError,
    "placeholder_scope_name_taken" => PlaceholderScopeNameTakenError,
    "placeholder_unknown_not_repeated" => PlaceholderUnknownNotRepeatedError,
    "unresolved_scoped_ref" => EarthSciAST.FlattenRefusal,
    "operator_compose_no_merge" => OperatorComposeNoMergeError,
)

# `file` flattened, with the text of every warning flatten reports.
function _pi_flatten(file)
    logs, flat = Test.collect_test_logs(() -> flatten(file); min_level = Logging.Warn)
    return flat, String[string(r.message) for r in logs]
end

_pi_error(f) = try
    f()
    nothing
catch e
    e
end

_pi_equations(flat) = String[
    canonical_expr_json(
        OrderedDict(
            "lhs" => EarthSciAST.serialize_expression(eq.lhs),
            "rhs" => EarthSciAST.serialize_expression(eq.rhs)
        )
    ) for eq in expand_flattened_refs(flat).equations
]
_pi_json(e) = canonical_expr_json(EarthSciAST.serialize_expression(e))

# A fixture as an editable document that keeps its order.
_pi_plain(v) = v
_pi_plain(v::JSON3.Array) = Any[_pi_plain(x) for x in v]
_pi_plain(v::JSON3.Object) = OrderedDict{String, Any}(String(k) => _pi_plain(x) for (k, x) in v)
_pi_document(name) = _pi_plain(JSON3.read(read(joinpath(_PI_DIR, "fixtures", "$name.esm"), String)))
_pi_load(document) = load_string(JSON3.write(document))
_pi_flat(document) = first(_pi_flatten(_pi_load(document)))

@testset "conformance: intermediates of an operator model" begin
    @test "julia" in _PI_MANIFEST.bindings_required
    @test !isempty(_PI_MANIFEST.cases)
    @test Set(String(r.code) for r in _PI_MANIFEST.refusals) == Set(keys(_PI_ERRORS))

    for case in _PI_MANIFEST.cases
        @testset "$(case.id)" begin
            file = load_path(joinpath(_PI_DIR, case.path))
            result = validate(file)
            @test result.is_valid
            result.is_valid || @info "validate" case.id result
            flat, messages = _pi_flatten(file)
            solved_for = [n for n in keys(flat.state_variables) if !haskey(flat.observed_variables, n)]
            @test solved_for == String.(case.state_variables)
            @test collect(keys(flat.observed_variables)) == String.(case.observed_variables)
            @test _pi_equations(flat) == String[canonical_expr_json(eq) for eq in case.equations]
            @test Dict(flat.metadata.merged_variable_renames) ==
                Dict(String(k) => String(v) for (k, v) in case.merged_variable_renames)
            @test Dict(flat.metadata.placeholder_instances) ==
                Dict(String(k) => String.(v) for (k, v) in case.placeholder_instances)
            for (name, fields) in get(case, :declarations, Dict()), (field, value) in fields
                declared = getfield(flat.observed_variables[String(name)], field)
                @test declared == (value isa AbstractVector ? String.(value) : value)
            end
            if case.warning === nothing
                @test isempty(messages)
            else
                message = only(messages)
                @test startswith(message, case.warning)
                at = [findfirst(name, message) for name in case.warning_names]
                @test !(nothing in at) && issorted(first.(at))
            end
        end
    end

    for case in _PI_MANIFEST.refusals
        @testset "$(case.id): $(case.code)" begin
            file = load_path(joinpath(_PI_DIR, case.path))
            err = _pi_error(() -> _pi_flatten(file))
            @test err isa _PI_ERRORS[String(case.code)]
            message = sprint(showerror, err)
            @test occursin(case.code, message)
            at = [findfirst(name, message) for name in case.message_names]
            @test !(nothing in at) && issorted(first.(at))
        end
    end
end

@testset "a coupling endpoint that names no instance is refused" begin
    for name in ("Adv.Chem.a.nothing", "Adv.Chem.z.flux", "Adv.Chem.flux")
        document = _pi_document("read_by_full_name")
        document["coupling"][1]["from"] = name
        @test_throws EarthSciAST.VariableMapUnresolvedEndpointError _pi_flat(document)
    end
end

@testset "a scope that a merge renames onto a subsystem is refused" begin
    document = _pi_document("state_merged_away_after")
    delete!(document["models"], "Diag")  # it reads a name below `Adv.Other`
    document["models"]["Adv"]["subsystems"] = Dict(
        "Other" => Dict(
            "variables" => Dict("p" => Dict("type" => "parameter", "default" => 1.0)), "equations" => []
        )
    )
    @test_throws PlaceholderScopeNameTakenError _pi_flat(document)
end

@testset "two states merged into one have one scope" begin
    # Both instances are then the same definition, and one stands for both.
    document = _pi_document("state_merged_away_after")
    push!(document["coupling"], merge(document["coupling"][2], Dict("translate" => Dict("Other.y" => "Chem.b"))))
    delete!(document["models"], "Diag")
    flat = _pi_flat(document)
    @test collect(keys(flat.observed_variables)) == ["Adv.twice", "Adv.Other.y.flux", "Adv.Other.y.slope"]
    @test length(flat.equations) == 4
    renames = flat.metadata.merged_variable_renames
    @test renames["Adv.Chem.a.flux"] == renames["Adv.Chem.b.flux"] == renames["Adv.flux"] == "Adv.Other.y.flux"
end

@testset "a coupling entry reads the one instance by the authored name" begin
    document = _pi_document("ambiguous_in_variable_map")
    chem = document["models"]["Chem"]
    delete!(chem["variables"], "b")
    deleteat!(chem["equations"], 2)
    flat = _pi_flat(document)
    kept = only(eq for eq in flat.equations if EarthSciAST.lhs_dependent_variable(eq.lhs) == "Diag.kept")
    @test _pi_json(kept.rhs) == canonical_expr_json(Dict("op" => "*", "args" => Any[5, "Adv.Chem.a.flux"]))
end

@testset "an event reads an instance" begin
    several = _pi_document("event_several_states")
    adv = several["models"]["Adv"]
    one = _pi_document("one_state")
    operator = one["models"]["Adv"]
    operator["variables"]["count"] = adv["variables"]["count"]
    push!(operator["equations"], adv["equations"][end])
    operator["continuous_events"] = adv["continuous_events"]
    read(document) = only(_pi_flat(document).continuous_events).conditions[1].args[1].name
    @test read(one) == "Adv.Chem.a.flux"

    condition = adv["continuous_events"][1]["conditions"][1]
    condition["args"][1] = "Adv.Chem.b.flux"
    @test read(several) == "Adv.Chem.b.flux"
    condition["args"][1] = "Adv.Chem.c.flux"
    err = _pi_error(() -> _pi_flat(several))
    @test err isa EarthSciAST.FlattenRefusal && occursin("Adv.Chem.c.flux", sprint(showerror, err))
end

@testset "an update of the operator reads the one instance" begin
    updates = [
        Dict("kind" => "condition", "when" => Dict("op" => ">", "args" => Any["flux", 1]), "expression" => 2),
        Dict("kind" => "schedule", "times" => [1], "expression" => "flux"),
        Dict(
            "kind" => "schedule", "times" => [1],
            "handler" => Dict("handler_id" => "h", "read_vars" => ["flux"], "read_params" => [])
        ),
    ]
    for update in updates
        function updating(name)
            document = _pi_document(name)
            document["index_sets"] = Dict("cell" => Dict("kind" => "interval", "size" => 2))
            document["models"]["Adv"]["variables"]["held"] = Dict(
                "type" => "parameter", "units" => "1/s", "shape" => ["cell"], "default" => 0.0,
                "update" => update
            )
            return document
        end
        err = _pi_error(() -> _pi_flat(updating("several_states")))
        @test err isa PlaceholderUnknownNotRepeatedError && occursin("Adv.flux", err.details)
        rule = only(_pi_flat(updating("one_state")).parameters["Adv.held"].update)
        haskey(update, "handler") && continue
        named = update["kind"] == "schedule" ? rule.expression : rule.when.args[1]
        @test named.name == "Adv.Chem.a.flux"
    end
end

@testset "a guess and a bound follow the instances" begin
    document = _pi_document("several_states")
    operator = document["models"]["Adv"]
    operator["variables"]["flux"]["ub"] = "slope"
    operator["guesses"] = Dict("flux" => Dict("op" => "*", "args" => Any[2, "slope"]))
    flat = _pi_flat(document)
    ub = flat.observed_variables["Adv.Chem.b.flux"].ub
    @test (ub isa AbstractString ? ub : ub.name) == "Adv.Chem.b.slope"
    @test Dict(n => _pi_json(g) for (n, g) in flat.guesses) == Dict(
        "Adv.Chem.$x.flux" => canonical_expr_json(Dict("op" => "*", "args" => Any[2, "Adv.Chem.$x.slope"]))
            for x in ("a", "b")
    )
end

@testset "the order of the entries does not matter" begin
    document = _pi_document("read_by_full_name")
    first_order = _pi_equations(_pi_flat(document))
    reverse!(document["coupling"])
    @test _pi_equations(_pi_flat(document)) == first_order
end

@testset "a test reads an instance" begin
    # The one row of a test of `component` with `assertion` at time 0.
    function asserted(name, component, assertion)
        document = _pi_document(name)
        document["models"][component]["tests"] = Any[
            Dict(
                "id" => "t", "time_span" => Dict("start" => 0, "end" => 0.1),
                "assertions" => Any[merge(Dict{String, Any}("time" => 0, "expected" => 0), assertion)]
            ),
        ]
        file = _pi_load(document)
        @test validate(file).is_valid
        return only(run_inline_tests(file; alg = OrdinaryDiffEqTsit5.Tsit5()))
    end
    named(name) = Dict{String, Any}("variable" => name)
    for component in ("Adv", "Chem")
        @test asserted("several_states", component, named("Adv.Chem.b.flux")).actual ≈ 6.0
        at = merge(named("Adv.Chem.a.flux"), Dict("coords" => Dict("x" => 1)))
        @test asserted("arrayed", component, at).actual ≈ 0.5
    end
    for name in ("Adv.Chem.a.flux", "Adv.Other.y.flux")
        @test asserted("state_merged_away_after", "Adv", named(name)).actual ≈ 9.0
    end
    for name in ("flux", "Adv.flux")
        @test asserted("one_state", "Adv", named(name)).actual ≈ 3.0
        row = asserted("several_states", "Adv", named(name))
        @test row.status != :pass
        @test occursin("placeholder_instance_ambiguous", row.message)
    end
end
