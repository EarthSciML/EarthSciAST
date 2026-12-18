# Cross-language conformance: build-time value invention over a derived index set
# (tests/conformance/value_invention_materialize/, issue #266). The Python and
# Rust runners gate the same manifest. A `value` case pins the member count a
# contraction over the derived axis reads; a `refused` case pins the code a
# producer that cannot run is refused under, with no actual (in particular not
# the 0 an empty range would contract to).

using Test
using JSON3
using EarthSciAST
import OrdinaryDiffEqTsit5

include("testutils.jl")  # check_inline_outcomes

@testset "value_invention_materialize conformance" begin
    check_inline_outcomes("value_invention_materialize", OrdinaryDiffEqTsit5.Tsit5())
end
