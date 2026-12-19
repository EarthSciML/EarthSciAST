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
# function accepts, and the result selected with `ifelse`. For other `Real`
# types the domain test uses the primal and the operation keeps the original operand.

const _IEEEF = Base.IEEEFloat

@inline _ieee_log(x::T) where {T <: _IEEEF} = ifelse(x < zero(T), T(NaN), log(abs(x)))
@inline _ieee_log(x::Real) = _value(x) < 0 ? oftype(float(x), NaN) : log(x)

@inline _ieee_log10(x::T) where {T <: _IEEEF} = ifelse(x < zero(T), T(NaN), log10(abs(x)))
@inline _ieee_log10(x::Real) = _value(x) < 0 ? oftype(float(x), NaN) : log10(x)

# `sqrt_llvm` is the hardware square root: NaN below zero, `-0` at `-0`.
@inline _ieee_sqrt(x::T) where {T <: _IEEEF} = Base.sqrt_llvm(x)
@inline _ieee_sqrt(x::Real) = _value(x) < 0 ? oftype(float(x), NaN) : sqrt(x)

for f in (:sin, :cos, :tan)
    g = Symbol(:_ieee_, f)
    @eval begin
        @inline $g(x::T) where {T <: _IEEEF} =
            ifelse(isinf(x), T(NaN), $f(ifelse(isinf(x), zero(T), x)))
        @inline $g(x::Real) = isinf(_value(x)) ? oftype(float(x), NaN) : $f(x)
    end
end

# `x ^ y`. An integer exponent never throws in Base and gets Base's own
# integer power. For a float exponent, a positive base is Base's `^` behind
# one comparison, inlined at the call and constant-propagated as Base's `^` is
# when written in a kernel: a wrapper that leaves it an out-of-line call loses
# the specialization on a constant `y` and costs about a quarter more per
# power. Zero, negative and NaN bases take `_ieee_pow_nonpositive`.
@inline _ieee_pow(x::Real, y::Integer) = x^y
Base.@constprop :aggressive @inline function _ieee_pow(x::T, y::T) where {T <: _IEEEF}
    x > zero(T) && return @inline x^y
    return _ieee_pow_nonpositive(x, y)
end
Base.@constprop :aggressive @inline _ieee_pow(x::_IEEEF, y::_IEEEF) = _ieee_pow(promote(x, y)...)
@inline function _ieee_pow(x::Real, y::Real)
    yp = _value(y)
    (_value(x) < 0 && isfinite(yp) && !isinteger(yp)) && return oftype(float(x), NaN)
    return x^y
end

# Base's `^` of `|x|` never throws, and its magnitude is Base's `x ^ y`
# wherever that does not throw (a power by squaring is symmetric under
# negation). Selects give a negative base its sign for an odd integral `y`
# (`-0` included, where Base loses it for a large odd `y`) and NaN for a
# non-integral `y` (NaN included: `|-1|^NaN` is 1) at a finite negative base.
# `(-∞)^y`, `(-1)^±∞` and `x^±∞` are already `|x|`'s value.
@noinline function _ieee_pow_nonpositive(x::T, y::T) where {T <: _IEEEF}
    r = abs(x)^y
    yint = isinteger(y)
    odd = yint & !isinteger(y / 2)
    bad = (x < zero(T)) & isfinite(x) & !yint & !isinf(y)
    return ifelse(bad, T(NaN), ifelse(signbit(x) & odd, -r, r))
end

# The Base function name of a registry row and the name of its IEEE form.
const _IEEE_FNSYM = Dict{Symbol, Symbol}(
    :log => :_ieee_log, :log10 => :_ieee_log10, :sqrt => :_ieee_sqrt,
    :sin => :_ieee_sin, :cos => :_ieee_cos, :tan => :_ieee_tan, :^ => :_ieee_pow,
)

_ieee_fnsym(s::Symbol) = get(_IEEE_FNSYM, s, s)
