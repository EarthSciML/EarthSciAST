# ========================================================================
# The elementary functions with IEEE 754 / C99 Annex F values
# ========================================================================
#
# esm-spec §4.2: a pole, an overflow or an operand outside a function's real
# domain gives the IEEE 754 value (C99 Annex F for `pow`), never an error.
# Base throws `DomainError` for `log`/`log10`/`sqrt` of a negative number, for
# `sin`/`cos`/`tan` of an infinity, and for `^` of a negative base with a
# finite non-integral exponent, so every evaluator of this package calls these
# functions instead (`_op_fnsym`, tree_walk/op_ladder.jl). A build with
# `ieee_math = false` emits the Base functions again, for speed, and is not
# conformant there.
#
# Each method for a hardware float is free of a branch the Base function does
# not already take: the out-of-domain operand is replaced by one the Base
# function accepts, and the result selected with `ifelse`. Any other `Real`
# (a `ForwardDiff.Dual` in a Jacobian walk) takes the plain test.

const _IEEEF = Base.IEEEFloat

@inline _ieee_log(x::T) where {T <: _IEEEF} = ifelse(x < zero(T), T(NaN), log(abs(x)))
@inline _ieee_log(x::Real) = x < zero(x) ? oftype(float(x), NaN) : log(x)

@inline _ieee_log10(x::T) where {T <: _IEEEF} = ifelse(x < zero(T), T(NaN), log10(abs(x)))
@inline _ieee_log10(x::Real) = x < zero(x) ? oftype(float(x), NaN) : log10(x)

# `sqrt_llvm` is the hardware square root: NaN below zero, `-0` at `-0`.
@inline _ieee_sqrt(x::T) where {T <: _IEEEF} = Base.sqrt_llvm(x)
@inline _ieee_sqrt(x::Real) = x < zero(x) ? oftype(float(x), NaN) : sqrt(x)

for f in (:sin, :cos, :tan)
    g = Symbol(:_ieee_, f)
    @eval begin
        @inline $g(x::T) where {T <: _IEEEF} =
            ifelse(isinf(x), T(NaN), $f(ifelse(isinf(x), zero(T), x)))
        @inline $g(x::Real) = isinf(x) ? oftype(float(x), NaN) : $f(x)
    end
end

# `x ^ y`. An integer exponent never throws in Base and gets Base's own
# integer power. For a float exponent, a positive base is Base's `^` behind one
# comparison; zero, negative and NaN bases take `_ieee_pow_slow`.
@inline _ieee_pow(x::Real, y::Integer) = x^y
@inline function _ieee_pow(x::T, y::T) where {T <: _IEEEF}
    x > zero(T) && return x^y
    return _ieee_pow_slow(x, y)
end
@inline _ieee_pow(x::_IEEEF, y::_IEEEF) = _ieee_pow(promote(x, y)...)
@inline function _ieee_pow(x::Real, y::Real)
    (x < zero(x) && isfinite(y) && !isinteger(y)) && return oftype(float(x), NaN)
    return x^y
end

# `y` an odd integer (every float of magnitude at least 2^53 is even).
@inline _odd_integral(y::AbstractFloat) = isinteger(y) && !isinteger(y / 2)

@noinline function _ieee_pow_slow(x::T, y::T) where {T <: _IEEEF}
    # Annex F at a zero base: `(±0)^y` is `±0` (y > 0) or `±∞` (y < 0) for an
    # odd integer y, else `+0` / `+∞`; `abs(x)^y` is the unsigned value. Base
    # loses the sign of zero for a large odd y.
    iszero(x) && return _odd_integral(y) ? copysign(abs(x)^y, x) : abs(x)^y
    if x < zero(T) && isfinite(y) && !isinteger(y)
        # A negative base with a non-integral exponent: NaN, but `(-∞)^y` is
        # `+∞` (y > 0) or `+0` (y < 0).
        return isinf(x) ? (y > zero(T) ? T(Inf) : zero(T)) : T(NaN)
    end
    return x^y
end

# The Base function name of a registry row and the name of its IEEE form.
const _IEEE_FNSYM = Dict{Symbol, Symbol}(
    :log => :_ieee_log, :log10 => :_ieee_log10, :sqrt => :_ieee_sqrt,
    :sin => :_ieee_sin, :cos => :_ieee_cos, :tan => :_ieee_tan, :^ => :_ieee_pow,
)

_ieee_fnsym(s::Symbol) = get(_IEEE_FNSYM, s, s)
