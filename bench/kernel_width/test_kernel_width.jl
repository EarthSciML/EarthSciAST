using Test

include("kernel_width.jl")

@testset "Array parameter mode" begin
    mktempdir() do dir
        doc = joinpath(dir, "array_parameter.esm")
        write(
            doc, """
            {
              "esm": "2.0.0",
              "metadata": {"name": "Array parameter", "authors": ["test"]},
              "index_sets": {"lev": {"kind": "interval", "size": 2}},
              "models": {"M": {
                "variables": {
                  "u": {"type": "unknown", "shape": ["lev"], "default": 1.0},
                  "p": {"type": "parameter", "shape": ["lev"], "default": [2.0, 3.0]}
                },
                "equations": [{
                  "lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": "p"
                }]
              }}
            }
            """
        )
        _, _, defaults = parse_args([doc, "state.json"])
        _, _, constants = parse_args([doc, "state.json", "--no-runtime-array-parameters"])
        _, runtime = build(doc, defaults["runtime-array-parameters"])
        _, fixed = build(doc, constants["runtime-array-parameters"])
        @test length(ESA.forcing_slots(runtime)) == 1
        @test isempty(ESA.forcing_slots(fixed))
    end
end
