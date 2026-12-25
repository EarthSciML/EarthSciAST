# Shared forward-mode derivative helpers for the EarthSciAST.jl suite.
#
# A test file that differentiates a built right-hand side or observed does
# `include("dual_helpers.jl")` next to its `include("testutils.jl")`. They are a
# file of their own because they load ForwardDiff, and with it the package's
# ForwardDiff extension: files that do not differentiate stay clear of both, and
# the sub-suites that include testutils.jl have no ForwardDiff in their
# environments. The guard is per including module, as in testutils.jl.
using Test
using ForwardDiff
include("testutils.jl")

if !isdefined(@__MODULE__, :ESM_DUAL_HELPERS_LOADED)

    const ESM_DUAL_HELPERS_LOADED = true

    # ---------------------------------------------------------------------------
    # Forward-mode derivatives at one dual-number type.
    #
    # `ForwardDiff.derivative` / `gradient` / `jacobian` tag their dual numbers
    # with the type of the function they are given, and `gradient` / `jacobian`
    # also size them by the length of the input. Every closure and every length is
    # then a number type of its own, for which a built right-hand side (and the
    # interpreter's walker) compiles again. The helpers below seed one input
    # component per call at `Dual{Nothing, Float64, 1}`, so each right-hand side
    # compiles once, whatever differentiates it. Use them wherever the derivative
    # is what is tested; call ForwardDiff's own functions where that call is.
    # ---------------------------------------------------------------------------

    # `x` as a dual number with the given partials, under the one fixed tag.
    seeded_dual(x, partials...) = ForwardDiff.Dual{Nothing}(x, partials...)

    # The derivative of `f` (a number or an array) at the number `x`.
    dual_derivative(@nospecialize(f), x) = ForwardDiff.partials.(f(seeded_dual(x, 1.0)), 1)

    # The partial derivatives of `f` at the vector `x`, one per component of `x`.
    function _dual_partials(@nospecialize(f), x)
        seeded(j) = [seeded_dual(x[i], Float64(i == j)) for i in eachindex(x)]
        return [ForwardDiff.partials.(f(seeded(j)), 1) for j in eachindex(x)]
    end
    # The gradient of a number-valued `f`, and the Jacobian of a vector-valued one.
    dual_gradient(@nospecialize(f), x) = _dual_partials(f, x)
    dual_jacobian(@nospecialize(f), x) = reduce(hcat, _dual_partials(f, x))

    # The state Jacobian of the right-hand side `f!` at `(u, p, t)`.
    rhs_jacobian(@nospecialize(f!), u, p, t) = dual_jacobian(uu -> rhs_du(f!, uu, p, t), u)

end # ESM_DUAL_HELPERS_LOADED guard
