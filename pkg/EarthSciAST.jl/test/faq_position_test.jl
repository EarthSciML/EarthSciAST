using Test
include("testutils.jl")

@testset "Gathers use positions in the computed FAQ array" begin
    axis = Dict("from" => "x")
    function check_rhs(rhs, expected; lhs = jD("u"))
        n = length(expected)
        doc = jdoc(
            Dict("u" => Dict("type" => "unknown", "shape" => ["x"], "default" => collect(1:n))),
            [Dict("lhs" => lhs, "rhs" => rhs)];
            index_sets = Dict("x" => Dict("kind" => "interval", "size" => n))
        )
        for compiler in (:native, :interpreter)
            prob = esm_problem(doc, (0.0, 1.0); compiler)
            du = similar(prob.u0)
            prob.f!(du, prob.u0, prob.p, 0.0)
            @test du == expected
        end
    end
    function gather(a, k = "i"; args = [a])
        return jfaq(jidx(a, k), ["i"], Dict("i" => axis); args)
    end
    # The two binders both spell i, but the outer loop addresses an array
    # with one-based positions and the inner loop runs over its own coordinates.
    inner = jfaq(jidx("u", jop("+", "i", 1)), ["i"], Dict("i" => [0, 2]); args = ["u"])
    check_rhs(gather(inner), [1, 2, 3])
    check_rhs(gather(inner, 2), [2, 2, 2])
    check_rhs(gather(inner, jidx("u", "i"); args = [inner, "u"]), [1, 2, 3])

    # Indexing an array of sums must bind the same output coordinate as an
    # elementwise FAQ. In particular a contraction may only unwrap an identity
    # gather if the position and its output coordinate actually coincide.
    sums = jfaq(
        jop("+", "k", jidx("u", "j")), ["k"], Dict("k" => [0, 2], "j" => [1, 2]);
        args = ["u"]
    )
    check_rhs(gather(sums), [3, 5, 7])

    # Elementwise use at the current cell synthesizes a gather. The outer
    # loop already holds the shifted coordinate, not its one-based position.
    shifted = Dict("i" => [2, 4])
    at_cell = jfaq(jop("*", "i", jidx("u", 1)), ["i"], shifted; args = ["u"])
    lhs = jfaq(jD(jidx("u", jop("-", "i", 1))), ["i"], shifted; args = ["u"])
    rhs = jfaq(jop("+", at_cell, 0), ["i"], shifted; args = [at_cell])
    check_rhs(rhs, [2, 3, 4]; lhs)

    for (range, coords) in (([1, 3], [1, 2, 3]), ([3, 2, 7], [3, 5, 7]), ([7, -2, 3], [7, 5, 3]))
        # A read from u makes the computed array depend on current state.
        a = jfaq(jop("*", "k", jidx("u", 1)), ["k"], Dict("k" => range); args = ["u"])
        check_rhs(gather(a), coords)
        # The run-time subscript is rounded to an array position before the
        # stride maps it into the producer's coordinate system.
        sub = jop("+", jidx("u", 1), 0.5)
        check_rhs(gather(a, sub; args = [a, "u"]), fill(coords[2], 3))
        # A region receives the values starting at its own first cell.
        ma = jop("makearray"; regions = [[[2, 4]]], values = [a])
        check_rhs(gather(ma), [0, coords..., 0])
    end
end
