using Test
include("testutils.jl")

function _faq_position_doc(rhs, n; lhs = jD("u"))
    return jdoc(
        Dict("u" => Dict("type" => "unknown", "shape" => ["x"], "default" => collect(1:n))),
        [Dict("lhs" => lhs, "rhs" => rhs)];
        index_sets = Dict("x" => Dict("kind" => "interval", "size" => n))
    )
end

@testset "Gathers use positions in the computed FAQ array" begin
    axis = Dict("from" => "x")
    function check_rhs(rhs, expected; lhs = jD("u"))
        doc = _faq_position_doc(rhs, length(expected); lhs)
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

    singleton = jfaq(jidx("u", jop("+", "k", 1)), [1, "k"], Dict("k" => [0, 2]); args = ["u"])
    check_rhs(jfaq(jidx(singleton, 1, "i"), ["i"], Dict("i" => axis); args = [singleton]), [1, 2, 3])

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

    # The makearray branch changes well inside the surrounding loop. The
    # affine partition needs its cut in the gather's position space.
    ma = jop("makearray"; regions = [[[35, 45]]], values = [jidx("u", jop("-", "k", 15))])
    interior = jfaq(jidx(ma, "k"), ["k"], Dict("k" => [16, 65]); args = ["u"])
    check_rhs(gather(interior), [zeros(19); 20:30; zeros(20)])
end

@testset "FAQ positional gathers in halo and restrict" begin
    function faq_problem(producer, n)
        axis = Dict("from" => "x")
        lhs = jfaq(jD(jidx("u", "i")), ["i"], Dict("i" => axis); args = ["u"])
        rhs = jfaq(jidx(producer, "i"), ["i"], Dict("i" => axis); args = [producer])
        return esm_problem(_faq_position_doc(rhs, n; lhs), (0.0, 1.0))
    end

    dec = Decomposition(axes = ["x" => (period = nothing,)])
    shifted = jfaq(jidx("u", jop("+", "k", 1)), ["k"], Dict("k" => [0, 2]); args = ["u"])
    fill = jfaq(jidx("u", jop("+", "k", 2)), ["k"], Dict("k" => [0, 2]); args = ["u"])
    region = jop("makearray"; regions = [[[2, 4]]], values = [fill])
    for (producer, n) in ((shifted, 3), (region, 4))
        prob = faq_problem(producer, n)
        prog = rhs_program(prob)
        @test halo(prog, dec) == Dict(("M.u", "x") => (0, 0))
        tile = restrict(prog, dec; owned = ("x" => 2:2,), storage = ("x" => 2:2,))
        du = [NaN]
        rhs!(du, tile, rhs_workspace(tile), [2.0], Float64[], prob.p, 0.0, default_forcing_set(prog))
        @test du == [2.0]
    end

    shifted = jfaq(jidx("u", "k"), ["k"], Dict("k" => [2, 4]); args = ["u"])
    prog = rhs_program(faq_problem(shifted, 3))
    @test halo(prog, dec) == Dict(("M.u", "x") => (0, 1))
    @test_throws r"range_halo_insufficient" restrict(prog, dec; owned = ("x" => 1:1,), storage = ("x" => 1:1,))
end
