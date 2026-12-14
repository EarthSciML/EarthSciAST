# The EarthSciIntegrator suite: the tests of EarthSciASTEarthSciIntegratorExt,
# which runs `run_inline_tests` on EarthSciIntegrator when the caller passes
# `alg = EarthSciIntegratorAlg()`, and `run_inline_analyses`.
#
# WHY IT IS A SEPARATE SUITE. EarthSciIntegrator brings its own stack
# (EarthSciASTDiff, EarthSciIO, ...). Keeping it out of the package's own
# `Pkg.test()` keeps resolving and precompiling that stack out of the regular
# test environment. This suite runs in its own environment
# (test/integrator/Project.toml) in the `julia-integrator` job of
# .github/workflows/conformance-testing.yml.
#
# RUNNING IT. Manifest.toml is gitignored repo-wide, so point the environment at
# this checkout first (from the repository root):
#
#     julia --project=pkg/EarthSciAST.jl/test/integrator -e '
#         using Pkg; Pkg.develop(path = "pkg/EarthSciAST.jl"); Pkg.instantiate()'
#     julia --project=pkg/EarthSciAST.jl/test/integrator pkg/EarthSciAST.jl/test/integrator/runtests.jl
#
# Every file here also runs standalone in that environment. The two invariants
# test/test_file_prelude_test.jl pins for the regular suite hold here too, and
# are checked from there: every file carries the prelude it uses, and this
# driver names every `*_test.jl` in this directory.
using Test

# Each file runs in a module of its own, as in test/runtests.jl.
const FILES = [
    "integrator_inline_tests_test.jl",
    "integrator_analyses_test.jl",
]

function _run_file(path::String)
    name = Symbol("TestIntegrator_", replace(splitext(basename(path))[1], r"[^A-Za-z0-9_]" => "_"))
    m = Core.eval(Main, Expr(:module, true, name, Expr(:block)))
    return Base.include(m, path)
end

@testset verbose = true "EarthSciAST.jl EarthSciIntegrator Tests" begin
    for f in FILES
        @testset "$f" begin
            _run_file(joinpath(@__DIR__, f))
        end
    end
end
