# JSON Lines adapter: what the Julia binding makes of a document (`outcome.py`).
using EarthSciAST
using JSON3
using OrdinaryDiffEqTsit5: Tsit5

function stage!(run, answer, name)
    try
        return run()
    catch err
        err isa InterruptException && rethrow()
        answer["$(name)_error"] = sprint(showerror, err)
        return nothing
    end
end

function outcome(request)
    answer = Dict{String, Any}()
    file = stage!(() -> EarthSciAST.load_path(String(request.path)), answer, "load")
    file === nothing && return answer
    result = stage!(() -> EarthSciAST.validate(file), answer, "validate")
    result === nothing || (
        answer["findings"] = [
            (; code = e.error_type, path = e.path, details = e.details) for e in result.structural_errors
        ]
    )
    stage!(() -> (EarthSciAST.flatten(file); nothing), answer, "flatten")
    answer["saved"] = stage!(() -> EarthSciAST.serialize_esm_file(file), answer, "save")
    if request.evaluate
        answer["values"] = stage!(answer, "evaluate") do
            rows = run_inline_tests(
                file; model_name = String(request.model), compiler = :native, alg = Tsit5()
            )
            Dict(
                "$(r.test_id)/$(r.assertion_idx)" => r.actual === nothing ? (; error = r.message) :
                    (; bits = string(reinterpret(UInt64, Float64(r.actual)))) for r in rows
            )
        end
    end
    return answer
end

for line in eachline(stdin)
    println(JSON3.write(outcome(JSON3.read(line)); allow_inf = true))
    flush(stdout)
end
