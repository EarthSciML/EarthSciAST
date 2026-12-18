"""
    EarthSciASTForwardDiffExt

The AD-primal seam, loaded automatically when `ForwardDiff` is in the session.
It supplies the one method the core `EarthSciAST._value` generic is missing:
unwrap a `ForwardDiff.Dual` to the real number underneath it.

Why an extension rather than a hard dependency: nothing in the numeric core
needs ForwardDiff, and the core's `_value(x) = x` identity is COMPLETE on its
own — a `Dual` cannot exist in a session that has not loaded ForwardDiff, and if
it has, this extension is loaded too (Julia fires an extension as soon as its
trigger package is loaded, whoever loads it — a stiff solver pulling in
ForwardDiff for its Jacobian is enough). So the identity is never wrong and this
method is never missing. The base package stays AD-agnostic.

`_value` is how a build-time gate or a scatter key reads a dual number's primal,
and how the evaluators make every decision on run-time values: comparisons and
the tests of `ifelse`, `and`, `or` and `not`. `_esm_max`, `_esm_min` and
`_esm_abs` pick their argument the same way (`src/tree_walk/rhs_seams.jl`).
"""
module EarthSciASTForwardDiffExt

import EarthSciAST: _value, _esm_max, _esm_min, _esm_abs
import ForwardDiff
using ForwardDiff: Dual, value, partials, tagtype

# Recursive, so a nested `Dual` (ForwardDiff-over-ForwardDiff — e.g. a
# second-order sensitivity, or a Hessian over a stiff solve) strips all the way
# down to the underlying real primal in a single call rather than yielding an
# inner `Dual` that `Float64(…)` would still choke on.
@inline _value(d::ForwardDiff.Dual) = _value(ForwardDiff.value(d))

# `max`, `min` and `abs` of the evaluators under a `Dual` (rhs_seams.jl). The
# value is the one the primal evaluation computes (`max`/`min`/`abs` of the
# values, so a signed zero comes out as it does there), and the partials are
# those of the argument esm-jacobian-spec §3.2 differentiates: `ifelse(p >= q,
# d[p], d[q])` for `max(p, q)`, `<=` for `min` (a tie keeps the earlier
# argument), and `ifelse(a < 0, -1, 1) * d[a]` for `abs`. ForwardDiff's own
# methods break a tie of the values on the partials (`isless`), and its `abs`
# takes the sign bit, so -0.0 differentiates as -1.
@inline function _esm_max(x::D, y::D) where {D <: Dual}
    return Dual{tagtype(D)}(_esm_max(value(x), value(y)), partials(_value(x) >= _value(y) ? x : y))
end
@inline function _esm_min(x::D, y::D) where {D <: Dual}
    return Dual{tagtype(D)}(_esm_min(value(x), value(y)), partials(_value(x) <= _value(y) ? x : y))
end
# Mixed arguments (a `Float64` literal or seed, or two tags) promote first.
for f in (:_esm_max, :_esm_min)
    @eval begin
        @inline $f(x::Dual, y::Dual) = $f(promote(x, y)...)
        @inline $f(x::Dual, y::Real) = $f(promote(x, y)...)
        @inline $f(x::Real, y::Dual) = $f(promote(x, y)...)
    end
end
@inline _esm_abs(x::Dual) = _value(x) < 0 ? -x : Dual{tagtype(typeof(x))}(_esm_abs(value(x)), partials(x))

end
