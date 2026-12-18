# Cross-language conformance: `join.on` key columns (tests/conformance/join_keys/,
# CONFORMANCE_SPEC §5.5.8). The Python and Rust runners gate the same manifest.
# A declared data key column holding a value that is not a finite integer is
# refused at build with `float_join_key`; a computed key column is compared by
# exact binary64 equality whatever its values.

using Test
using JSON3
using EarthSciAST
import OrdinaryDiffEqTsit5

include("testutils.jl")  # check_inline_outcomes

@testset "join_keys conformance" begin
    check_inline_outcomes("join_keys", OrdinaryDiffEqTsit5.Tsit5())
end
