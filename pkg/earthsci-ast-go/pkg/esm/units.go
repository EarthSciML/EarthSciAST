package esm

import (
	"errors"
	"fmt"
	"maps"
	"math"
	"math/big"
	"sort"
	"strconv"
	"strings"

	"github.com/EarthSciML/EarthSciAST/pkg/earthsci-ast-go/pkg/esm/internal/unitspell"
)

// Rat is an exact RATIONAL unit exponent (num/den).
//
// Dimension exponents are rational, not integer: `1/s^0.5` is the noise
// intensity of an SDE (tests/fixtures/sde/*.esm), `m^(1/2)` and `s^(-1/2)`
// appear wherever a square root of a dimensional quantity does, and `sqrt(x)`
// halves whatever exponents x carries. An int8 exponent vector cannot represent
// any of them, so — now that an unparseable unit is a HARD ERROR — an integer
// representation falsely rejects those files.
//
// The ZERO VALUE is the exponent 0: every operation normalizes a zero (or
// missing) denominator to 1 via fix(), so `Rat{}` and a composite literal such
// as `Rat{Num: 2}` are both well-formed. Nothing compares two Rats (or two
// Dimensions) with `==` — Equal cross-multiplies, so a non-reduced value never
// silently compares unequal to its reduced form.
type Rat struct {
	Num int32 `json:"num"`
	Den int32 `json:"den"`
}

// newRat builds a Rat in lowest terms with a positive denominator. A zero
// denominator is treated as 1 (see the Rat doc comment). It panics with
// errExponentOverflow on a value outside the int32 range; newRatChecked
// reports it instead.
func newRat(num, den int64) Rat {
	return mustRat(newRatChecked(num, den))
}

// errExponentOverflow is the panic value of the unchecked Rat, Dimension,
// ExactScale and Unit arithmetic when an exponent leaves the int32 range. Those
// operations serve the fixed unit registry; arithmetic on a document's units
// goes through the *Checked variants, which report the overflow instead.
var errExponentOverflow = errors.New("unit exponent overflows the int32 fraction it is held in")

// mustRat unwraps a checked Rat result, panicking on overflow. Returning the
// zero Rat instead would turn the exponent into 0 — dimensionless — and let a
// dimensional quantity pass a dimensionless check.
func mustRat(r Rat, ok bool) Rat {
	if !ok {
		panic(errExponentOverflow)
	}
	return r
}

// newRatChecked is newRat that also reports whether the reduced numerator and
// denominator fit the Rat representation (int32).
func newRatChecked(num, den int64) (Rat, bool) {
	if den == 0 {
		den = 1
	}
	if den < 0 {
		num, den = -num, -den
	}
	if g := gcd64(num, den); g > 1 {
		num, den = num/g, den/g
	}
	if num < math.MinInt32 || num > math.MaxInt32 || den < 1 || den > math.MaxInt32 {
		return Rat{}, false
	}
	return Rat{Num: int32(num), Den: int32(den)}, true
}

func gcd64(a, b int64) int64 {
	if a < 0 {
		a = -a
	}
	if b < 0 {
		b = -b
	}
	for b != 0 {
		a, b = b, a%b
	}
	if a == 0 {
		return 1
	}
	return a
}

// fix normalizes the zero-value / int-literal spelling (Den == 0) to a proper
// fraction over 1.
func (r Rat) fix() Rat {
	if r.Den == 0 {
		return Rat{Num: r.Num, Den: 1}
	}
	return r
}

// ratInt is the exponent n/1. It panics with errExponentOverflow outside the
// int32 range.
func ratInt(n int) Rat { return mustRat(ratIntChecked(n)) }

// ratIntChecked is ratInt that reports an out-of-range n instead.
func ratIntChecked(n int) (Rat, bool) {
	return newRatChecked(int64(n), 1)
}

// Add returns r + o. It panics with errExponentOverflow on overflow.
func (r Rat) Add(o Rat) Rat { return mustRat(r.AddChecked(o)) }

// Sub returns r − o. It panics with errExponentOverflow on overflow.
func (r Rat) Sub(o Rat) Rat { return mustRat(r.SubChecked(o)) }

// Mul returns r × o. It panics with errExponentOverflow on overflow.
func (r Rat) Mul(o Rat) Rat { return mustRat(r.MulChecked(o)) }

// AddChecked returns r + o and whether it fits the Rat representation.
func (r Rat) AddChecked(o Rat) (Rat, bool) {
	a, b := r.fix(), o.fix()
	return newRatChecked(int64(a.Num)*int64(b.Den)+int64(b.Num)*int64(a.Den), int64(a.Den)*int64(b.Den))
}

// SubChecked returns r − o and whether it fits the Rat representation.
func (r Rat) SubChecked(o Rat) (Rat, bool) {
	a, b := r.fix(), o.fix()
	return newRatChecked(int64(a.Num)*int64(b.Den)-int64(b.Num)*int64(a.Den), int64(a.Den)*int64(b.Den))
}

// MulChecked returns r × o and whether it fits the Rat representation.
func (r Rat) MulChecked(o Rat) (Rat, bool) {
	a, b := r.fix(), o.fix()
	return newRatChecked(int64(a.Num)*int64(b.Num), int64(a.Den)*int64(b.Den))
}

// Equal reports whether two exponents denote the same rational number,
// regardless of whether either is in lowest terms.
func (r Rat) Equal(o Rat) bool {
	a, b := r.fix(), o.fix()
	return int64(a.Num)*int64(b.Den) == int64(b.Num)*int64(a.Den)
}

// IsZero reports whether the exponent is 0.
func (r Rat) IsZero() bool { return r.fix().Num == 0 }

// Float returns the exponent as a float64 (used for scale arithmetic).
func (r Rat) Float() float64 {
	a := r.fix()
	return float64(a.Num) / float64(a.Den)
}

// Neg returns −r.
func (r Rat) Neg() Rat {
	a := r.fix()
	return Rat{Num: -a.Num, Den: a.Den}
}

// String renders the exponent: "2", "-1", "1/2", "-3/2".
func (r Rat) String() string {
	a := r.fix()
	if a.Den == 1 {
		return strconv.Itoa(int(a.Num))
	}
	return fmt.Sprintf("%d/%d", a.Num, a.Den)
}

// Dimension is a vector of RATIONAL exponents over the 7 SI base units plus
// radian. Index order: m, kg, s, mol, K, A, cd, rad.
type Dimension [8]Rat

const (
	dimLength = iota
	dimMass
	dimTime
	dimAmount
	dimTemperature
	dimCurrent
	dimLuminosity
	dimAngle
)

// Dimensionless is the zero vector.
var Dimensionless = Dimension{}

// Multiply adds component-wise exponents. It panics with errExponentOverflow
// on overflow; see MultiplyChecked.
func (d Dimension) Multiply(other Dimension) Dimension {
	r, ok := d.MultiplyChecked(other)
	if !ok {
		panic(errExponentOverflow)
	}
	return r
}

// MultiplyChecked is Multiply that reports an exponent overflow instead.
func (d Dimension) MultiplyChecked(other Dimension) (Dimension, bool) {
	var r Dimension
	for i := range d {
		var ok bool
		if r[i], ok = d[i].AddChecked(other[i]); !ok {
			return Dimension{}, false
		}
	}
	return r, true
}

// Divide subtracts component-wise exponents. It panics with
// errExponentOverflow on overflow; see DivideChecked.
func (d Dimension) Divide(other Dimension) Dimension {
	r, ok := d.DivideChecked(other)
	if !ok {
		panic(errExponentOverflow)
	}
	return r
}

// DivideChecked is Divide that reports an exponent overflow instead.
func (d Dimension) DivideChecked(other Dimension) (Dimension, bool) {
	var r Dimension
	for i := range d {
		var ok bool
		if r[i], ok = d[i].SubChecked(other[i]); !ok {
			return Dimension{}, false
		}
	}
	return r, true
}

// Power scales each exponent by the integer n.
func (d Dimension) Power(n int) Dimension {
	return d.PowerRat(ratInt(n))
}

// PowerRat scales each exponent by the rational e — the operation `sqrt` and a
// fractional literal exponent both need. It panics with errExponentOverflow on
// overflow; see PowerRatChecked.
func (d Dimension) PowerRat(e Rat) Dimension {
	r, ok := d.PowerRatChecked(e)
	if !ok {
		panic(errExponentOverflow)
	}
	return r
}

// PowerRatChecked is PowerRat that reports an exponent overflow instead.
func (d Dimension) PowerRatChecked(e Rat) (Dimension, bool) {
	var r Dimension
	for i := range d {
		var ok bool
		if r[i], ok = d[i].MulChecked(e); !ok {
			return Dimension{}, false
		}
	}
	return r, true
}

// Equal reports whether two dimensions denote the same exponent vector.
func (d Dimension) Equal(other Dimension) bool {
	for i := range d {
		if !d[i].Equal(other[i]) {
			return false
		}
	}
	return true
}

// IsDimensionless reports whether every exponent is zero.
func (d Dimension) IsDimensionless() bool {
	for i := range d {
		if !d[i].IsZero() {
			return false
		}
	}
	return true
}

// String renders a dimension vector in SI-base notation (e.g. "m*kg/s^2",
// "1/s^(1/2)").
func (d Dimension) String() string {
	if d.IsDimensionless() {
		return "1"
	}
	symbols := [8]string{"m", "kg", "s", "mol", "K", "A", "cd", "rad"}
	var num, den []string
	for i := range d {
		e := d[i].fix()
		switch {
		case e.Num > 0:
			num = append(num, dimFactor(symbols[i], e))
		case e.Num < 0:
			den = append(den, dimFactor(symbols[i], e.Neg()))
		}
	}
	var sb strings.Builder
	if len(num) == 0 {
		sb.WriteString("1")
	} else {
		sb.WriteString(strings.Join(num, "*"))
	}
	if len(den) > 0 {
		sb.WriteString("/")
		sb.WriteString(strings.Join(den, "/"))
	}
	return sb.String()
}

// radDim is the dimension of a plane angle (the `rad` base axis) — what the
// inverse circular functions return.
func radDim() Dimension {
	var d Dimension
	d[dimAngle] = ratInt(1)
	return d
}

// isAngleDim reports whether a dimension is exactly a plane angle (rad^1), the
// argument the circular functions accept alongside a pure number.
func isAngleDim(d Dimension) bool { return d.Equal(radDim()) }

// scaledDimensionlessSpellings are the registry spellings of the
// dimensionless-but-SCALED units, most common first, used to NAME a scale in a
// diagnostic ("... (ppm); divide by 1 ppm ...").
//
// A fixed, ORDERED table rather than a reverse sweep of the registry: the
// registry is a map, so a sweep would pick "ppmv" or "ppm" depending on
// iteration order and the five bindings would print different messages for the
// same document. The same table, in the same order, is in every binding.
var scaledDimensionlessSpellings = []struct {
	name string
	pow  int
}{
	{"percent", -2},
	{"ppm", -6},
	{"ppb", -9},
	{"ppt", -12},
}

// scaledDimensionlessSpelling is the canonical registry spelling of a
// dimensionless unit at `e` (1/100 -> "percent", 1e-6 -> "ppm"), or "".
func scaledDimensionlessSpelling(e ExactScale) string {
	for _, entry := range scaledDimensionlessSpellings {
		if exactPow10(entry.pow).Equal(e) {
			return entry.name
		}
	}
	return ""
}

// isPureNumber reports whether a unit is dimensionless AT SCALE 1 — a PURE
// NUMBER.
//
// This is what esm-spec §4.8.3's "the argument MUST be dimensionless" means for
// a strict transcendental (issue #409): `ppm` and `percent` are dimensionless
// too, and `log(x [ppm])` has two defensible readings — the log of the ppm
// NUMBER, or the log of the mole fraction — that differ by ln(1e-6) =
// 13.8155…. Dimension alone cannot tell them apart, so the checker refuses
// rather than picking one.
func isPureNumber(u *Unit) bool { return u.Dim.IsDimensionless() && u.Exact.IsOne() }

// isPureAngleDim reports whether d is a nonzero power of the angle axis and of
// nothing else: rad, deg, sr (rad^2), 1/rad (esm-spec §4.8.3 "An angle meets a
// pure number").
func isPureAngleDim(d Dimension) bool {
	if d[dimAngle].IsZero() {
		return false
	}
	for i := range d {
		if i != dimAngle && !d[i].IsZero() {
			return false
		}
	}
	return true
}

// angleAsNumber is u, a pure angle, with its angle axis removed and its exact
// scale KEPT: rad becomes a pure number at scale 1, deg one at scale pi/180
// (esm-spec §4.8.3 "An angle meets a pure number").
func angleAsNumber(u *Unit) *Unit {
	return &Unit{Scale: u.Scale, Exact: u.Exact}
}

// angleMeetsNumber is the pair to compare where a and b meet at an equation's
// two sides or an observed variable's declared units against its definition: a
// pure angle meeting a pure number loses its angle axis (esm-spec §4.8.3);
// any other pair is returned unchanged.
func angleMeetsNumber(a, b *Unit) (*Unit, *Unit) {
	if a == nil || b == nil {
		return a, b
	}
	switch {
	case isPureAngleDim(a.Dim) && b.Dim.IsDimensionless():
		return angleAsNumber(a), b
	case a.Dim.IsDimensionless() && isPureAngleDim(b.Dim):
		return a, angleAsNumber(b)
	}
	return a, b
}

// anglesMeetNumbers applies the same rule to the known operands of an
// agreement position (+ - min max, the ifelse branches, a comparison): when at
// least one is a pure number and at least one a pure angle, every pure angle
// loses its angle axis and keeps its scale, so an agreeing result has the pure
// number's unit. The rule never makes two angle units agree with each other
// (esm-spec §4.8.3: `rad` against `sr` is still a mismatch), so when the pure
// angles do not all share one unit the operands are left as they are and the
// ordinary comparison reports the disagreement. The slice is modified in place.
func anglesMeetNumbers(known []*Unit) {
	number := false
	var angle *Unit
	for _, u := range known {
		number = number || u.Dim.IsDimensionless()
		if !isPureAngleDim(u.Dim) {
			continue
		}
		if angle == nil {
			angle = u
		} else if !angle.Dim.Equal(u.Dim) || !angle.Exact.Equal(u.Exact) {
			return
		}
	}
	if !number || angle == nil {
		return
	}
	for i, u := range known {
		if isPureAngleDim(u.Dim) {
			known[i] = angleAsNumber(u)
		}
	}
}

// pureNumberArgument is the argument an op that requires a pure number reads
// (the strict transcendentals and asin acos atan): a pure angle loses its angle
// axis and keeps its scale (esm-spec §4.8.3), so rad passes and deg is refused
// for its scale. The error is that refusal, nil when the argument may go on to
// the ordinary checks.
func pureNumberArgument(op string, arg *Unit) (*Unit, error) {
	if arg == nil || !isPureAngleDim(arg.Dim) {
		return arg, nil
	}
	if !arg.Exact.IsOne() {
		return nil, mismatchErrf("Argument to '%s' is an angle at scale %s, not 1 rad; where an "+
			"angle meets a pure number its scale is kept (esm-spec §4.8.3), so convert it to rad first",
			op, arg.Exact)
	}
	return angleAsNumber(arg), nil
}

// scaledDimensionlessErr is the §4.8.3 refusal for a dimensionless-but-SCALED
// argument to an op that requires a pure number.
//
// It names the REPAIR, not only the refusal: the author states the reading by
// dividing by a quantity carrying the scale, which costs one node and records
// the decision in the document. Normalizing silently instead would change the
// numbers of every document that already passes a `percent` or a `ppm` into
// `exp`/`log`. The same sentence is in every binding.
func scaledDimensionlessErr(op string, u *Unit) error {
	shown := u.Exact.String()
	if name := scaledDimensionlessSpelling(u.Exact); name != "" {
		return mismatchErrf("Argument to '%s' must be dimensionless at scale 1, but is "+
			"dimensionless at scale %s (%s); divide by 1 %s, or by the scale you mean, "+
			"to state which reading is intended", op, shown, name, name)
	}
	return mismatchErrf("Argument to '%s' must be dimensionless at scale 1, but is "+
		"dimensionless at scale %s; divide by a quantity carrying that scale to state "+
		"which reading is intended", op, shown)
}

// angleNormalizationFactor is the factor that brings a quantity in `u` to
// RADIANS, when `u` is a plane angle at a scale other than 1 (esm-spec §4.8.3,
// issue #409). `ok` is false for anything else — a pure number, a `rad`, a
// dimensional unit — so a document that declares no scaled angle is rewritten
// not at all.
func angleNormalizationFactor(u Unit) (float64, bool) {
	if !isAngleDim(u.Dim) || u.Exact.IsOne() {
		return 0, false
	}
	return u.Scale, true
}

// dimFactor renders one base-unit factor with a POSITIVE exponent: "m",
// "m^2", "m^(1/2)".
func dimFactor(symbol string, e Rat) string {
	e = e.fix()
	switch {
	case e.Num == 1 && e.Den == 1:
		return symbol
	case e.Den == 1:
		return fmt.Sprintf("%s^%d", symbol, e.Num)
	default:
		return fmt.Sprintf("%s^(%s)", symbol, e)
	}
}

// ExactScale is the EXACT scale of a unit relative to SI (esm-spec §4.8.1
// "Scales are EXACT"): a product of prime powers and a power of pi, each with a
// rational exponent, so mi is 2^4 * 3^2 * 5^-3 * 11 * 127. Multiplying units
// adds exponents, dividing subtracts them and a rational power multiplies them,
// so a composite unit's scale never rounds. The zero value is exactly 1. Every
// scale AGREEMENT (m + km, m/s = mi/h) is decided with Equal; the float Scale
// on Unit is kept for numeric conversion only.
type ExactScale struct {
	primes map[uint64]Rat
	pi     Rat
}

// exactInteger is the exact scale of a positive whole number.
func exactInteger(n uint64) ExactScale {
	if n == 0 {
		panic("a unit scale must be positive")
	}
	e := ExactScale{}
	rest := n
	for p := uint64(2); p*p <= rest; {
		for rest%p == 0 {
			e = e.bump(p, ratInt(1))
			rest /= p
		}
		if p == 2 {
			p = 3
		} else {
			p += 2
		}
	}
	if rest > 1 {
		e = e.bump(rest, ratInt(1))
	}
	return e
}

// exactRatio is num/den for positive whole numbers.
func exactRatio(num, den uint64) ExactScale {
	return exactInteger(num).Div(exactInteger(den))
}

// exactPow10 is 10^k.
func exactPow10(k int) ExactScale {
	return ExactScale{}.bump(2, ratInt(k)).bump(5, ratInt(k))
}

// exactPi is pi.
func exactPi() ExactScale {
	return ExactScale{pi: ratInt(1)}
}

// exactDecimal is the exact value of a positive decimal literal as the registry
// writes it ("0.3048", "133.322387415", "2.6867e20"). It panics on anything
// else: the registry is a fixed table, so a typo in it is a bug to fail on.
func exactDecimal(lit string) ExactScale {
	mantissa, exp := lit, 0
	if i := strings.IndexAny(lit, "eE"); i >= 0 {
		mantissa = lit[:i]
		v, err := strconv.Atoi(lit[i+1:])
		if err != nil {
			panic(fmt.Sprintf("registry decimal %q: %v", lit, err))
		}
		exp = v
	}
	intPart, fracPart := mantissa, ""
	if i := strings.IndexByte(mantissa, '.'); i >= 0 {
		intPart, fracPart = mantissa[:i], mantissa[i+1:]
	}
	n, err := strconv.ParseUint(strings.TrimLeft(intPart+fracPart, "0"), 10, 64)
	if err != nil {
		panic(fmt.Sprintf("registry decimal %q: %v", lit, err))
	}
	return exactInteger(n).Mul(exactPow10(exp - len(fracPart)))
}

// bump returns e with the exponent of prime p increased by by. It never mutates
// e's map, which may be shared with the unit it was copied from. It panics with
// errExponentOverflow on overflow.
func (e ExactScale) bump(p uint64, by Rat) ExactScale {
	out, ok := e.bumpChecked(p, by, Rat.AddChecked)
	if !ok {
		panic(errExponentOverflow)
	}
	return out
}

// bumpChecked returns e with the exponent of prime p replaced by op(exponent,
// by), reporting an exponent overflow instead of panicking.
func (e ExactScale) bumpChecked(p uint64, by Rat, op func(Rat, Rat) (Rat, bool)) (ExactScale, bool) {
	next, ok := op(e.primes[p].fix(), by.fix())
	if !ok {
		return ExactScale{}, false
	}
	out := ExactScale{primes: make(map[uint64]Rat, len(e.primes)+1), pi: e.pi}
	for k, v := range e.primes {
		out.primes[k] = v
	}
	if next.IsZero() {
		delete(out.primes, p)
	} else {
		out.primes[p] = next
	}
	return out, true
}

// Mul is the exact scale of a product of units. It panics with
// errExponentOverflow on overflow; see MulChecked.
func (e ExactScale) Mul(o ExactScale) ExactScale {
	out, ok := e.MulChecked(o)
	if !ok {
		panic(errExponentOverflow)
	}
	return out
}

// MulChecked is Mul that reports an exponent overflow instead.
func (e ExactScale) MulChecked(o ExactScale) (ExactScale, bool) {
	return e.combineChecked(o, Rat.AddChecked)
}

// Div is the exact scale of a quotient of units. It panics with
// errExponentOverflow on overflow; see DivChecked.
func (e ExactScale) Div(o ExactScale) ExactScale {
	out, ok := e.DivChecked(o)
	if !ok {
		panic(errExponentOverflow)
	}
	return out
}

// DivChecked is Div that reports an exponent overflow instead.
func (e ExactScale) DivChecked(o ExactScale) (ExactScale, bool) {
	return e.combineChecked(o, Rat.SubChecked)
}

// combineChecked folds o's exponents into e's with op (add for a product,
// subtract for a quotient).
func (e ExactScale) combineChecked(o ExactScale, op func(Rat, Rat) (Rat, bool)) (ExactScale, bool) {
	out := e
	for p, v := range o.primes {
		var ok bool
		if out, ok = out.bumpChecked(p, v, op); !ok {
			return ExactScale{}, false
		}
	}
	pi, ok := op(out.pi.fix(), o.pi.fix())
	if !ok {
		return ExactScale{}, false
	}
	out.pi = pi
	return out, true
}

// Pow is the exact scale of a unit raised to a rational power. It panics with
// errExponentOverflow on overflow; see PowChecked.
func (e ExactScale) Pow(r Rat) ExactScale {
	out, ok := e.PowChecked(r)
	if !ok {
		panic(errExponentOverflow)
	}
	return out
}

// PowChecked is Pow that reports an exponent overflow instead.
func (e ExactScale) PowChecked(r Rat) (ExactScale, bool) {
	pi, ok := e.pi.fix().MulChecked(r.fix())
	if !ok {
		return ExactScale{}, false
	}
	out := ExactScale{pi: pi}
	for p, v := range e.primes {
		scaled, ok := v.fix().MulChecked(r.fix())
		if !ok {
			return ExactScale{}, false
		}
		if out, ok = out.bumpChecked(p, scaled, Rat.AddChecked); !ok {
			return ExactScale{}, false
		}
	}
	return out, true
}

// Equal reports whether two exact scales are the same number.
func (e ExactScale) Equal(o ExactScale) bool {
	if !e.pi.fix().Equal(o.pi.fix()) || len(e.primes) != len(o.primes) {
		return false
	}
	for p, v := range e.primes {
		w, ok := o.primes[p]
		if !ok || !v.fix().Equal(w.fix()) {
			return false
		}
	}
	return true
}

// IsOne reports whether the scale is exactly 1.
func (e ExactScale) IsOne() bool {
	return len(e.primes) == 0 && e.pi.fix().IsZero()
}

// Float is the nearest float64, for diagnostics and numeric conversion. Two
// scales are never compared through it.
func (e ExactScale) Float() float64 {
	v := math.Pow(math.Pi, e.pi.fix().Float())
	for _, p := range sortedPrimes(e.primes) {
		v *= math.Pow(float64(p), e.primes[p].fix().Float())
	}
	return v
}

// RatioString renders the scale as "p/q", "p/q*pi" or "p/q*pi^k" in lowest
// terms ("/q" omitted when it is 1) -- the spelling
// tests/conformance/unit_registry pins. ok is false when an exponent is not
// whole (sqrt(km)).
func (e ExactScale) RatioString() (string, bool) {
	num, den := big.NewInt(1), big.NewInt(1)
	for _, p := range sortedPrimes(e.primes) {
		v := e.primes[p].fix()
		if v.Den != 1 {
			return "", false
		}
		n := int64(v.Num)
		if n < 0 {
			n = -n
		}
		pow := new(big.Int).Exp(new(big.Int).SetUint64(p), big.NewInt(n), nil)
		if v.Num > 0 {
			num.Mul(num, pow)
		} else {
			den.Mul(den, pow)
		}
	}
	pi := e.pi.fix()
	if pi.Den != 1 {
		return "", false
	}
	out := num.String()
	if den.Cmp(big.NewInt(1)) != 0 {
		out += "/" + den.String()
	}
	switch pi.Num {
	case 0:
	case 1:
		out += "*pi"
	default:
		out += fmt.Sprintf("*pi^%d", pi.Num)
	}
	return out, true
}

// String renders the scale for a diagnostic.
func (e ExactScale) String() string {
	if s, ok := e.RatioString(); ok {
		return s
	}
	return strconv.FormatFloat(e.Float(), 'g', -1, 64)
}

func sortedPrimes(m map[uint64]Rat) []uint64 {
	keys := make([]uint64, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Slice(keys, func(i, j int) bool { return keys[i] < keys[j] })
	return keys
}

// Unit is a named physical unit with a dimension vector and a scale factor
// relative to the canonical SI combination represented by Dim.
type Unit struct {
	Dim    Dimension
	Scale  float64
	Symbol string
	// Exact is the scale every agreement is decided on (esm-spec §4.8.1). Its
	// zero value is exactly 1, so a unit literal with Scale 1 needs no Exact.
	Exact ExactScale
}

// Multiply returns the product of two units (dimensions add, scales multiply).
// It panics with errExponentOverflow on overflow; see MultiplyChecked.
func (u Unit) Multiply(other Unit) Unit {
	return mustUnit(u.MultiplyChecked(other))
}

// MultiplyChecked is Multiply that returns errExponentOverflow instead of
// panicking.
func (u Unit) MultiplyChecked(other Unit) (Unit, error) {
	dim, ok := u.Dim.MultiplyChecked(other.Dim)
	if !ok {
		return Unit{}, errExponentOverflow
	}
	exact, ok := u.Exact.MulChecked(other.Exact)
	if !ok {
		return Unit{}, errExponentOverflow
	}
	return Unit{Dim: dim, Scale: u.Scale * other.Scale, Exact: exact}, nil
}

// Divide returns the quotient of two units. It panics with errExponentOverflow
// on overflow; see DivideChecked.
func (u Unit) Divide(other Unit) Unit {
	return mustUnit(u.DivideChecked(other))
}

// DivideChecked is Divide that returns errExponentOverflow instead of
// panicking.
func (u Unit) DivideChecked(other Unit) (Unit, error) {
	dim, ok := u.Dim.DivideChecked(other.Dim)
	if !ok {
		return Unit{}, errExponentOverflow
	}
	exact, ok := u.Exact.DivChecked(other.Exact)
	if !ok {
		return Unit{}, errExponentOverflow
	}
	return Unit{Dim: dim, Scale: u.Scale / other.Scale, Exact: exact}, nil
}

// Power raises a unit to an integer power.
func (u Unit) Power(n int) Unit {
	return u.PowerRat(ratInt(n))
}

// PowerRat raises a unit to a RATIONAL power (`s^(-1/2)`, `sqrt(m^3)`). It
// panics with errExponentOverflow on overflow; see PowerRatChecked.
func (u Unit) PowerRat(e Rat) Unit {
	return mustUnit(u.PowerRatChecked(e))
}

// PowerRatChecked is PowerRat that returns errExponentOverflow instead of
// panicking.
func (u Unit) PowerRatChecked(e Rat) (Unit, error) {
	dim, ok := u.Dim.PowerRatChecked(e)
	if !ok {
		return Unit{}, errExponentOverflow
	}
	exact, ok := u.Exact.PowChecked(e)
	if !ok {
		return Unit{}, errExponentOverflow
	}
	return Unit{Dim: dim, Scale: math.Pow(u.Scale, e.Float()), Exact: exact}, nil
}

func mustUnit(u Unit, err error) Unit {
	if err != nil {
		panic(err)
	}
	return u
}

// baseUnit constructs a single-dimension unit with an explicit scale.
func baseUnit(idx int, scale float64) Unit {
	var d Dimension
	d[idx] = ratInt(1)
	return Unit{Dim: d, Scale: scale}
}

// unitRegistry holds all symbols recognized by ParseUnit.
var unitRegistry = buildUnitRegistry()

func buildUnitRegistry() map[string]Unit {
	r := map[string]Unit{}

	// SI base units (scale 1).
	r["m"] = baseUnit(dimLength, 1.0)
	r["kg"] = baseUnit(dimMass, 1.0)
	r["s"] = baseUnit(dimTime, 1.0)
	r["mol"] = baseUnit(dimAmount, 1.0)
	r["K"] = baseUnit(dimTemperature, 1.0)
	r["A"] = baseUnit(dimCurrent, 1.0)
	r["cd"] = baseUnit(dimLuminosity, 1.0)
	r["rad"] = baseUnit(dimAngle, 1.0)

	// ORDER MATTERS BELOW. short_ton, mi and hp are DEFINED in terms of lb and
	// ft and read those entries back out of r rather than retyping their
	// scales, so each must be inserted after the entry it reads. A Go map read
	// of a missing key yields the zero Unit -- scale 0, no dimension -- so
	// reordering them would not panic, it would silently zero a scale.
	// TestParseUnitUSCustomary pins each of the three against its exact decimal
	// so that such a reorder fails loudly there.
	//
	// Mass (gram, because kg is the SI base but g/mg/ug are common).
	r["g"] = Unit{Dim: r["kg"].Dim, Scale: 1e-3, Exact: exactPow10(-3)}
	r["mg"] = Unit{Dim: r["kg"].Dim, Scale: 1e-6, Exact: exactPow10(-6)}
	r["ug"] = Unit{Dim: r["kg"].Dim, Scale: 1e-9, Exact: exactPow10(-9)}
	r["ng"] = Unit{Dim: r["kg"].Dim, Scale: 1e-12, Exact: exactPow10(-12)}
	// The international avoirdupois pound, exact by definition since 1959:
	// 1 lb = 0.45359237 kg -- and exactly short_ton/2000, so the table held the
	// DERIVED unit and not the one it is defined in. US emission rates are
	// tabulated in it: MOVES's NONROAD brake-specific fuel consumption is
	// lb/(hp*h) and its gasoline density constant CMFGAS is 6.237 lb/gal.
	r["lb"] = Unit{Dim: r["kg"].Dim, Scale: 0.45359237, Exact: exactDecimal("0.45359237")}
	// The two tons, both spelled UNAMBIGUOUSLY and neither spelled "ton". A bare
	// "ton" is three different masses (short 907.18474 kg, metric 1000 kg, long
	// 1016.0469088 kg), and a table whose job is to make a declared unit mean
	// ONE thing cannot hold a name that means three. "t" is excluded for the
	// same reason "d" is. short_ton is exactly 2000 international pounds --
	// what a US emissions inventory means by "tons", and exactly InMAP's
	// 907184740000 ug/short-ton emission-conversion constant.
	// The pound is READ BACK OUT of the table rather than retyped as 907.18474,
	// so this entry cannot drift away from the one that defines it.
	r["short_ton"] = Unit{Dim: r["kg"].Dim, Scale: 2000 * r["lb"].Scale, Exact: exactInteger(2000).Mul(r["lb"].Exact)}
	r["tonne"] = Unit{Dim: r["kg"].Dim, Scale: 1e3, Exact: exactPow10(3)}

	// Length scales.
	r["dm"] = Unit{Dim: r["m"].Dim, Scale: 1e-1, Exact: exactPow10(-1)}
	r["cm"] = Unit{Dim: r["m"].Dim, Scale: 1e-2, Exact: exactPow10(-2)}
	r["mm"] = Unit{Dim: r["m"].Dim, Scale: 1e-3, Exact: exactPow10(-3)}
	r["um"] = Unit{Dim: r["m"].Dim, Scale: 1e-6, Exact: exactPow10(-6)}
	r["nm"] = Unit{Dim: r["m"].Dim, Scale: 1e-9, Exact: exactPow10(-9)}
	r["km"] = Unit{Dim: r["m"].Dim, Scale: 1e3, Exact: exactPow10(3)}
	// The international foot, exact by definition since 1959: 1 ft = 0.3048 m.
	// Emission inventories are written in it -- the EPA FF10 point-source format
	// stores STKHGT and STKDIAM in feet -- and a format for air-quality models
	// that cannot spell the unit its own input files use forces every such
	// column to be declared in a unit it is not stored in. It has no long-form
	// alias: "foot"/"feet" are pinned as REJECTS by
	// tests/conformance/unit_registry, so the imperial family is symbol-only.
	r["ft"] = Unit{Dim: r["m"].Dim, Scale: 0.3048, Exact: exactDecimal("0.3048")}
	// The international mile, exact by definition since the same 1959
	// agreement: 1 mi = 5280 ft = 1609.344 m. The US onroad transportation
	// inventory is written in it end to end -- EPA MOVES stores
	// link.linkLength in miles, link.linkAvgSpeed in mi/h, and its whole
	// activity model is built on vehicle-MILES travelled -- so a table with
	// "ft" and not "mi" could spell a stack height and not a road. "mi/h"
	// composes; "mph" is deliberately not a name, and neither are "in" and
	// "yd", which no corpus column uses. The foot is READ BACK OUT of the table
	// rather than retyped as 1609.344, as short_ton reads the pound.
	r["mi"] = Unit{Dim: r["m"].Dim, Scale: 5280 * r["ft"].Scale, Exact: exactInteger(5280).Mul(r["ft"].Exact)}

	// Time scales.
	r["ms"] = Unit{Dim: r["s"].Dim, Scale: 1e-3, Exact: exactPow10(-3)}
	r["us"] = Unit{Dim: r["s"].Dim, Scale: 1e-6, Exact: exactPow10(-6)}
	r["ns"] = Unit{Dim: r["s"].Dim, Scale: 1e-9, Exact: exactPow10(-9)}
	r["min"] = Unit{Dim: r["s"].Dim, Scale: 60, Exact: exactInteger(60)}
	r["h"] = Unit{Dim: r["s"].Dim, Scale: 3600, Exact: exactInteger(3600)}
	r["hr"] = Unit{Dim: r["s"].Dim, Scale: 3600, Exact: exactInteger(3600)}
	r["hour"] = r["h"]
	// The day is spelled "day". The one-letter "d" is DELIBERATELY NOT a unit
	// (§4.8.1): it reads as a deci- prefix or as a differential, and a binding
	// that accepts it diverges permissively from the spec registry.
	r["day"] = Unit{Dim: r["s"].Dim, Scale: 86400, Exact: exactInteger(86400)}
	r["yr"] = Unit{Dim: r["s"].Dim, Scale: 365.25 * 86400, Exact: exactInteger(31557600)}
	r["year"] = r["yr"]

	// Volume (derived length^3 shortcut).
	liter := Unit{Dim: r["m"].Dim.Power(3), Scale: 1e-3, Exact: exactPow10(-3)}
	r["L"] = liter
	r["l"] = liter
	r["mL"] = Unit{Dim: liter.Dim, Scale: 1e-6, Exact: exactPow10(-6)}
	// The US liquid gallon, exact by definition: 231 in^3 = 3.785411784 L
	// (NIST SP 811 App. B) -- NOT the imperial gallon, which is 20% larger and
	// which a dimension-only check cannot tell apart from it. US fuel data is
	// per gallon: MOVES stores fueltype.fuelDensity in g/gal, its refuelling
	// spill rate in g/gal, and its dioxin and metal emission rates in g/gal.
	r["gal"] = Unit{Dim: liter.Dim, Scale: 3.785411784e-3, Exact: exactDecimal("0.003785411784")}

	// Length, long form. The corpus spells metres out ("meters/second" in a
	// description-driven fixture); both spellings are the same unit.
	r["meter"] = r["m"]
	r["meters"] = r["m"]

	// Temperature (Celsius shares the Kelvin dimension; offset is not modeled).
	// Celsius is spelled "degC", "Celsius" or "°C" (unitspell.Normalize folds
	// the latter into "degC"). The bare symbol "C" is NOT Celsius — see the
	// coulomb entry below.
	r["degC"] = r["K"]
	r["Celsius"] = r["K"]

	// Derived coherent SI units (scale 1 except where noted).
	r["Hz"] = Unit{Dim: r["s"].Dim.Power(-1), Scale: 1}
	r["N"] = r["kg"].Multiply(r["m"]).Divide(r["s"].Power(2))
	r["mN"] = Unit{Dim: r["N"].Dim, Scale: 1e-3, Exact: exactPow10(-3)}
	r["dyn"] = Unit{Dim: r["N"].Dim, Scale: 1e-5, Exact: exactPow10(-5)}
	r["Pa"] = r["N"].Divide(r["m"].Power(2))
	r["J"] = r["N"].Multiply(r["m"])
	r["kJ"] = Unit{Dim: r["J"].Dim, Scale: 1000, Exact: exactPow10(3)}
	r["MJ"] = Unit{Dim: r["J"].Dim, Scale: 1e6, Exact: exactPow10(6)}
	r["cal"] = Unit{Dim: r["J"].Dim, Scale: 4.184, Exact: exactDecimal("4.184")}
	r["kcal"] = Unit{Dim: r["J"].Dim, Scale: 4184, Exact: exactInteger(4184)}
	r["W"] = r["J"].Divide(r["s"])

	// Pressure (non-SI but ubiquitous in atmospheric science).
	r["atm"] = Unit{Dim: r["Pa"].Dim, Scale: 101325, Exact: exactInteger(101325)}
	// Micro-atmosphere: the standard unit of seawater/air CO2 partial pressure
	// (pCO2) throughout the ocean-carbon corpus.
	r["uatm"] = Unit{Dim: r["Pa"].Dim, Scale: 101325e-6, Exact: exactDecimal("0.101325")}
	r["bar"] = Unit{Dim: r["Pa"].Dim, Scale: 1e5, Exact: exactPow10(5)}
	r["hPa"] = Unit{Dim: r["Pa"].Dim, Scale: 100, Exact: exactPow10(2)}
	r["kPa"] = Unit{Dim: r["Pa"].Dim, Scale: 1000, Exact: exactPow10(3)}
	r["mbar"] = Unit{Dim: r["Pa"].Dim, Scale: 100, Exact: exactPow10(2)}
	r["Torr"] = Unit{Dim: r["Pa"].Dim, Scale: 101325.0 / 760.0, Exact: exactRatio(101325, 760)}
	r["mmHg"] = Unit{Dim: r["Pa"].Dim, Scale: 133.322387415, Exact: exactDecimal("133.322387415")}
	// Inch of mercury -- exactly 25.4 mmHg, the conventional value (NIST
	// SP 811). US barometric datasets store pressure in inHg; without this
	// entry such a column has no honest declaration, because a unit string
	// carries no numeric scale factor, so "25.4 mmHg" cannot be spelled either.
	r["inHg"] = Unit{Dim: r["Pa"].Dim, Scale: 3386.388640341, Exact: exactDecimal("3386.388640341")}
	// psi is lbf/in^2 = pound * standard gravity / inch^2, every factor exact
	// (esm-spec §4.8.1).
	r["psi"] = Unit{
		Dim:   r["Pa"].Dim,
		Scale: r["lb"].Scale * 9.80665 / (0.0254 * 0.0254),
		Exact: r["lb"].Exact.Mul(exactDecimal("9.80665")).Div(exactDecimal("0.0254").Pow(ratInt(2))),
	}

	// Energy / power (non-coherent multiples).
	r["erg"] = Unit{Dim: r["J"].Dim, Scale: 1e-7, Exact: exactPow10(-7)}
	r["BTU"] = Unit{Dim: r["J"].Dim, Scale: 1055.05585262, Exact: exactDecimal("1055.05585262")}
	r["Wh"] = Unit{Dim: r["J"].Dim, Scale: 3600, Exact: exactInteger(3600)}
	r["kWh"] = Unit{Dim: r["J"].Dim, Scale: 3.6e6, Exact: exactInteger(3600000)}
	r["kW"] = Unit{Dim: r["W"].Dim, Scale: 1000, Exact: exactPow10(3)}
	r["MW"] = Unit{Dim: r["W"].Dim, Scale: 1e6, Exact: exactPow10(6)}
	// Mechanical (imperial) horsepower -- 550 ft*lbf/s = 745.6998715822702 W
	// (NIST SP 811 App. B gives 7.456 999 E+02 W). The foot and the pound are
	// READ BACK OUT of the table rather than retyped as literals here, so this
	// entry cannot drift away from the two entries that define it. NOT the
	// metric horsepower (PS, 735.49875 W).
	// Engine ratings are the axis MOVES's NONROAD model bins on:
	// nrsourceusetype.hpAvg is horsepower and every nremissionrate row is
	// g/(hp*h).
	r["hp"] = Unit{Dim: r["W"].Dim, Scale: 550 * r["ft"].Scale * r["lb"].Scale * 9.80665, Exact: exactInteger(550).Mul(r["ft"].Exact).Mul(r["lb"].Exact).Mul(exactDecimal("9.80665"))}

	// Electromagnetic derived units.
	//
	// "C" is the COULOMB, per SI. It was previously bound to degrees Celsius,
	// which silently injected a temperature dimension into every electromagnetic
	// expression: tests/valid/units_dimensional_analysis.esm declares a charge
	// `q: "C"` and a field `E: "V/m"`, and their product — a force, declared "N"
	// — came out as kg*m*K/(s^3*A). Celsius has always had its own unambiguous
	// spellings ("degC", "°C"), so the SI reading is the correct one and the only
	// one that can be pinned as a cross-binding contract.
	r["C"] = r["A"].Multiply(r["s"])                                                      // coulomb = A*s
	r["V"] = r["W"].Divide(r["A"])                                                        // volt    = kg*m^2/(s^3*A)
	r["Ohm"] = r["V"].Divide(r["A"])                                                      // ohm     = kg*m^2/(s^3*A^2)
	r["F"] = Unit{Dim: r["C"].Dim.Divide(r["V"].Dim), Scale: 1}                           // farad   = A^2*s^4/(kg*m^2)
	r["T"] = Unit{Dim: r["V"].Multiply(r["s"]).Dim.Divide(r["m"].Dim.Power(2)), Scale: 1} // tesla   = kg/(s^2*A)

	// Temperature. degF is an INTERVAL of 5/9 K; like degC, the affine offset is
	// deliberately not modeled (dimensional analysis only cares about the scale).
	r["degF"] = Unit{Dim: r["K"].Dim, Scale: 5.0 / 9.0, Exact: exactRatio(5, 9)}

	// Plane angle. "degrees" is the long-form alias the corpus uses for lon/lat
	// coordinates and terrain aspect.
	//
	// The SINGULAR is registered too, and its absence was a bug rather than a
	// stylistic gap: esm-spec registers `degree`/`degrees` alike as rad × π/180,
	// six variables in `isrm.esm` spell it `degree`, and Rust (`units.rs`) and
	// Julia (`units.jl`) both carry the pair. TypeScript was missing it as well —
	// that is what stopped the app opening `isrm.esm` at all — making this the
	// third binding with the same hole. It survived cross-binding testing because
	// the conformance fixture pins only the plural, on a bare parameter with no
	// expression to discriminate its dimension.
	r["deg"] = Unit{Dim: r["rad"].Dim, Scale: math.Pi / 180, Exact: exactPi().Div(exactInteger(180))}
	r["degrees"] = r["deg"]
	// `degree` (SINGULAR) is a §4.8.1 long-form alias and Go alone was missing it,
	// so `units: "degree"` was a hard error in this binding and legal in the other
	// four -- it rejected the shared VALID fixture
	// tests/valid/data_loaders_ingest_and_select.esm. A missing table entry is a
	// FALSE REJECTION of a conforming file, which §4.8.1 says must be fixed by
	// extending the table.
	r["degree"] = r["deg"]

	// Solid angle — the steradian, sr = rad^2 (esm-spec §4.8.1). rad is the
	// dimAngle axis, so a solid angle is that axis SQUARED, not a ninth axis
	// (just as an area is m^2). Spherical-mesh cell areas (a patch of the unit
	// sphere: MPAS Voronoi cells, Girard triangles) declare units "sr".
	r["sr"] = r["rad"].Multiply(r["rad"])

	// Amount of substance, scaled ("μmol/(m^2*s)" — photosynthesis flux — is in
	// the valid corpus; μ normalizes to u, see unitspell.Normalize).
	r["kmol"] = Unit{Dim: r["mol"].Dim, Scale: 1e3, Exact: exactPow10(3)}
	r["mmol"] = Unit{Dim: r["mol"].Dim, Scale: 1e-3, Exact: exactPow10(-3)}
	r["umol"] = Unit{Dim: r["mol"].Dim, Scale: 1e-6, Exact: exactPow10(-6)}
	r["nmol"] = Unit{Dim: r["mol"].Dim, Scale: 1e-9, Exact: exactPow10(-9)}

	// Concentration-ish.
	r["M"] = r["mol"].Divide(liter) // molarity

	// ESM / atmospheric chemistry units.
	// mol/mol, ppm, ppb, ppt are dimensionless mixing ratios; the scale is the
	// multiplier relative to 1 (mol/mol). The "v" (by-volume) spellings are the
	// same quantity.
	r["ppm"] = Unit{Dim: Dimensionless, Scale: 1e-6, Exact: exactPow10(-6)}
	r["ppb"] = Unit{Dim: Dimensionless, Scale: 1e-9, Exact: exactPow10(-9)}
	r["ppt"] = Unit{Dim: Dimensionless, Scale: 1e-12, Exact: exactPow10(-12)}
	r["ppmv"] = r["ppm"]
	r["ppbv"] = r["ppb"]
	r["pptv"] = r["ppt"]
	// COUNT NOUNS. A count of discrete things carries no physical dimension, so
	// each is dimensionless with scale 1 — exactly the treatment "molec" has
	// always had here (so that "molec/cm^3" matches "1/cm^3"). They are REAL unit
	// names in the shared corpus (population density "individuals/km^2", traffic
	// density "vehicles/km^2", clinical activity "units/L"), and since an
	// unresolvable unit string is now a hard error (see UnitFindingUnparseable),
	// omitting them would falsely reject those files.
	r["molec"] = Unit{Dim: Dimensionless, Scale: 1}
	r["molecule"] = r["molec"]
	r["individuals"] = Unit{Dim: Dimensionless, Scale: 1}
	r["vehicles"] = Unit{Dim: Dimensionless, Scale: 1}
	r["units"] = Unit{Dim: Dimensionless, Scale: 1}
	r["count"] = Unit{Dim: Dimensionless, Scale: 1}

	// Dimensionless RATIOS with a scale.
	//
	// "%" is a real unit token in the corpus (cloud fraction, relative humidity,
	// soil moisture). It is not an identifier byte, so parseAtom recognises it as
	// a symbol of its own; "percent" is the spelled-out alias.
	r["%"] = Unit{Dim: Dimensionless, Scale: 0.01, Exact: exactPow10(-2)}
	r["percent"] = r["%"]
	// Practical salinity: dimensionless by definition (PSS-78 is a conductivity
	// ratio), scale 1 — the ocean corpus declares salinity in "psu".
	r["psu"] = Unit{Dim: Dimensionless, Scale: 1}

	// Dobson unit: 2.6867e16 molec/cm^2 → dimension is length^-2.
	//
	// The constant is 2.6867e20 m^-2, NOT the rounded 2.69e20 this used to
	// carry: Rust checks conversion factors against the physically correct value
	// and Go's conversion tolerance is 1e-9 relative, so the two bindings
	// disagreed — by 5e-3 relative — on the SAME file, one accepting a declared
	// factor the other rejected. The exact value is the cross-binding contract.
	r["Dobson"] = Unit{Dim: r["m"].Dim.Power(-2), Scale: 2.6867e20, Exact: exactDecimal("2.6867e20")} // 2.6867e16 * (1/cm^2 → 1/m^2 ×1e4)
	r["DU"] = r["Dobson"]

	return r
}

// ParseUnit parses a unit string into a Unit. Grammar:
//
//	unit     := term ( ('*'|'/')? term )*
//	term     := atom ( ('^'|'**') exponent )?
//	exponent := '-'? (integer | decimal) | '(' '-'? integer '/' '-'? integer ')'
//	atom     := '1' | symbol | '%' | '(' unit ')'
//
// TOKENS (esm-spec §4.8.2). A RUN is a maximal sequence of [A-Za-z0-9_]. A run
// of digits alone, optionally followed by '.' and a second digit-only run, is a
// NUMBER; every other run is ONE symbol, which must be a table key as a whole:
// "s1", "1s" and "kgm" are never split into a key and a remainder, and "1e3" is
// a symbol, not exponent notation. The only numeric atom is the literal "1"
// ("01" and "1.0" are scaling factors). Exponents take no '+' sign.
//
// EXPONENTS ARE RATIONAL. "1/s^0.5" (SDE noise intensity), "s^(-1/2)" and
// "m^(3/2)" are legitimate corpus units; an integer-only exponent grammar
// cannot express them and — under the hard-error severity for an unparseable
// unit — falsely rejects the files that carry them.
//
// '*' AND '/' ARE ONE PRECEDENCE LEVEL, applied strictly left to right:
// "J/mol*K" is (J/mol)*K, NOT J/(mol*K), and "a/b/c" is a/(b*c). Giving '*' a
// tighter binding silently negates the exponent of every factor after a '/'.
//
// Whitespace (space, tab, CR, LF) separates tokens and, between two terms,
// means MULTIPLICATION —
// the SI style "kg m^2 s^-2" and the corpus's "ppb^-1 s^-1" (== ppb^-1 *
// s^-1). An explicit '*' is equivalent. '**' is accepted as a synonym for '^'
// (the Python/pint spelling, e.g. "Pa*m**3").
//
// A unit string carries DIMENSIONS ONLY: there is no species-tag convention, so
// the "C" of "kg C/m^2" is the coulomb, not a carbon tag.
//
// The empty string, "1" and "dimensionless" are the dimensionless unit. Only
// the EMPTY string is the empty unit: a whitespace-only string has no tokens and
// does not resolve.
// Non-ASCII spellings (μg, °C, W/m², J/(kg·K), Ω) are normalized first — see
// unitspell.Normalize. Examples that must parse:
//
//	"m", "m/s", "m/s^2", "kg*m^2/s^3", "cm^3/molec/s", "mol/mol", "1/s",
//	"Pa", "J/(mol*K)", "Pa*m**3", "ppb^-1 s^-1", "μg/m^3", "°C", "1/s^0.5",
//	"s^(-1/2)", "W/m²", "J/(kg·K)", "%", "".
func ParseUnit(s string) (Unit, error) {
	if s == "" {
		return Unit{Scale: 1}, nil
	}
	src := unitspell.Normalize(s)
	p := &unitParser{src: src}
	u, err := p.parseUnit()
	if err != nil {
		return Unit{}, fmt.Errorf("parse %q: %w", s, err)
	}
	if p.pos != len(p.src) {
		return Unit{}, fmt.Errorf("parse %q: unexpected %q at position %d", s, src[p.pos:], p.pos)
	}
	u.Symbol = s
	return u, nil
}

type unitParser struct {
	src string
	pos int
}

func (p *unitParser) skipSpace() {
	for p.pos < len(p.src) && unitspell.IsSpace(p.src[p.pos]) {
		p.pos++
	}
}

func (p *unitParser) peek() byte {
	p.skipSpace()
	if p.pos >= len(p.src) {
		return 0
	}
	return p.src[p.pos]
}

func (p *unitParser) parseUnit() (Unit, error) {
	u, err := p.parseTerm()
	if err != nil {
		return Unit{}, err
	}
	for {
		c := p.peek()
		switch {
		case c == '*' || c == '/':
			p.pos++
			next, err := p.parseTerm()
			if err != nil {
				return Unit{}, err
			}
			if c == '*' {
				u, err = u.MultiplyChecked(next)
			} else {
				u, err = u.DivideChecked(next)
			}
			if err != nil {
				return Unit{}, err
			}
		case startsAtom(c):
			// Juxtaposition is multiplication: "kg m^2 s^-2". peek() has
			// already skipped the separating whitespace, and the scanner is
			// greedy over identifier bytes, so "ms" remains ONE symbol
			// (millisecond) rather than m*s — juxtaposition can only arise
			// across a real token boundary.
			next, err := p.parseTerm()
			if err != nil {
				return Unit{}, err
			}
			if u, err = u.MultiplyChecked(next); err != nil {
				return Unit{}, err
			}
		default:
			return u, nil
		}
	}
}

// startsAtom reports whether c can begin an atom (identifier, number, percent,
// or a parenthesized sub-unit) — the lookahead that drives implicit
// multiplication.
func startsAtom(c byte) bool {
	return isIdentByte(c) || c == '(' || c == '%'
}

func isDigitByte(c byte) bool { return c >= '0' && c <= '9' }

// isIdentByte reports the §4.8.2 identifier characters; a RUN of them is one
// token.
func isIdentByte(c byte) bool {
	return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || isDigitByte(c) || c == '_'
}

func allDigits(s string) bool {
	for i := 0; i < len(s); i++ {
		if !isDigitByte(s[i]) {
			return false
		}
	}
	return true
}

// scanRun scans one RUN token at p.pos and reports whether it is a NUMBER
// (digits, optionally '.' and more digits) or a symbol.
func (p *unitParser) scanRun() (string, bool) {
	start := p.pos
	for p.pos < len(p.src) && isIdentByte(p.src[p.pos]) {
		p.pos++
	}
	run := p.src[start:p.pos]
	if !allDigits(run) {
		return run, false
	}
	if p.pos+1 < len(p.src) && p.src[p.pos] == '.' && isDigitByte(p.src[p.pos+1]) {
		p.pos++
		frac := p.pos
		for p.pos < len(p.src) && isIdentByte(p.src[p.pos]) {
			p.pos++
		}
		return p.src[start:p.pos], allDigits(p.src[frac:p.pos])
	}
	return run, true
}

func (p *unitParser) parseTerm() (Unit, error) {
	u, err := p.parseAtom()
	if err != nil {
		return Unit{}, err
	}
	// Exponent: '^' or the Python/pint spelling '**'. peek() skips whitespace,
	// so the '**' bytes must be checked against the un-skipped position.
	switch {
	case p.peek() == '^':
		p.pos++
	case p.peek() == '*' && p.pos+1 < len(p.src) && p.src[p.pos+1] == '*':
		p.pos += 2
	default:
		return u, nil
	}
	exp, err := p.parseExponent()
	if err != nil {
		return Unit{}, err
	}
	return u.PowerRatChecked(exp)
}

func (p *unitParser) parseAtom() (Unit, error) {
	p.skipSpace()
	if p.pos >= len(p.src) {
		return Unit{}, fmt.Errorf("unexpected end of input")
	}
	c := p.src[p.pos]
	if c == '(' {
		p.pos++
		u, err := p.parseUnit()
		if err != nil {
			return Unit{}, err
		}
		if p.peek() != ')' {
			return Unit{}, fmt.Errorf("missing ')'")
		}
		p.pos++
		return u, nil
	}
	// "%" is a unit symbol, not an identifier byte, so it is scanned on its own.
	if c == '%' {
		p.pos++
		return unitRegistry["%"], nil
	}
	if !isIdentByte(c) {
		return Unit{}, fmt.Errorf("unexpected %q at position %d", c, p.pos)
	}
	sym, isNumber := p.scanRun()
	// A numeric atom is admissible ONLY when it is the LITERAL `1` -- the
	// leading `1` of `1/s`. Any other number (`1000`, `0.5`, and also `01` and
	// `1.0`) is a SCALING FACTOR, and a unit string denotes a UNIT, not a
	// quantity. This is not pedantry: `(m/s)^-1/3` -- an author reaching for a
	// rational exponent -- parses under this grammar as `((m/s)^-1)/3`, and the
	// five bindings gave it three different meanings (magnitude dropped,
	// magnitude retained, whole string rejected). Rejecting the scaling factor
	// makes `^(-1/3)` the only spelling of that unit, so the same string cannot
	// silently mean two things.
	if isNumber {
		if sym != "1" {
			return Unit{}, fmt.Errorf("a number other than 1 is a scaling factor, not a unit (esm-spec 4.8.2); a rational exponent is spelled ^(p/q)")
		}
		return Unit{Scale: 1}, nil
	}
	if sym == "dimensionless" {
		return Unit{Scale: 1}, nil
	}
	u, ok := unitRegistry[sym]
	if !ok {
		return Unit{}, fmt.Errorf("unknown unit %q", sym)
	}
	return u, nil
}

// parseExponent parses a RATIONAL exponent:
//
//	exponent := '-'? (integer | decimal) | '(' '-'? integer '/' '-'? integer ')'
//
// e.g. "2", "-1", "0.5", "(1/2)", "(-1/2)". The decimal form is converted
// EXACTLY (0.5 → 1/2, 1.25 → 5/4), never through a float, so two spellings of
// the same exponent compare equal. There is no '+' sign, no exponent notation,
// and a parenthesised exponent is always a ratio of integers.
func (p *unitParser) parseExponent() (Rat, error) {
	p.skipSpace()
	if p.pos < len(p.src) && p.src[p.pos] == '(' {
		p.pos++
		num, err := p.parseSignedNumber(true)
		if err != nil {
			return Rat{}, err
		}
		if p.peek() != '/' {
			return Rat{}, fmt.Errorf("a rational exponent is spelled ^(p/q) with integers p and q")
		}
		p.pos++
		den, err := p.parseSignedNumber(true)
		if err != nil {
			return Rat{}, err
		}
		if den.IsZero() {
			return Rat{}, fmt.Errorf("zero denominator in exponent")
		}
		if p.peek() != ')' {
			return Rat{}, fmt.Errorf("missing ')' closing exponent at position %d", p.pos)
		}
		p.pos++
		// Both sides are rationals; the quotient is num * den^-1.
		d := den.fix()
		return num.Mul(Rat{Num: d.Den, Den: d.Num}), nil
	}
	return p.parseSignedNumber(false)
}

// parseSignedNumber scans an optional '-' and a NUMBER token (an integer only,
// when integerOnly) and returns it as an exact rational. Whitespace may follow
// the sign.
func (p *unitParser) parseSignedNumber(integerOnly bool) (Rat, error) {
	neg := false
	if p.peek() == '-' {
		neg = true
		p.pos++
	}
	start := p.skipThenPos()
	if start >= len(p.src) || !isDigitByte(p.src[start]) {
		return Rat{}, fmt.Errorf("expected a numeric exponent at position %d", start)
	}
	lit, isNumber := p.scanRun()
	if !isNumber || (integerOnly && strings.Contains(lit, ".")) {
		return Rat{}, fmt.Errorf("malformed exponent %q at position %d", lit, start)
	}
	if neg {
		lit = "-" + lit
	}
	return ratFromDecimalLiteral(lit)
}

// skipThenPos skips whitespace and returns the new position.
func (p *unitParser) skipThenPos() int {
	p.skipSpace()
	return p.pos
}

// ratFromFloat converts a literal exponent VALUE from the AST (where a number
// arrives as a float64) into an exact rational. Whole numbers and the short
// decimals that actually occur (0.5, 1.5, 0.25, 0.3333…) round-trip through the
// shortest decimal representation, which is exactly what strconv.FormatFloat
// with 'f'/-1 produces.
func ratFromFloat(v float64) (Rat, error) {
	if math.IsNaN(v) || math.IsInf(v, 0) {
		return Rat{}, fmt.Errorf("exponent is not finite")
	}
	if v == math.Trunc(v) && math.Abs(v) < 1e9 {
		return ratInt(int(v)), nil
	}
	return ratFromDecimalLiteral(strconv.FormatFloat(v, 'f', -1, 64))
}

// ratFromDecimalLiteral converts a signed decimal literal ("-1", "0.5",
// "1.25") to an exact rational: the digits are read as an integer over the
// corresponding power of ten. No float is involved, so "0.5", ".5" and "(1/2)"
// all yield exactly 1/2.
func ratFromDecimalLiteral(lit string) (Rat, error) {
	neg := false
	switch {
	case strings.HasPrefix(lit, "-"):
		neg, lit = true, lit[1:]
	case strings.HasPrefix(lit, "+"):
		lit = lit[1:]
	}
	intPart, fracPart, _ := strings.Cut(lit, ".")
	if intPart == "" {
		intPart = "0"
	}
	// An exponent with more than 9 fractional digits cannot be represented as an
	// int32 fraction; nothing in the corpus needs one, and a silent overflow
	// would corrupt the dimension.
	if len(fracPart) > 9 || len(intPart) > 9 {
		return Rat{}, fmt.Errorf("exponent %q has too many digits to represent exactly", lit)
	}
	digits := intPart + fracPart
	n, err := strconv.ParseInt(digits, 10, 64)
	if err != nil {
		return Rat{}, fmt.Errorf("invalid exponent %q", lit)
	}
	den := int64(1)
	for i := 0; i < len(fracPart); i++ {
		den *= 10
	}
	if neg {
		n = -n
	}
	r, ok := newRatChecked(n, den)
	if !ok {
		return Rat{}, fmt.Errorf("exponent %q does not reduce to an int32 fraction", lit)
	}
	return r, nil
}

// Unit-finding codes. A unit finding is either a DEFECT IN THE FILE — which
// invalidates the document — or a limit of the ANALYSIS, which does not. The
// classification is decided at the point the finding is raised (never recovered
// later from the prose) and carried on UnitWarning.Code; ValidateStructuralWithCodes
// promotes the defect-bearing codes to `unit_inconsistency` structural errors.
//
// The split is the cross-binding policy and mirrors TypeScript's units.ts:
//
//   - UnitFindingDimensionalMismatch — a PROVABLE inconsistency: adding metres
//     to kilograms, log() of a dimensional quantity, an equation whose sides
//     have different dimensions. The file is wrong. → HARD ERROR.
//   - UnitFindingUnparseable — a declared unit string that does not denote a
//     real unit ("not_a_unit"). The file is wrong. → HARD ERROR.
//   - UnitFindingAnalysis — the checker cannot DETERMINE a dimension: a
//     symbolic (non-literal) exponent, an operator with no dimensional rule
//     (an open rewrite-target op), a malformed arity. That is a statement
//     about the checker, not a defect in the file. → WARNING.
//   - UnitFindingDimensionlessLiteral — the esm-spec §4.8.6 warning stage: a
//     site that fails only when nonzero bare literals are dimensionless. Never
//     promoted. → WARNING.
//
// An unknown VARIABLE is likewise never a mismatch (it propagates as "unknown"
// and suppresses the check); it is separately a hard `undefined_variable` error,
// so the units layer does not double-report it.
const (
	UnitFindingDimensionalMismatch = "dimensional_mismatch"
	UnitFindingUnparseable         = "unparseable_unit"
	UnitFindingAnalysis            = "analysis"
	// UnitFindingDimensionlessLiteral — a check site the CURRENT neutral-literal
	// rule passes or skips fails once a nonzero bare numeric literal is read as
	// dimensionless at scale 1 (esm-spec §4.8.6). → WARNING at this stage; it
	// becomes an error in a future version of EarthSciAST.
	UnitFindingDimensionlessLiteral = "units_dimensionless_literal_mismatch"
)

// dimError is a propagation failure that carries its classification.
type dimError struct {
	code string
	msg  string
}

func (e *dimError) Error() string { return e.msg }

// mismatchErrf builds a PROVABLE dimensional inconsistency (promotable).
func mismatchErrf(format string, a ...any) error {
	return &dimError{code: UnitFindingDimensionalMismatch, msg: fmt.Sprintf(format, a...)}
}

// analysisErrf builds an "I cannot determine this" finding (stays a warning).
func analysisErrf(format string, a ...any) error {
	return &dimError{code: UnitFindingAnalysis, msg: fmt.Sprintf(format, a...)}
}

// exponentOverflowErr is the finding for a unit exponent that leaves the int32
// range: the dimension is undeterminable, never silently dimensionless.
func exponentOverflowErr(op string) error {
	return analysisErrf("'%s': %v", op, errExponentOverflow)
}

// findingCode recovers the classification of a propagation error. An error from
// anywhere else is treated conservatively as an analysis limit.
func findingCode(err error) string {
	var de *dimError
	if errors.As(err, &de) {
		return de.code
	}
	return UnitFindingAnalysis
}

// PropagateDimension walks an Expression AST and returns the resulting Unit.
// It mirrors the Julia reference implementation (get_expression_dimensions):
//
//   - numeric literals → indeterminate (nil, nil), except where their meaning is
//     determined: neutral in "+"/"-", and read by value as an exponent
//   - variable names → looked up in env; unknown variables return nil, nil
//     (dimensional analysis is best-effort when unit annotations are missing)
//   - "+", "-" require all operands to share a dimension
//   - "*" multiplies dimensions, "/" divides
//   - "^" requires a dimensionless constant exponent (which may be RATIONAL)
//   - CIRCULAR functions (sin/cos/tan) take an ANGLE or a dimensionless number
//     and return dimensionless; INVERSE circular functions (asin/acos/atan,
//     atan2) take dimensionless arguments and RETURN AN ANGLE (rad)
//   - the remaining transcendentals (exp/log/ln/log10, the hyperbolics) require
//     a dimensionless argument and return dimensionless; sqrt halves the
//     operand's dimension
//   - "D" (derivative) divides by the wrt variable's unit (default "t")
//
// A non-nil error signals a dimensional inconsistency discovered during
// propagation. The caller decides whether to turn that into a UnitWarning.
func PropagateDimension(expr Expression, env map[string]Unit) (*Unit, error) {
	return propagateDimension(expr, env)
}

// unitTyper is the dimension propagator, parameterized by its LITERAL RULE.
//
// The zero value is the current rule (esm-spec §4.8.3/§4.8.4): a bare numeric
// literal, and a `const` without `units`, is undeterminable (neutral). With
// dimensionlessLiterals set it is the dimensionless-literal rule of esm-spec
// §4.8.6: such a literal whose value is NONZERO is dimensionless at scale 1,
// while zero stays neutral. Nothing else differs between the two rules. Only
// the §4.8.6 warning pass (dimensionlessLiteralFindings) sets the switch.
type unitTyper struct {
	dimensionlessLiterals bool
	// defs: the raw registry entries references resolve against when typing a
	// reference-preserving expression (esm-spec §9.6.12 "Units"); nil
	// otherwise, when a reference is undeterminable. defFindings receives the
	// `definition_unit_mismatch` findings (units_definitions.go).
	defs        map[string]any
	defFindings *[]defUnitFinding
}

// propagateDimension types expr under the current (neutral-literal) rule.
func propagateDimension(expr Expression, env map[string]Unit) (*Unit, error) {
	return unitTyper{}.propagate(expr, env)
}

// literalUnit is the unit of a bare numeric literal (or a unit-less `const`)
// of value v: undeterminable under the current rule; under the §4.8.6 rule,
// dimensionless at scale 1 unless v is zero, which stays neutral.
func (ut unitTyper) literalUnit(v float64) *Unit {
	if !ut.dimensionlessLiterals || v == 0 {
		return nil
	}
	return &Unit{Scale: 1}
}

// propagate is the recursive dimension propagator implementing the
// PropagateDimension contract. Operators with no modeled dimensional rule —
// including open-tier rewrite-target user ops, which carry no privileged
// semantics here — fall through to the final unknown-op arm and return an indeterminate (nil) dimension: their dimension
// is undeterminable until a discretization rewrite lowers them (esm-spec §4.2 /
// §9.6.8), so the units layer reports nothing.
//
// The array operators carry a unit here (esm-spec §4.8.3): index, reshape and
// transpose have their source array's; concat's operands and makearray's
// region values agree like the operands of `+`; a broadcast has the unit of its
// fn applied to its operands; an faq's unit is decided by its ⊕. The
// evaluation path (the angle rewrite, normalizeAngleArguments) reads the same
// function, so checker and evaluator agree on every array element's unit.
func (ut unitTyper) propagate(expr Expression, env map[string]Unit) (*Unit, error) {
	switch e := expr.(type) {
	case nil:
		return nil, nil
	case float64, int, int32, int64, float32:
		// A BARE NUMERIC LITERAL has an INDETERMINATE dimension, not a
		// dimensionless one. Nothing in the AST says whether `273.15` is a pure
		// number or a temperature offset, whether `0.0224` is a molar volume, or
		// whether `1.23` is a ppb→µg/m³ conversion factor. The valid corpus is
		// full of these implicit-unit constants, and calling them dimensionless
		// manufactures a mismatch on every line that uses one.
		//
		// This matters BECAUSE dimensional findings are now hard errors: a
		// checker that fails the build must not fabricate a dimension it cannot
		// know. It costs nothing on the invalid corpus, where every pinned
		// inconsistency is stated between DECLARED quantities (`length + mass`,
		// `ln(mass)`, `m^kg`). Literals still behave correctly where their
		// meaning IS determined: additively they are neutral and adopt their
		// sibling's dimension (`T - 273.15` → K), and an exponent is read by
		// VALUE (`x^2`). A sum of nothing but literals (`1 + 2`) stays
		// indeterminate.
		//
		// Under the esm-spec §4.8.6 dimensionless-literal rule (a warning-only
		// rule at this stage) a nonzero literal is a pure number instead.
		v, _ := toFloat64Strict(e)
		return ut.literalUnit(v), nil
	case string:
		if u, ok := env[e]; ok {
			cp := u
			return &cp, nil
		}
		// The implicit independent variable, when the component does not
		// declare it, has the time dimension in seconds (esm-spec §4.9.1), as
		// in the other bindings. A derivative taken with respect to it stays
		// undeterminable: the `D` rule reads the env, not this fallback.
		if e == DefaultIndepVar {
			return &Unit{Dim: Dimension{dimTime: ratInt(1)}, Scale: 1}, nil
		}
		// Unknown variable ⇒ UNKNOWN dimension, not dimensionless. It is
		// separately a hard `undefined_variable` error, so the units layer does
		// not double-report it.
		return nil, nil
	case ExprNode:
		return ut.propagateNode(e, env)
	case *ExprNode:
		return ut.propagateNode(*e, env)
	default:
		return nil, nil
	}
}

func (ut unitTyper) propagateNode(node ExprNode, env map[string]Unit) (*Unit, error) {
	switch node.Op {
	case "+", "-":
		// Every operand whose dimension is known must agree, and the result is
		// that unit; an indeterminate operand is skipped, never compared
		// (esm-spec §4.8.3). So `x + 0.5*y` has the unit of x, a unary `+` or
		// `-` carries its operand's unit, and with no known operand at all
		// (`1 + 2`, `+(2)`) the result is indeterminate, never dimensionless
		// (§4.8.4).
		//
		// A bare literal in ADDITIVE position is therefore dimensionally
		// NEUTRAL: it adopts the dimension of what it is added to. That is how
		// models are actually written — `T - 273.15`, `1 - phi`,
		// `biomass + 0.5` — with the literal silently carrying its sibling's
		// unit. It costs no coverage: a genuine inconsistency (`length + mass`)
		// is between two DECLARED quantities and is still caught.
		return ut.agreeingUnit(node.Op, node.Args, env)

	case "*":
		// A single indeterminate factor makes the whole product indeterminate.
		// Skipping the unknown factor instead (as this did) silently asserts it
		// is dimensionless, which is exactly wrong for the implicit-unit
		// constants the corpus multiplies by: `conc_ppb * 1.23` is a ppb→µg/m³
		// conversion, and reporting its dimension as "dimensionless" manufactures
		// a mismatch against the declared µg/m³.
		//
		// Every factor is still walked after an indeterminate one: it says
		// nothing about the others, and a provable inconsistency inside a later
		// factor (`1000 * exp(T)`) is an error whatever the product's unit.
		result := &Unit{Scale: 1}
		for _, arg := range node.Args {
			u, err := ut.propagate(arg, env)
			if err != nil {
				return nil, err
			}
			if result == nil || u == nil {
				result = nil
				continue
			}
			product, err := result.MultiplyChecked(*u)
			if err != nil {
				return nil, exponentOverflowErr(node.Op)
			}
			result = &product
		}
		return result, nil

	case "/":
		if len(node.Args) != 2 {
			return nil, analysisErrf("'/' requires exactly 2 arguments, got %d", len(node.Args))
		}
		num, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		den, err := ut.propagate(node.Args[1], env)
		if err != nil {
			return nil, err
		}
		if num == nil || den == nil {
			return nil, nil
		}
		r, err := num.DivideChecked(*den)
		if err != nil {
			return nil, exponentOverflowErr(node.Op)
		}
		return &r, nil

	case "^", "**", "pow":
		if len(node.Args) != 2 {
			return nil, analysisErrf("'%s' requires exactly 2 arguments, got %d", node.Op, len(node.Args))
		}
		base, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		expDim, err := ut.propagate(node.Args[1], env)
		if err != nil {
			return nil, err
		}
		if expDim != nil && !expDim.Dim.IsDimensionless() {
			return nil, mismatchErrf("exponent in '%s' must be dimensionless, got %s", node.Op, expDim.Dim)
		}
		if base == nil {
			return nil, nil
		}
		expVal, ok := toFloat64(node.Args[1])
		if !ok {
			// A CONSTANT-EXPRESSION exponent (`3/2`, `-(1)`, a `const` in "1")
			// is read by value: it folds to an exact rational and is used
			// exactly as a literal exponent of that value (esm-spec §4.8.3).
			if exp, folded := constantExponentValue(node.Args[1]); folded {
				r, err := base.PowerRatChecked(exp)
				if err != nil {
					return nil, exponentOverflowErr(node.Op)
				}
				return &r, nil
			}
			// SYMBOLIC exponent (`x^alpha`, alpha a parameter): the result's
			// dimension depends on alpha's runtime VALUE, so it is genuinely
			// undeterminable. Assuming the base's dimension (as this did) is a
			// fabrication — for `k2 * x^alpha * z^beta` it manufactured a clean
			// `1/s` and then reported a mismatch against the true LHS, rejecting
			// the valid tests/valid/expr_graphs_variable_deps.esm.
			return nil, nil
		}
		// A FRACTIONAL literal exponent is fine: dimension exponents are
		// rational, so `p^0.5` is p's dimension halved.
		exp, err := ratFromFloat(expVal)
		if err != nil {
			return nil, analysisErrf("exponent %v in '%s' is not a representable rational: %v", expVal, node.Op, err)
		}
		r, err := base.PowerRatChecked(exp)
		if err != nil {
			return nil, exponentOverflowErr(node.Op)
		}
		return &r, nil

	case "faq":
		// The expressions an faq evaluates are checked like any other (esm-spec
		// §4.8.3, EarthSciAST#414): its `filter`, a boolean whose value never
		// enters the result, and its `expr` body. Both are ALWAYS walked, so a
		// mismatch in either is reported whatever the ⊕ is. The node's own unit
		// is then decided by its ⊕ (faqUnit).
		// Any operands are walked too.
		//
		// A loop symbol hides a variable of the same name (§4.3) and has no
		// declared unit.
		env = withoutLoopSymbols(env, node)
		if node.Filter != nil {
			if _, err := ut.propagate(node.Filter, env); err != nil {
				return nil, err
			}
		}
		var body *Unit
		if node.Expr != nil {
			var err error
			if body, err = ut.propagate(node.Expr, env); err != nil {
				return nil, err
			}
		}
		if err := ut.walkOperands(node.Args, env); err != nil {
			return nil, err
		}
		if node.Expr == nil {
			return nil, nil
		}
		return faqUnit(node, body), nil

	case "index", "reshape", "transpose":
		// The unit of the source array (args[0]). An index's subscripts and a
		// reshape's shape operands are positions, not part of the unit, but are
		// still walked, so a mismatch inside one (`index(lat, a[m] + b[kg])`)
		// is reported. With no source the unit is undeterminable, never
		// dimensionless.
		if len(node.Args) == 0 {
			return nil, nil
		}
		src, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		if err := ut.walkOperands(node.Args[1:], env); err != nil {
			return nil, err
		}
		return src, nil

	case "concat":
		// concat's operands behave like those of an n-ary `+`: every
		// determinable operand must agree in dimension and scale, an
		// undeterminable one is skipped, and the result is the shared unit
		// (undeterminable when none is known).
		return ut.agreeingUnit(node.Op, node.Args, env)

	case "makearray":
		// The region values behave like the operands of `+`. A bare-literal
		// region is skipped and takes the other regions' unit; no determinable
		// value (or no values at all) is undeterminable. Any operands are
		// walked first.
		if err := ut.walkOperands(node.Args, env); err != nil {
			return nil, err
		}
		var first *Unit
		for _, v := range node.Values {
			u, err := ut.propagate(v, env)
			if err != nil {
				return nil, err
			}
			if u == nil {
				continue
			}
			if first == nil {
				first = u
				continue
			}
			if !first.Dim.Equal(u.Dim) || !first.Exact.Equal(u.Exact) {
				return nil, mismatchErrf("'makearray' regions must share units: %s at scale %s vs %s at scale %s",
					first.Dim, first.Exact, u.Dim, u.Exact)
			}
		}
		return first, nil

	case "broadcast":
		// broadcast(fn=F, args) is {op: F, args} applied element-wise, so it has
		// that node's unit under the ordinary rules. A missing fn is a structural
		// error elsewhere; its unit is undeterminable, but its operands are
		// still walked.
		if node.Fn == nil {
			return nil, ut.walkOperands(node.Args, env)
		}
		return ut.propagateNode(ExprNode{Op: *node.Fn, Args: node.Args}, env)

	case "sqrt":
		if len(node.Args) != 1 {
			return nil, analysisErrf("sqrt requires 1 argument, got %d", len(node.Args))
		}
		base, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		if base == nil {
			return nil, nil
		}
		// sqrt HALVES every exponent — it is not a transcendental and does not
		// require a dimensionless argument. With RATIONAL exponents that is always
		// defined: sqrt(m^2/s^2) is m/s (the ordinary spelling of a wave speed or
		// an RMS) and sqrt(m^3) is m^(3/2). The old "non-square dimension"
		// rejection was an artifact of the integer exponent vector.
		r, err := base.PowerRatChecked(newRat(1, 2))
		if err != nil {
			return nil, exponentOverflowErr(node.Op)
		}
		r.Scale = math.Sqrt(base.Scale)
		return &r, nil

	case "sin", "cos", "tan":
		// CIRCULAR functions take an ANGLE. With `rad` carried as a base axis, the
		// argument is legitimately dimensioned — `sin(theta)` with theta declared
		// "rad" (or "deg") — so the rule is: an angle OR a dimensionless number.
		// `sin(kg)` is still rejected.
		if len(node.Args) != 1 {
			return nil, analysisErrf("'%s' requires 1 argument, got %d", node.Op, len(node.Args))
		}
		arg, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		// Three outcomes, and the middle one is the point of issue #409. An ANGLE
		// is admissible WHATEVER its scale, because `deg` -> `rad` is exact and has
		// no second reading: the flatten pass converts it before anything evaluates
		// it. A PURE NUMBER is admissible. Dimensionless at a scale OTHER than 1
		// (`percent`) is REFUSED, for the same reason `log(x [ppm])` is.
		if arg != nil {
			switch {
			case isAngleDim(arg.Dim):
				// Converted, not refused.
			case isPureNumber(arg):
			case arg.Dim.IsDimensionless():
				return nil, scaledDimensionlessErr(node.Op, arg)
			default:
				return nil, mismatchErrf("argument of '%s' must be an angle or dimensionless, got %s", node.Op, arg.Dim)
			}
		}
		return &Unit{Scale: 1}, nil

	case "asin", "acos", "atan":
		// INVERSE CIRCULAR functions RETURN AN ANGLE. Asserting a dimensionless
		// result while `rad` is a base axis makes every `theta: "rad"` computed by
		// `acos(...)` a guaranteed mismatch — which is exactly what the shipped
		// stdlib does (lib/solar.esm's solar zenith angle).
		if len(node.Args) != 1 {
			return nil, analysisErrf("'%s' requires 1 argument, got %d", node.Op, len(node.Args))
		}
		arg, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		if arg, err = pureNumberArgument(node.Op, arg); err != nil {
			return nil, err
		}
		if arg != nil && !arg.Dim.IsDimensionless() {
			return nil, mismatchErrf("argument of '%s' must be dimensionless, got %s", node.Op, arg.Dim)
		}
		// A dimensionless RATIO is a PURE NUMBER, not a `percent` whose reading is
		// unstated (issue #409).
		if arg != nil && !isPureNumber(arg) {
			return nil, scaledDimensionlessErr(node.Op, arg)
		}
		return &Unit{Dim: radDim(), Scale: 1}, nil

	case "atan2":
		// atan2(y, x) RETURNS AN ANGLE. Its two arguments are a ratio, so they need
		// only share a dimension — any dimension.
		if len(node.Args) != 2 {
			return nil, analysisErrf("'atan2' requires 2 arguments, got %d", len(node.Args))
		}
		y, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		x, err := ut.propagate(node.Args[1], env)
		if err != nil {
			return nil, err
		}
		if x != nil && y != nil && !x.Dim.Equal(y.Dim) {
			return nil, mismatchErrf("atan2 arguments must share a dimension: %s vs %s", y.Dim, x.Dim)
		}
		if x != nil && y != nil && !x.Exact.Equal(y.Exact) {
			return nil, mismatchErrf("atan2 arguments must share a scale: %s vs %s", y.Exact, x.Exact)
		}
		return &Unit{Dim: radDim(), Scale: 1}, nil

	case "sinh", "cosh", "tanh", "asinh", "acosh", "atanh",
		"gamma", "loggamma", "erf", "erfc",
		"exp", "log", "log10", "ln":
		// The remaining transcendentals: a dimensionless argument, a dimensionless
		// result. (A hyperbolic argument is a pure number, not an angle.)
		if len(node.Args) != 1 {
			return nil, analysisErrf("'%s' requires 1 argument, got %d", node.Op, len(node.Args))
		}
		arg, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		if arg, err = pureNumberArgument(node.Op, arg); err != nil {
			return nil, err
		}
		if arg != nil && !arg.Dim.IsDimensionless() {
			return nil, mismatchErrf("argument of '%s' must be dimensionless, got %s", node.Op, arg.Dim)
		}
		// "Dimensionless" means dimensionless AT SCALE 1 (issue #409): `ppm` and
		// `percent` pass every dimension-only test, and the two readings of
		// `log(x [ppm])` differ by ln(1e-6).
		if arg != nil && !isPureNumber(arg) {
			return nil, scaledDimensionlessErr(node.Op, arg)
		}
		return &Unit{Scale: 1}, nil

	case "abs", OpIC:
		// `ic(x)` names x's initial value, so it carries x's unit, dimension
		// and scale (esm-spec §4.8.3).
		if len(node.Args) != 1 {
			return nil, analysisErrf("'%s' requires 1 argument, got %d", node.Op, len(node.Args))
		}
		return ut.propagate(node.Args[0], env)

	case "sign":
		// The result is a dimensionless -1/0/+1 whatever the argument's unit;
		// the argument is still walked so a finding inside it is reported
		// (esm-spec §4.8.3).
		if len(node.Args) != 1 {
			return nil, analysisErrf("'%s' requires 1 argument, got %d", node.Op, len(node.Args))
		}
		if _, err := ut.propagate(node.Args[0], env); err != nil {
			return nil, err
		}
		return &Unit{Scale: 1}, nil

	case OpDerivative:
		// A REWRITE-TARGET `D` may carry trailing auxiliary boundary operands
		// after Args[0] (esm-spec §4.2 "Arity of `D`"); the dimensional rule
		// reads Args[0] alone and must not report them as an arity defect. The
		// structural time derivative stays strictly unary.
		if len(node.Args) < 1 {
			return nil, analysisErrf("'D' requires at least 1 argument, got %d", len(node.Args))
		}
		if !isRewriteTargetDerivative(node) && len(node.Args) != 1 {
			return nil, analysisErrf("'D' requires 1 argument, got %d", len(node.Args))
		}
		varDim, err := ut.propagate(node.Args[0], env)
		if err != nil {
			return nil, err
		}
		if varDim == nil {
			return nil, nil
		}
		wrtUnit, ok := env[derivativeWrt(node)]
		if !ok {
			// An UNDECLARED independent variable has an unknown dimension, so the
			// derivative's dimension is unknown too. Defaulting to seconds here
			// was a false-positive factory: in a nondimensionalized model (state
			// and RHS both declared "1", `t` undeclared) it manufactured `1/s` on
			// the left against `1` on the right and reported a mismatch in a
			// perfectly valid file — 8 of them in tests/valid.
			//
			// Coverage is not lost: the equation-level rule
			// (derivativeTimeMismatch, applied in ValidateEquationDimensions)
			// still rejects a derivative equation that NO choice of time unit
			// could reconcile, which is what the invalid corpus actually pins.
			return nil, nil
		}
		r, err := varDim.DivideChecked(wrtUnit)
		if err != nil {
			return nil, exponentOverflowErr(node.Op)
		}
		return &r, nil

	case ">", "<", ">=", "<=", "==", "!=":
		// A comparison's known operands must share dimension and scale; an
		// indeterminate operand is skipped, as in `+` (`x > 0` compares nothing
		// that can disagree). The result is a dimensionless boolean whatever the
		// operands are, including when none is known (esm-spec §4.8.3).
		if _, err := ut.agreeingUnit(node.Op, node.Args, env); err != nil {
			return nil, err
		}
		return &Unit{Scale: 1}, nil

	case "and", "or", "not":
		// A boolean connective's result is a dimensionless boolean. Its operands
		// carry no unit requirement of their own, but they are walked so a
		// mismatch inside one (`not(x [m] > z [kg])`) is reported (esm-spec
		// §4.8.3).
		for _, arg := range node.Args {
			if _, err := ut.propagate(arg, env); err != nil {
				return nil, err
			}
		}
		return &Unit{Scale: 1}, nil

	case "ifelse":
		// ifelse(cond, a, b): the two branches follow the `+` rule (esm-spec
		// §4.8.3). Known branches must share dimension and scale, an
		// indeterminate branch is skipped (`ifelse(c > 0, x, 0.5*y)` has the unit
		// of x, whichever branch is the known one), and with no known branch the
		// result is indeterminate. The condition is walked so a mismatch inside it
		// is reported, but its own unit neither enters the result nor has to be
		// dimensionless.
		if len(node.Args) != 3 {
			return nil, analysisErrf("'ifelse' requires 3 arguments, got %d", len(node.Args))
		}
		if _, err := ut.propagate(node.Args[0], env); err != nil {
			return nil, err
		}
		var known []*Unit
		for _, arg := range node.Args[1:] {
			u, err := ut.propagate(arg, env)
			if err != nil {
				return nil, err
			}
			if u != nil {
				known = append(known, u)
			}
		}
		// An angle branch meeting a pure-number branch (esm-spec §4.8.3).
		anglesMeetNumbers(known)
		var first *Unit
		for _, u := range known {
			if first == nil {
				first = u
				continue
			}
			if !first.Dim.Equal(u.Dim) {
				return nil, mismatchErrf("ifelse branches must share a dimension: %s vs %s", first.Dim, u.Dim)
			}
			if !first.Exact.Equal(u.Exact) {
				return nil, mismatchErrf("ifelse branches must share a scale: %s at scale %s vs scale %s",
					first.Dim, first.Exact, u.Exact)
			}
		}
		return first, nil
	case "const":
		// A `const` that DECLARES its units has that unit (esm-spec §4.8.5);
		// without `units` it is undeterminable, like a bare literal. An
		// unresolvable string is reported at the containing expression field, not
		// here. Under the §4.8.6 rule a unit-less numeric `const` is typed as a
		// bare literal of its value.
		if node.Units == nil {
			if v, ok := toFloat64Strict(node.Value); ok {
				return ut.literalUnit(v), nil
			}
			return nil, nil
		}
		u, err := ParseUnit(*node.Units)
		if err != nil {
			return nil, nil
		}
		return &u, nil

	case "min", "max":
		// The `+` rule: known operands agree, unknown ones are skipped.
		return ut.agreeingUnit(node.Op, node.Args, env)

	// esm 2.4.0 (esm-spec §4.2): the fixed unit expressions of the defined
	// operators `partial` ([f]/[wrt]) and `integral` ([f]·[var]), which hold
	// resolved or not.
	case opPartial:
		return ut.partialUnit(node, env)
	case "integral":
		return ut.integralUnit(node, env)
	case applyExpressionTemplateOp:
		return ut.referenceUnit(node, env)
	}
	// Unknown / unmodeled operator (including open-tier rewrite-target user
	// ops, which have no privileged dimensional rule): propagate
	// nothing rather than erroring, matching the Julia reference which warns and
	// returns nothing. Their dimension is undeterminable until a discretization
	// rewrite lowers them (esm-spec §4.2 / §9.6.8).
	return nil, nil
}

// walkOperands checks every operand in args for internal consistency,
// discarding their units; it returns the first finding.
func (ut unitTyper) walkOperands(args []any, env map[string]Unit) error {
	for _, arg := range args {
		if _, err := ut.propagate(arg, env); err != nil {
			return err
		}
	}
	return nil
}

// agreeingUnit is the `+` rule over operands args (esm-spec §4.8.3): every
// operand whose unit is determinable must agree in dimension AND scale (a
// disagreement is a provable mismatch), an undeterminable operand is skipped,
// and the result is the shared unit -- undeterminable when no operand is known.
func (ut unitTyper) agreeingUnit(op string, args []any, env map[string]Unit) (*Unit, error) {
	var known []*Unit
	var at []int
	for i, arg := range args {
		u, err := ut.propagate(arg, env)
		if err != nil {
			return nil, err
		}
		if u != nil {
			known = append(known, u)
			at = append(at, i)
		}
	}
	// An angle meets a pure number (esm-spec §4.8.3) at + - min max and the
	// comparisons; concat keeps the strict rule.
	if op != "concat" {
		anglesMeetNumbers(known)
	}
	var first *Unit
	for k, u := range known {
		i := at[k]
		if first == nil {
			first = u
			continue
		}
		if !first.Dim.Equal(u.Dim) {
			return nil, mismatchErrf("dimensional mismatch in %q: arg 0 has %s, arg %d has %s",
				op, first.Dim, i, u.Dim)
		}
		if !first.Exact.Equal(u.Exact) {
			return nil, mismatchErrf("scale mismatch in %q: arg 0 has %s at scale %s, arg %d at scale %s",
				op, first.Dim, first.Exact, i, u.Exact)
		}
	}
	return first, nil
}

// faqUnit is the unit of an faq node whose body has unit body (esm-spec
// §4.8.3). The ⊗ is written by the author inside `expr`, so it is already
// typed by the ordinary rules, and `join` clauses are key equalities that
// contribute no factor. What remains is the ⊕ over the contracted indices,
// read from `semiring` when present, else `reduce` (default "+"):
//
//   - sum_product / max_product / min_sum / max_sum, or reduce "+", "max",
//     "min": the body's unit;
//   - reduce "*": the body's unit when the body is a pure number
//     (dimensionless at exact scale 1), else undeterminable -- the power is
//     the range length, which the checker does not know;
//   - bool_and_or: dimensionless (a boolean), whatever the body is;
//   - value invention (`distinct: true`, or a `key`): undeterminable, the
//     result is ids, not a quantity. So is an unknown ⊕ spelling, which is
//     rejected elsewhere.
func faqUnit(node ExprNode, body *Unit) *Unit {
	if (node.Distinct != nil && *node.Distinct) || node.Key != nil {
		return nil
	}
	plus := "+"
	if node.Semiring != nil {
		switch *node.Semiring {
		case "sum_product":
			plus = "+"
		case "max_product", "max_sum":
			plus = "max"
		case "min_sum":
			plus = "min"
		case "bool_and_or":
			return &Unit{Scale: 1}
		default:
			return nil
		}
	} else if node.Reduce != nil {
		plus = *node.Reduce
	}
	switch plus {
	case "+", "max", "min":
		return body
	case "*":
		if body != nil && isPureNumber(body) {
			return body
		}
		return nil
	}
	return nil
}

// rejectConstUnitsPreV12 rejects declared `units` on any expression node in a
// document declaring esm < 1.2.0 (esm-spec §4.8.5 item 6), naming the first
// offending node. It runs on the raw JSON before schema validation, like
// RejectSolverPreV11.
func rejectConstUnitsPreV12(view map[string]any) error {
	if view == nil || !esmVersionBelow(view, 1, 2) {
		return nil
	}
	esmRaw, _ := view["esm"].(string)
	return walkJSONTree(view, "", func(path string, obj map[string]any) error {
		_, hasOp := obj["op"]
		_, hasUnits := obj["units"]
		if hasOp && hasUnits {
			return newETErr(
				CodeConstUnitsVersionTooOld,
				fmt.Sprintf("declared `units` on an expression node require esm >= 1.2.0; file declares %s (offending path: %s)", esmRaw, path),
			)
		}
		return nil
	})
}

// raiseConstUnitsEsmFloor raises a document's declared `esm` to 1.2.0 when an
// expression node at any depth carries `units` but the document declares
// less. A document comes to carry one without spelling it when a 1.2.0 leaf is
// mounted into an older root: the root's authored bytes pass the gate, but the
// assembled document, emitted at the root's version, would be refused by
// rejectConstUnitsPreV12 when read back. Like the `faq` floor it only ever
// raises.
func raiseConstUnitsEsmFloor(jsonStr string) string {
	declared, below := declaredEsmBelow(jsonStr, 1, 2)
	if !below {
		return jsonStr
	}
	view, err := decodeJSONView([]byte(jsonStr))
	if err != nil {
		return jsonStr
	}
	// The gate refuses exactly the documents that need the floor.
	if rejectConstUnitsPreV12(view) == nil {
		return jsonStr
	}
	return raiseEsmFloorTo(jsonStr, declared, "1.2.0")
}

// BuildUnitEnv converts a map of name→unit-string into a map of name→Unit.
// Entries whose unit string fails to parse are omitted from the returned
// environment and reported in the second return value (a name→parse-error map)
// so callers can emit warnings. Empty unit strings are skipped without error.
func BuildUnitEnv(raw map[string]string) (map[string]Unit, map[string]error) {
	env := make(map[string]Unit, len(raw))
	bad := map[string]error{}
	for name, s := range raw {
		if s == "" {
			continue
		}
		u, err := ParseUnit(s)
		if err != nil {
			bad[name] = err
			continue
		}
		env[name] = u
	}
	return env, bad
}

// buildModelUnitEnv builds the unit environment for a model from its declared
// variable units. See BuildUnitEnv for the return-value contract.
func buildModelUnitEnv(model *Model) (map[string]Unit, map[string]error) {
	raw := make(map[string]string, len(model.Variables))
	for name, v := range model.Variables {
		if v.Units != nil {
			raw[name] = *v.Units
		}
	}
	return BuildUnitEnv(raw)
}

// buildSystemUnitEnv builds the unit environment for a reaction system from the
// declared units of its species and parameters. See BuildUnitEnv for the
// return-value contract.
func buildSystemUnitEnv(system *ReactionSystem) (map[string]Unit, map[string]error) {
	raw := make(map[string]string, len(system.Species)+len(system.Parameters))
	for name, sp := range system.Species {
		if sp.Units != nil {
			raw[name] = *sp.Units
		}
	}
	for name, p := range system.Parameters {
		if p.Units != nil {
			raw[name] = *p.Units
		}
	}
	return BuildUnitEnv(raw)
}

func dimString(u *Unit) string {
	if u == nil {
		return "unknown"
	}
	return u.Dim.String()
}

// derivativeWrt names the variable a derivative node differentiates with respect
// to, defaulting to the implicit independent variable.
func derivativeWrt(node ExprNode) string {
	if node.Wrt != nil {
		return *node.Wrt
	}
	return DefaultIndepVar
}

// isRewriteTargetDerivative reports whether node is a `D` whose `wrt` names a
// SPATIAL axis rather than the time variable (esm-spec §4.2 / §9.6.8).
//
// `D` is the one op whose tier — and therefore whose operand contract — depends
// on a FIELD of the node rather than on its name. A spatial `D` has no evaluator
// (it MUST be lowered to a stencil by a discretization rule), which is exactly
// why it MAY carry TRAILING AUXILIARY OPERANDS after Args[0]: the per-face
// boundary/halo values the rule binds as ordinary §9.6.1 wildcards and consumes.
// Their count is unbounded and they carry no evaluator semantics. The STRUCTURAL
// time derivative (`wrt: "t"`, or absent — an absent `wrt` means `t`) is not a
// rewrite target and stays strictly unary.
func isRewriteTargetDerivative(node ExprNode) bool {
	return node.Op == OpDerivative && node.Wrt != nil && *node.Wrt != DefaultIndepVar
}

// derivativeStateDim inspects an equation's LHS. When it is a derivative taken
// with respect to an UNDECLARED variable — the ordinary case, since `t` is
// rarely given units — it returns the dimension of the differentiated state
// (typed under ut's literal rule) and true, signalling that the caller must use
// derivativeTimeMismatch instead of a direct LHS/RHS comparison. Otherwise it
// returns false.
func (ut unitTyper) derivativeStateDim(lhs Expression, env map[string]Unit) (*Unit, bool) {
	var node ExprNode
	switch e := lhs.(type) {
	case ExprNode:
		node = e
	case *ExprNode:
		node = *e
	default:
		return nil, false
	}
	if node.Op != OpDerivative || len(node.Args) != 1 {
		return nil, false
	}
	if _, declared := env[derivativeWrt(node)]; declared {
		return nil, false
	}
	state, err := ut.propagate(node.Args[0], env)
	if err != nil {
		return nil, false
	}
	return state, true
}

// derivativeTimeMismatch decides a derivative equation whose independent
// variable carries no declared unit.
//
// The time unit is unknown, so d(state)/dt could have any time exponent — but
// the NON-time dimensions cannot move. If dim(state)/dim(rhs) has a nonzero
// exponent in any dimension other than time, no choice of time unit reconciles
// the two sides and the equation is provably wrong.
//
// This is what keeps units_invalid_derivative.esm (an `m` state assigned a `kg`
// expression) and units_incompatible_assignment.esm rejected, while accepting
// `D(x) = -x` with `x` dimensionless (ratio is a pure power of time).
func derivativeTimeMismatch(state, rhs *Unit) error {
	if state == nil || rhs == nil {
		return nil
	}
	ratio, ok := state.Dim.DivideChecked(rhs.Dim)
	if !ok {
		return exponentOverflowErr("D")
	}
	for i := range ratio {
		if i == dimTime || ratio[i].IsZero() {
			continue
		}
		return mismatchErrf(
			"no time unit can reconcile d(%s)/dt with %s (their ratio %s is not a power of time)",
			state.Dim, rhs.Dim, ratio)
	}
	return nil
}

// validateModelUnits runs dimensional analysis over a model's declared units,
// its equations, and its observed-variable expressions, appending every finding
// to the result. Findings are CODED (see the UnitFinding* constants); the caller
// promotes the promotable ones to structural errors. component is the model's
// full path, for messages; basePath is its JSON pointer.
func validateModelUnits(component string, model *Model, basePath string, scoped *scopedUnitIndex, result *StructuralValidationResult) {
	env, bad := buildModelUnitEnv(model)
	// A scoped reference — into a subsystem or a top-level component, mounted
	// by {ref} or written inline — has the units its target declares (esm-spec
	// §4.8.4, EarthSciAST#414). Every check below reads this one env.
	scoped.extend(env, model.Subsystems)
	for _, name := range sortedKeys(bad) {
		result.UnitWarnings = append(result.UnitWarnings, UnitWarning{
			// The defect is carried by the VARIABLE declaration, so the pointer
			// names the variable, not its `units` scalar (§7.1.2;
			// unparseable_unit.esm pins `/models/M/variables/c` for the promoted
			// `unit_parse_error`, matching TypeScript).
			Path:    fmt.Sprintf("%s/variables/%s", basePath, escapeJSONPointerSegment(name)),
			Code:    UnitFindingUnparseable,
			Message: fmt.Sprintf("could not parse unit: %v", bad[name]),
		})
	}
	// An OBSERVED unknown's defining equation is dimension-checked by
	// validateObservedVariableUnitsScoped instead, so that the finding lands on the
	// VARIABLE that carries the contradicting declaration
	// (`/models/M/variables/v`) — the pointer CONFORMANCE_SPEC §7.1.2 pins,
	// since "a declared unit that contradicts the dimension its own expression
	// computes belongs at the variable". Checking it here as well would report
	// the same defect twice, at two pointers.
	observedDefs := observedDefinitions(model)
	for i, eq := range model.Equations {
		if name, ok := eq.LHS.(string); ok {
			if _, isObserved := observedDefs[name]; isObserved {
				continue
			}
		}
		eqPath := fmt.Sprintf("%s/equations/%d", basePath, i)
		// An equation whose references reach a unit-bearing definition is
		// typed from its reference-preserving form (esm-spec §9.6.12 "Units").
		if le, ok := scoped.lowered(basePath+"/equations", eq.LHS, eq.RHS); ok {
			var fs []defUnitFinding
			ut := unitTyper{defs: le.registry, defFindings: &fs}
			leq := Equation{LHS: le.LHS, RHS: le.RHS}
			if w := ut.equationFinding(&leq, env, eqPath); w != nil {
				result.UnitWarnings = append(result.UnitWarnings, *w)
			}
			definitionUnitFindings(fs, eqPath, result)
			continue
		}
		if w := ValidateEquationDimensions(&eq, env, eqPath); w != nil {
			result.UnitWarnings = append(result.UnitWarnings, *w)
		}
	}
	validateObservedVariableUnitsScoped(component, model, env, basePath, scoped, result)
	checkConversionFactorConsistency(model, basePath, result)
	checkPhysicalConstantUnits(model, basePath, result)
	checkDefaultUnits(model, basePath, result)
	// Inline subsystems at any depth are checked as components of their own
	// (esm-spec §4.8.4), at their own pointers.
	for _, k := range sortedKeys(model.Subsystems) {
		if sub, ok := decodeSubsystemAs[Model](model.Subsystems[k]); ok {
			validateModelUnits(scopedName(component, k), &sub, basePath+"/subsystems/"+escapeJSONPointerSegment(k), scoped, result)
		}
	}
}

// validateObservedVariableUnitsScoped dimension-checks each OBSERVED unknown's
// defining expression against the variable's own declared units.
//
// From esm 1.0.0 that expression is the RHS of the bare-variable-LHS EQUATION
// that defines the unknown (esm-spec §6.3.1), not a removed `expression` field
// on the variable — so the definition is read through ObservedDefinition, which
// is the one place this binding resolves it.
//
// The finding is reported at `/models/<M>/variables/<v>` rather than at the
// equation: a declared unit that contradicts the dimension its own defining
// expression computes is carried by the DECLARATION (CONFORMANCE_SPEC §7.1.2),
// and that is the pointer tests/invalid/expected_errors.json pins for
// units_inconsistent_addition.esm, units_inconsistent_subtraction.esm,
// units_invalid_exponent.esm, units_invalid_logarithm.esm and
// units_mixed_dimensional_operations.esm.
//
// A definition whose references reach a unit-bearing definition is typed from
// its reference-preserving form (esm-spec §9.6.12 "Units"); scoped may be nil.
func validateObservedVariableUnitsScoped(component string, model *Model, env map[string]Unit, basePath string, scoped *scopedUnitIndex, result *StructuralValidationResult) {
	for _, name := range sortedKeys(model.Variables) {
		v := model.Variables[name]
		def, isObserved := ObservedDefinition(model, name)
		if !isObserved || def == nil {
			continue
		}
		path := fmt.Sprintf("%s/variables/%s", basePath, escapeJSONPointerSegment(name))

		ut := unitTyper{}
		var fs []defUnitFinding
		for _, eq := range model.Equations {
			if lhs, ok := eq.LHS.(string); !ok || lhs != name {
				continue
			}
			if le, ok := scoped.lowered(basePath+"/equations", eq.LHS, eq.RHS); ok {
				def = le.RHS
				ut = unitTyper{defs: le.registry, defFindings: &fs}
			}
			break
		}
		got, err := ut.propagate(def, env)
		definitionUnitFindings(fs, path, result)
		if err != nil {
			result.UnitWarnings = append(result.UnitWarnings, UnitWarning{
				Path:     path,
				Code:     findingCode(err),
				Message:  fmt.Sprintf("dimensional analysis failed on observed variable %q: %v", scopedName(component, name), err),
				LHSUnits: declaredDimString(v.Units),
				RHSUnits: "error",
			})
			continue
		}
		// The expression's dimension must equal the variable's DECLARED units.
		// Either side being unknown means the check cannot be decided, which is
		// not a finding (an undeclared unit is not an error; an unparseable one
		// is already reported above).
		declaredUnit, ok := env[name]
		if !ok || got == nil {
			continue
		}
		// An angle meets a pure number (esm-spec §4.8.3): the angle axis
		// cancels and the scales are compared. The units are reported as
		// declared.
		declared := &declaredUnit
		declaredMet, gotMet := angleMeetsNumber(declared, got)
		if !declaredMet.Dim.Equal(gotMet.Dim) {
			result.UnitWarnings = append(result.UnitWarnings, UnitWarning{
				Path:     path,
				Code:     UnitFindingDimensionalMismatch,
				Message:  fmt.Sprintf("observed variable %q is declared %s but its expression has dimension %s", scopedName(component, name), declared.Dim, got.Dim),
				LHSUnits: declared.Dim.String(),
				RHSUnits: got.Dim.String(),
			})
		} else if !declaredMet.Exact.Equal(gotMet.Exact) {
			// Same dimension, different scale (esm-spec §4.8.3): the number the
			// expression produces is not in the unit the variable declares.
			msg := fmt.Sprintf("observed variable %q is declared at scale %s but its expression has scale %s", scopedName(component, name), declared.Exact, got.Exact)
			if declaredMet != declared || gotMet != got {
				msg = fmt.Sprintf("observed variable %q: %s", scopedName(component, name),
					angleMeetsNumberScaleMessage("declared", declared, "expression", got))
			}
			result.UnitWarnings = append(result.UnitWarnings, UnitWarning{
				Path:     path,
				Code:     UnitFindingDimensionalMismatch,
				Message:  msg,
				LHSUnits: declared.Dim.String(),
				RHSUnits: got.Dim.String(),
			})
		}
	}
}

// declaredDimString renders a declared unit string's dimension, or "unknown"
// when it is absent or does not parse.
func declaredDimString(units *string) string {
	if units == nil {
		return "unknown"
	}
	u, err := ParseUnit(*units)
	if err != nil {
		return "unknown"
	}
	return u.Dim.String()
}

// ValidateEquationDimensions checks that the LHS and RHS of an equation have
// the same dimension. It returns a non-nil UnitWarning iff a concrete
// inconsistency was detected. Missing annotations are treated as "unknown" and
// do NOT produce a warning (matching the Python/Julia best-effort semantics).
//
// The reported Path is the EQUATION pointer (`/models/<M>/equations/<i>`) for
// every finding, including one discovered inside the LHS or RHS. That is the
// pointer tests/invalid/expected_errors.json pins and the one TypeScript emits;
// the previous `/lhs` and `/rhs` suffixes pointed at no schema node and did not
// match the corpus.
func ValidateEquationDimensions(eq *Equation, env map[string]Unit, path string) *UnitWarning {
	return unitTyper{}.equationFinding(eq, env, path)
}

// withoutLoopSymbols is env without the names node binds as loop symbols: env
// itself when it holds none of them.
func withoutLoopSymbols(env map[string]Unit, node ExprNode) map[string]Unit {
	inner := env
	for name := range expressionBoundNames(node, nil) {
		if _, ok := env[name]; !ok {
			continue
		}
		if len(inner) == len(env) {
			inner = maps.Clone(env)
		}
		delete(inner, name)
	}
	return inner
}

// equationFinding is ValidateEquationDimensions under ut's literal rule: the
// one equation check both the validator (current rule) and the esm-spec §4.8.6
// warning pass (both rules) run.
func (ut unitTyper) equationFinding(eq *Equation, env map[string]Unit, path string) *UnitWarning {
	lhs, lhsErr := ut.propagate(eq.LHS, env)
	rhs, rhsErr := ut.propagate(inLeftHandFrame(eq.LHS, eq.RHS), env)

	if lhsErr != nil {
		return &UnitWarning{
			Path:     path,
			Code:     findingCode(lhsErr),
			Message:  "dimensional analysis failed on LHS: " + lhsErr.Error(),
			LHSUnits: "error",
			RHSUnits: dimString(rhs),
		}
	}
	if rhsErr != nil {
		return &UnitWarning{
			Path:     path,
			Code:     findingCode(rhsErr),
			Message:  "dimensional analysis failed on RHS: " + rhsErr.Error(),
			LHSUnits: dimString(lhs),
			RHSUnits: "error",
		}
	}

	// D(x)/d<wrt> = rhs with an UNDECLARED <wrt>: the LHS dimension is unknown
	// (see the OpDerivative case), so the sides cannot be compared directly. The
	// equation is still provably wrong when no time unit could reconcile them.
	if state, undeclared := ut.derivativeStateDim(eq.LHS, env); undeclared {
		if err := derivativeTimeMismatch(state, rhs); err != nil {
			return &UnitWarning{
				Path:     path,
				Code:     UnitFindingDimensionalMismatch,
				Message:  err.Error(),
				LHSUnits: dimString(state),
				RHSUnits: dimString(rhs),
			}
		}
		return nil
	}

	if lhs == nil || rhs == nil {
		return nil
	}
	// An angle meets a pure number (esm-spec §4.8.3) across the two sides. The
	// sides are compared as met, and reported as they are.
	lhsMet, rhsMet := angleMeetsNumber(lhs, rhs)
	if !lhsMet.Dim.Equal(rhsMet.Dim) {
		return &UnitWarning{
			Path:     path,
			Code:     UnitFindingDimensionalMismatch,
			Message:  fmt.Sprintf("LHS dimension %s does not match RHS dimension %s", lhs.Dim, rhs.Dim),
			LHSUnits: lhs.Dim.String(),
			RHSUnits: rhs.Dim.String(),
		}
	}
	if !lhsMet.Exact.Equal(rhsMet.Exact) {
		msg := fmt.Sprintf("LHS scale %s does not match RHS scale %s (dimension %s)", lhs.Exact, rhs.Exact, lhs.Dim)
		if lhsMet != lhs || rhsMet != rhs {
			msg = angleMeetsNumberScaleMessage("LHS", lhs, "RHS", rhs)
		}
		return &UnitWarning{
			Path:     path,
			Code:     UnitFindingDimensionalMismatch,
			Message:  msg,
			LHSUnits: lhs.Dim.String(),
			RHSUnits: rhs.Dim.String(),
		}
	}
	return nil
}

// unitLabel names u for a diagnostic: its declared spelling when it has one
// (`deg`), else its dimension, with the scale when that is not 1.
func unitLabel(u *Unit) string {
	if u.Symbol != "" {
		return u.Symbol
	}
	if u.Exact.IsOne() {
		return u.Dim.String()
	}
	return fmt.Sprintf("%s at scale %s", u.Dim, u.Exact)
}

// angleMeetsNumberScaleMessage is the scale-mismatch diagnostic where a pure
// angle met a pure number (esm-spec §4.8.3). It names both units as declared:
// the comparison removed the angle axis, but `deg` is what the author wrote.
func angleMeetsNumberScaleMessage(aSide string, a *Unit, bSide string, b *Unit) string {
	return fmt.Sprintf("%s units %s do not match %s units %s: where an angle meets a pure "+
		"number its angle axis is removed and its scale kept (esm-spec §4.8.3), so scale %s "+
		"meets scale %s", aSide, unitLabel(a), bSide, unitLabel(b), a.Exact, b.Exact)
}

// knownPhysicalConstant pairs a canonical unit string with a human description.
type knownPhysicalConstant struct {
	canonical   string
	description string
}

// knownPhysicalConstants lists well-known physical constants whose declared
// units can be dimensionally verified. Conservative on purpose — names chosen
// to minimize collision with common non-constant uses. Mirrors Python's
// units.KNOWN_PHYSICAL_CONSTANTS.
var knownPhysicalConstants = map[string]knownPhysicalConstant{
	"R":   {"J/(mol*K)", "ideal gas constant"},
	"k_B": {"J/K", "Boltzmann constant"},
	"N_A": {"1/mol", "Avogadro constant"},
}

// checkPhysicalConstantUnits flags parameters whose name matches a well-known
// physical constant but whose declared units are dimensionally incompatible
// with the canonical form (e.g., R declared as 'kcal/mol' — missing temperature
// — instead of 'J/(mol*K)'). Reports at the first observed-variable usage
// site in the same model; otherwise at the declaration.
//
// Mirrors Python's units.UnitValidator._check_physical_constants (gt-3tgv).
func checkPhysicalConstantUnits(model *Model, basePath string, result *StructuralValidationResult) {
	for _, vname := range sortedKeys(model.Variables) {
		vdef := model.Variables[vname]
		if vdef.Type != VarTypeParameter {
			continue
		}
		constant, ok := knownPhysicalConstants[vname]
		if !ok {
			continue
		}
		if vdef.Units == nil || *vdef.Units == "" {
			continue
		}
		declared := *vdef.Units
		declaredU, err := ParseUnit(declared)
		if err != nil {
			continue
		}
		canonicalU, err := ParseUnit(constant.canonical)
		if err != nil {
			continue
		}
		if declaredU.Dim.Equal(canonicalU.Dim) {
			continue
		}
		// Attribute the finding to the observed unknown that USES the constant,
		// when one does. An observed's defining expression lives in the model's
		// equations from esm 1.0.0, so the scan runs over those definitions in a
		// deterministic (sorted) order rather than over a randomized map.
		usageName := ""
		for _, otherName := range sortedKeys(model.Variables) {
			otherDef, isObserved := ObservedDefinition(model, otherName)
			if !isObserved || otherDef == nil {
				continue
			}
			if exprReferencesName(otherDef, vname) {
				usageName = otherName
				break
			}
		}
		target := usageName
		if target == "" {
			target = vname
		}
		result.StructuralErrors = append(result.StructuralErrors, StructuralError{
			Path:    fmt.Sprintf("%s/variables/%s", basePath, escapeJSONPointerSegment(target)),
			Code:    ErrorUnitInconsistency,
			Message: "Physical constant used with incorrect dimensional analysis",
			Details: map[string]any{
				"constant_name":        vname,
				"constant_description": constant.description,
				"declared_units":       declared,
				"canonical_units":      constant.canonical,
			},
		})
	}
}

// exprReferencesName reports whether the expression tree references a variable
// by exact name (string leaf match), descending EVERY Expression-bearing child
// field rather than `args` alone (esm-spec §4.9.5).
func exprReferencesName(e Expression, name string) bool {
	if v, ok := e.(string); ok {
		return v == name
	}
	node, ok := asExprNode(e)
	if !ok {
		return false
	}
	for _, child := range exprRefChildren(node) {
		if exprReferencesName(child.Child, name) {
			return true
		}
	}
	return false
}

// checkConversionFactorConsistency flags observed variables whose expression
// has the shape `<numeric> * <var>` (or `<var> * <numeric>`) when the declared
// output units and the source variable's units are dimensionally compatible
// but the numeric literal disagrees with the correct linear scale factor.
//
// Example: `converted_pressure` in Pa assigned `50000 * p_atm` where p_atm is
// in atm. Dimensions match (both are pressure) but the numeric factor should
// be 101325 Pa/atm.
//
// Mirrors Python's units.UnitValidator._check_conversion_factor (gt-nvdv).
// Affine conversions (e.g., degC→K) are skipped; compound expressions,
// matching units, and unparseable units are silently ignored.
func checkConversionFactorConsistency(model *Model, basePath string, result *StructuralValidationResult) {
	varUnits := make(map[string]string, len(model.Variables))
	for name, v := range model.Variables {
		if v.Units != nil {
			varUnits[name] = *v.Units
		}
	}
	for _, vname := range sortedKeys(model.Variables) {
		vdef := model.Variables[vname]
		def, isObserved := ObservedDefinition(model, vname)
		if !isObserved || def == nil {
			continue
		}
		lhsUnits := ""
		if vdef.Units != nil {
			lhsUnits = *vdef.Units
		}
		if lhsUnits == "" {
			continue
		}
		node, ok := asExprNode(def)
		if !ok || node.Op != "*" || len(node.Args) != 2 {
			continue
		}
		var numeric float64
		var varRef string
		var haveNumeric, haveVar bool
		for _, a := range node.Args {
			switch v := a.(type) {
			case bool:
				// ignored
			case float64:
				numeric = v
				haveNumeric = true
			case int:
				numeric = float64(v)
				haveNumeric = true
			case int64:
				numeric = float64(v)
				haveNumeric = true
			case string:
				varRef = v
				haveVar = true
			}
		}
		if !haveNumeric || !haveVar {
			continue
		}
		srcUnits, ok := varUnits[varRef]
		if !ok || srcUnits == "" {
			continue
		}
		if srcUnits == lhsUnits {
			continue
		}
		srcU, err := ParseUnit(srcUnits)
		if err != nil {
			continue
		}
		lhsU, err := ParseUnit(lhsUnits)
		if err != nil {
			continue
		}
		if !srcU.Dim.Equal(lhsU.Dim) {
			continue // dimensional mismatch — other checks handle it
		}
		if isAffineTempUnit(srcUnits) || isAffineTempUnit(lhsUnits) {
			continue
		}
		// Identical scales imply no conversion, so the coefficient is free; decided
		// exactly (esm-spec §4.8.1). The expected factor is formed exactly and
		// rounded once, so the tolerance below only absorbs the literal's spelling.
		if srcU.Exact.Equal(lhsU.Exact) {
			continue
		}
		factor := srcU.Exact.Div(lhsU.Exact).Float()
		if factor == 0 {
			continue
		}
		tol := 1e-9 * math.Max(math.Abs(factor), 1.0)
		if math.Abs(numeric-factor) <= tol {
			continue
		}
		result.StructuralErrors = append(result.StructuralErrors, StructuralError{
			Path:    fmt.Sprintf("%s/variables/%s", basePath, escapeJSONPointerSegment(vname)),
			Code:    ErrorUnitInconsistency,
			Message: "Unit conversion factor is incorrect for specified unit transformation",
			Details: map[string]any{
				"variable":        vname,
				"declared_units":  lhsUnits,
				"source_units":    srcUnits,
				"declared_factor": numeric,
				"expected_factor": factor,
			},
		})
	}
}

// isAffineTempUnit reports whether a unit string denotes a temperature scale
// with an OFFSET (Celsius, Fahrenheit). The registry models both as a scaled
// Kelvin — the offset is deliberately not carried — so a scale-factor comparison
// against them is meaningless and is skipped.
//
// The bare "C" is NOT matched: it is the COULOMB (esm-spec §4.8.1). Celsius is
// spelled "degC", "Celsius", or "°C" (which unitspell.Normalize folds to degC).
func isAffineTempUnit(s string) bool {
	switch strings.TrimSpace(unitspell.Normalize(s)) {
	case "degC", "degF", "Celsius":
		return true
	}
	return false
}

// checkDefaultUnits flags a variable whose `default_units` require an AFFINE
// conversion to its declared `units` (`units: "K"` with `default_units: "degC"`:
// 25 degC is 298.15 K, not 25 K).
//
// A scalar `default` can only carry a multiplicative conversion; an offset
// cannot be applied to it, so the declaration is unsatisfiable and the value it
// would produce is silently wrong. Mirrors TS validate/model-checks.ts
// `validateDefaultUnits` (tests/invalid/units_parameter_default_mismatch.esm).
func checkDefaultUnits(model *Model, basePath string, result *StructuralValidationResult) {
	for _, vname := range sortedKeys(model.Variables) {
		v := model.Variables[vname]
		if v.DefaultUnits == nil || v.Units == nil {
			continue
		}
		declared, defaultUnits := *v.Units, *v.DefaultUnits
		if declared == "" || defaultUnits == "" || declared == defaultUnits {
			continue
		}
		if !isAffineTempUnit(declared) && !isAffineTempUnit(defaultUnits) {
			continue
		}
		result.StructuralErrors = append(result.StructuralErrors, StructuralError{
			Path: fmt.Sprintf("%s/variables/%s", basePath, escapeJSONPointerSegment(vname)),
			Code: ErrorUnitInconsistency,
			Message: fmt.Sprintf(
				"default_units '%s' requires an affine conversion to/from '%s'; a scalar default cannot carry an offset — use an expression instead",
				defaultUnits, declared),
			Details: map[string]any{
				"variable":      vname,
				"units":         declared,
				"default_units": defaultUnits,
			},
		})
	}
}

// validateReactionRateUnits enforces the mass-action dimensional constraint
// from spec §7.4: rate dimensions must equal concentration^(1-total_order)/time,
// where the reference concentration unit is the first substrate's units.
// Matches the Julia/Python/TS/Rust checks. Skipped for dimensionless species
// (mol/mol, ppm, …) because atmospheric-chemistry rate expressions commonly
// bake a number-density factor into the rate constant.
func validateReactionRateUnits(system *ReactionSystem, basePath string, scoped *scopedUnitIndex, result *StructuralValidationResult) {
	env, _ := buildSystemUnitEnv(system)
	scoped.extend(env, system.Subsystems)

	timeUnit := Unit{Dim: Dimension{dimTime: ratInt(1)}, Scale: 1.0}

	// Inline subsystems at any depth are checked at their own pointers.
	for _, k := range sortedKeys(system.Subsystems) {
		if sub, ok := decodeSubsystemAs[ReactionSystem](system.Subsystems[k]); ok {
			validateReactionRateUnits(&sub, basePath+"/subsystems/"+escapeJSONPointerSegment(k), scoped, result)
		}
	}

	for i, rx := range system.Reactions {
		rxPath := fmt.Sprintf("%s/reactions/%d", basePath, i)

		// A rate reaching a unit-bearing definition has the unit its
		// reference-preserving form gives (esm-spec §9.6.12 "Units").
		rateUnit, err := PropagateDimension(rx.Rate, env)
		if le, ok := scoped.lowered(basePath+"/reactions", nil, rx.Rate); ok {
			rateUnit, err = unitTyper{defs: le.registry}.propagate(le.RHS, env)
		}
		if err != nil {
			if findingCode(err) == UnitFindingDimensionalMismatch {
				result.StructuralErrors = append(result.StructuralErrors, StructuralError{
					Path:    rxPath,
					Code:    ErrorUnitInconsistency,
					Message: err.Error(),
					Details: map[string]any{"reaction_id": rx.ID},
				})
			}
			continue
		}
		if rateUnit == nil || len(rx.Substrates) == 0 {
			continue
		}

		firstSp := rx.Substrates[0].Species
		concUnit, ok := env[firstSp]
		if !ok {
			continue
		}
		if concUnit.Dim.IsDimensionless() {
			continue
		}

		totalOrder := 0
		resolvable := true
		fractionalSubstrate := false
		for _, sub := range rx.Substrates {
			if _, ok := env[sub.Species]; !ok {
				resolvable = false
				break
			}
			if sub.Stoichiometry != math.Trunc(sub.Stoichiometry) || math.IsInf(sub.Stoichiometry, 0) || math.IsNaN(sub.Stoichiometry) {
				// Unit exponents must be integer — skip the rate-units
				// compatibility check for fractional substrate stoichiometry.
				fractionalSubstrate = true
				break
			}
			totalOrder += int(sub.Stoichiometry)
		}
		if !resolvable || fractionalSubstrate {
			continue
		}

		// `rate` carries EITHER of two things, and they have different units:
		//
		//   - a mass-action rate CONSTANT (`rate: "k"`), whose units are
		//     conc^(1-order)/time — the reaction's rate is then k * ΠCᵢ; or
		//   - an explicit rate LAW that already multiplies in the substrate
		//     concentrations (`rate: k*exp(...)*A*B`), whose units are the rate
		//     itself, conc/time.
		//
		// Comparing a rate LAW against the rate-CONSTANT units is off by exactly
		// ΠCᵢ and rejects correct chemistry — it fired on the perfectly valid
		// second-order Arrhenius law in tests/valid/expr_graphs_variable_deps.esm.
		// A rate expression that REFERENCES its own substrates is a rate law.
		// An order whose exponent overflows leaves the expected units
		// undeterminable, so the reaction is skipped like an unresolvable one.
		expectedBase := concUnit
		if !rateIsExplicitLaw(rx) {
			order, ok := ratIntChecked(1 - totalOrder)
			if !ok {
				continue
			}
			if expectedBase, err = concUnit.PowerRatChecked(order); err != nil {
				continue
			}
		}
		expectedRateUnit, err := expectedBase.DivideChecked(timeUnit)
		if err != nil {
			continue
		}
		if !rateUnit.Dim.Equal(expectedRateUnit.Dim) {
			rateUnitsStr := ""
			if varName, isVar := rateVarName(rx.Rate); isVar {
				if p, ok := system.Parameters[varName]; ok && p.Units != nil {
					rateUnitsStr = *p.Units
				} else if s, ok := system.Species[varName]; ok && s.Units != nil {
					rateUnitsStr = *s.Units
				}
			}
			firstSpUnits := ""
			if s, ok := system.Species[firstSp]; ok && s.Units != nil {
				firstSpUnits = *s.Units
			}
			result.StructuralErrors = append(result.StructuralErrors, StructuralError{
				Path:    rxPath,
				Code:    ErrorUnitInconsistency,
				Message: "Reaction rate expression has incompatible units for reaction stoichiometry",
				Details: map[string]any{
					"reaction_id":         rx.ID,
					"rate_units":          rateUnitsStr,
					"expected_rate_units": formatExpectedRateUnits(firstSpUnits, totalOrder),
					"reaction_order":      totalOrder,
				},
			})
		}
	}
}

// formatExpectedRateUnits composes the canonical rate-unit string from the
// reference species unit string and total reaction order, matching the
// contract in tests/invalid/expected_errors.json. Examples:
//
//	("mol/L", 2) → "L/(mol*s)"
//	("mol/L", 1) → "1/s"
//	("mol/L", 0) → "mol/(L*s)"
//	("mol/m^3", 2) → "m^3/(mol*s)"
func formatExpectedRateUnits(speciesUnits string, totalOrder int) string {
	exp := 1 - totalOrder
	if exp == 0 {
		return "1/s"
	}
	num, den := splitUnitNumDen(speciesUnits)
	if exp < 0 {
		num, den = den, num
		exp = -exp
	}
	numStr := powerFactor(num, exp)
	denFactors := []string{}
	if df := powerFactor(den, exp); df != "" {
		denFactors = append(denFactors, df)
	}
	denFactors = append(denFactors, "s")
	if numStr == "" {
		numStr = "1"
	}
	if len(denFactors) == 1 {
		return numStr + "/" + denFactors[0]
	}
	return numStr + "/(" + strings.Join(denFactors, "*") + ")"
}

// splitUnitNumDen splits a unit string like "mol/L" into ("mol", "L") or
// "mol/(L*s)" into ("mol", "L*s"). The split is on the first top-level '/'.
// Returns ("", "") for an empty string. If no '/' appears, the whole string
// is the numerator.
func splitUnitNumDen(s string) (string, string) {
	s = strings.TrimSpace(s)
	if s == "" {
		return "", ""
	}
	depth := 0
	for i, r := range s {
		switch r {
		case '(':
			depth++
		case ')':
			depth--
		case '/':
			if depth == 0 {
				num := strings.TrimSpace(s[:i])
				den := strings.TrimSpace(s[i+1:])
				den = strings.TrimPrefix(den, "(")
				den = strings.TrimSuffix(den, ")")
				return num, den
			}
		}
	}
	return s, ""
}

// powerFactor raises a unit factor to an integer power, rendering the result
// as a string. Parenthesizes compound factors for clarity when the power is
// not 1.
func powerFactor(s string, n int) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return ""
	}
	if n == 1 {
		return s
	}
	if strings.ContainsAny(s, "*/") {
		return fmt.Sprintf("(%s)^%d", s, n)
	}
	return fmt.Sprintf("%s^%d", s, n)
}

// rateVarName returns the variable name if the rate expression is a bare
// variable reference, otherwise ("", false).
func rateVarName(rate Expression) (string, bool) {
	if s, ok := rate.(string); ok {
		return s, true
	}
	return "", false
}

// rateIsExplicitLaw reports whether a reaction's `rate` expression is a full
// rate LAW (it multiplies in its own substrate concentrations, e.g.
// `k*exp(-Ea/(R*T))*A*B`) rather than a bare mass-action rate CONSTANT
// (`rate: "k"`). The two have different units — conc/time vs
// conc^(1-order)/time — so the dimensional check must know which it is looking
// at. Referencing a substrate is the discriminator.
func rateIsExplicitLaw(rx Reaction) bool {
	for _, sub := range rx.Substrates {
		if exprReferencesName(rx.Rate, sub.Species) {
			return true
		}
	}
	return false
}

// validateReactionSystemUnits runs dimensional analysis over a reaction
// system. Rate expressions whose dimensions cannot be determined are skipped;
// rate expressions that surface a concrete inconsistency produce a warning.
func validateReactionSystemUnits(system *ReactionSystem, basePath string, scoped *scopedUnitIndex, result *StructuralValidationResult) {
	env, bad := buildSystemUnitEnv(system)
	scoped.extend(env, system.Subsystems)
	for _, name := range sortedKeys(bad) {
		// The pointer names the declaration, as for a model's variable.
		declaration := "parameters"
		if _, isSpecies := system.Species[name]; isSpecies {
			declaration = "species"
		}
		result.UnitWarnings = append(result.UnitWarnings, UnitWarning{
			Path:    fmt.Sprintf("%s/%s/%s", basePath, declaration, escapeJSONPointerSegment(name)),
			Code:    UnitFindingUnparseable,
			Message: fmt.Sprintf("could not parse unit: %v", bad[name]),
		})
	}
	for i, rx := range system.Reactions {
		rate, ut := rx.Rate, unitTyper{}
		var fs []defUnitFinding
		if le, ok := scoped.lowered(basePath+"/reactions", nil, rx.Rate); ok {
			rate, ut = le.RHS, unitTyper{defs: le.registry, defFindings: &fs}
		}
		if w := ut.rateFinding(rate, env, fmt.Sprintf("%s/reactions/%d/rate", basePath, i)); w != nil {
			result.UnitWarnings = append(result.UnitWarnings, *w)
		}
		definitionUnitFindings(fs, fmt.Sprintf("%s/reactions/%d", basePath, i), result)
	}
	for i, eq := range system.ConstraintEquations {
		eqPath := fmt.Sprintf("%s/constraint_equations/%d", basePath, i)
		if le, ok := scoped.lowered(basePath+"/constraint_equations", eq.LHS, eq.RHS); ok {
			var fs []defUnitFinding
			ut := unitTyper{defs: le.registry, defFindings: &fs}
			leq := Equation{LHS: le.LHS, RHS: le.RHS}
			if w := ut.equationFinding(&leq, env, eqPath); w != nil {
				result.UnitWarnings = append(result.UnitWarnings, *w)
			}
			definitionUnitFindings(fs, eqPath, result)
			continue
		}
		if w := ValidateEquationDimensions(&eq, env, eqPath); w != nil {
			result.UnitWarnings = append(result.UnitWarnings, *w)
		}
	}
	for _, k := range sortedKeys(system.Subsystems) {
		if sub, ok := decodeSubsystemAs[ReactionSystem](system.Subsystems[k]); ok {
			validateReactionSystemUnits(&sub, basePath+"/subsystems/"+escapeJSONPointerSegment(k), scoped, result)
		}
	}
}

// rateFinding is the finding a reaction rate's own operator rules produce
// under ut's literal rule, or nil. The rate is not compared with its
// stoichiometric order here (validateReactionRateUnits does that).
func (ut unitTyper) rateFinding(rate Expression, env map[string]Unit, path string) *UnitWarning {
	if _, err := ut.propagate(rate, env); err != nil {
		return &UnitWarning{
			Path:    path,
			Code:    findingCode(err),
			Message: "dimensional analysis failed: " + err.Error(),
		}
	}
	return nil
}

// ---------------------------------------------------------------------------
// Scoped references across mounts (esm-spec §4.8.4, EarthSciAST#414)
// ---------------------------------------------------------------------------

// rawMemberUnits is the declared unit string of every member of a raw
// (map-shaped) component: a model's `variables`, a reaction system's `species`
// and `parameters`. A member with no `units` (or a non-string one) maps to ""
// — present, but of unknown unit.
func rawMemberUnits(comp map[string]any) map[string]string {
	out := map[string]string{}
	for _, section := range []string{"variables", "species", "parameters"} {
		members, ok := comp[section].(map[string]any)
		if !ok {
			continue
		}
		for name, m := range members {
			obj, ok := m.(map[string]any)
			if !ok {
				continue
			}
			s, _ := obj["units"].(string)
			out[name] = s
		}
	}
	return out
}

// subsystemAsMap returns a resolved subsystem as a raw map, or false for an
// unresolved {"ref": ...} edge (nothing is known about it) or a value that is
// not a component at all.
func subsystemAsMap(raw any) (map[string]any, bool) {
	if isSubsystemRefStub(raw) {
		return nil, false
	}
	if m, ok := raw.(map[string]any); ok {
		return m, true
	}
	m, ok := decodeSubsystemAs[map[string]any](raw)
	if !ok || m == nil || isSubsystemRefStub(m) {
		return nil, false
	}
	return m, true
}

// collectScopedSubsystemUnits registers `<prefix>.<sub>.<member>` for every
// member of every resolved subsystem in subsystems, recursively (a scoped
// reference is a dot path of arbitrary depth, esm-spec §4.9.2). A member with
// no units is registered as "".
func collectScopedSubsystemUnits(prefix string, subsystems map[string]any, out map[string]string) {
	for _, subName := range sortedKeys(subsystems) {
		sub, ok := subsystemAsMap(subsystems[subName])
		if !ok {
			continue
		}
		path := subName
		if prefix != "" {
			path = prefix + "." + subName
		}
		for name, u := range rawMemberUnits(sub) {
			out[path+"."+name] = u
		}
		if nested, ok := sub["subsystems"].(map[string]any); ok {
			collectScopedSubsystemUnits(path, nested, out)
		}
	}
}

// scopedUnitIndex holds the units of every scoped name an expression in a
// component can make (esm-spec §4.8.4, §4.9.2). A mounted component is, after
// resolution, identical to an inline one (§4.7), so a variable reached across a
// `subsystems.<k>` or top-level `models.<k>` / `reaction_systems.<k>` {ref}
// mount carries the units its declaration states, exactly as a local one does. Two kinds of path are
// covered, with the precedence the reference-integrity check uses:
// `<System>.<member>` rooted at a top-level model or reaction system (and down
// through its subsystems), which is the same for every component and so is
// built once per document; and `<sub>.<member>` relative to the component's
// own subsystems, added per component by extend, which wins on a collision.
type scopedUnitIndex struct {
	// topLevel maps each top-level-rooted scoped name to its parsed unit; a
	// target with no units, or with units that do not parse, is absent.
	topLevel map[string]Unit
	// loweredEqs: the reference-preserving form of each unit check site whose
	// references reach a unit-bearing definition, by unitSiteKey (esm-spec
	// §9.6.12 "Units"; loweredUnitEquation).
	loweredEqs map[string]loweredUnitEquation
}

// lowered returns the reference-preserving form the load captured for the
// site (lhs, rhs) of the array at container, if that site still holds what the
// load produced; an edited, moved-in or new site has none and is typed as it
// stands.
func (s *scopedUnitIndex) lowered(container string, lhs, rhs Expression) (loweredUnitEquation, bool) {
	if s == nil || s.loweredEqs == nil {
		return loweredUnitEquation{}, false
	}
	le, ok := s.loweredEqs[unitSiteKey(container, lhs, rhs)]
	return le, ok
}

// newScopedUnitIndex builds the top-level part of the index for file, which
// may be nil.
func newScopedUnitIndex(file *ESMFile) *scopedUnitIndex {
	raw := map[string]string{}
	if file != nil {
		for _, name := range sortedKeys(file.Models) {
			m := file.Models[name]
			for vname, v := range m.Variables {
				if v.Units != nil {
					raw[name+"."+vname] = *v.Units
				}
			}
			collectScopedSubsystemUnits(name, m.Subsystems, raw)
		}
		for _, name := range sortedKeys(file.ReactionSystems) {
			rs := file.ReactionSystems[name]
			for sname, sp := range rs.Species {
				if sp.Units != nil {
					raw[name+"."+sname] = *sp.Units
				}
			}
			for pname, p := range rs.Parameters {
				if p.Units != nil {
					raw[name+"."+pname] = *p.Units
				}
			}
			collectScopedSubsystemUnits(name, rs.Subsystems, raw)
		}
	}
	top := make(map[string]Unit, len(raw))
	for name, s := range raw {
		if s == "" {
			continue
		}
		if u, err := ParseUnit(s); err == nil {
			top[name] = u
		}
	}
	idx := &scopedUnitIndex{topLevel: top}
	if file != nil {
		idx.loweredEqs = file.loweredUnitEqs
	}
	return idx
}

// extend adds a component's scoped references to its unit environment env.
// The component's own bare names are never overwritten. A path relative to the
// component's own subsystems occupies its name even when its target has no
// units (or units that do not parse — reported at its own declaration): it
// then shadows a top-level target of the same dotted name and stays unknown,
// so checks that read it are skipped. ix may be nil (no top-level part).
func (ix *scopedUnitIndex) extend(env map[string]Unit, ownSubsystems map[string]any) {
	own := map[string]string{}
	collectScopedSubsystemUnits("", ownSubsystems, own)
	for name, s := range own {
		if _, bound := env[name]; bound || s == "" {
			continue
		}
		if u, err := ParseUnit(s); err == nil {
			env[name] = u
		}
	}
	if ix == nil {
		return
	}
	for name, u := range ix.topLevel {
		if _, shadowed := own[name]; shadowed {
			continue
		}
		if _, bound := env[name]; bound {
			continue
		}
		env[name] = u
	}
}

// addScopedReferenceUnits extends env with the scoped references of a
// component of file (see scopedUnitIndex). Validating a whole document builds
// the index once instead.
func addScopedReferenceUnits(env map[string]Unit, file *ESMFile, ownSubsystems map[string]any) {
	newScopedUnitIndex(file).extend(env, ownSubsystems)
}

// ---------------------------------------------------------------------------
// Constant exponents (esm-spec §4.8.3 `^`)
// ---------------------------------------------------------------------------

// literalExponentRat converts a numeric literal exponent to an exact rational
// exactly as the `^` rule converts a literal exponent (ratFromFloat).
func literalExponentRat(v any) (Rat, bool) {
	if _, isBool := v.(bool); isBool {
		return Rat{}, false
	}
	f, ok := toFloat64(v)
	if !ok {
		return Rat{}, false
	}
	r, err := ratFromFloat(f)
	if err != nil {
		return Rat{}, false
	}
	return r.fix(), true
}

// constantExponentValue is the exact rational value of a CONSTANT-EXPRESSION
// exponent, or false when the exponent is symbolic (esm-spec §4.8.3 `^`). It
// folds a numeric literal; a `const` with no `units`, or with units that are
// dimensionless at exact scale 1; and `+`, `*` (one or more operands), `-`
// (unary negation, or a left fold of two or more) and `/` (exactly two
// operands, nonzero divisor) over constant expressions, nested to any depth.
// Anything else — a variable, an expression containing one, a dimensional or
// scaled (`%`) const, any other operator, a Rat overflow — does not fold.
func constantExponentValue(expr Expression) (Rat, bool) {
	var node ExprNode
	switch e := expr.(type) {
	case ExprNode:
		node = e
	case *ExprNode:
		if e == nil {
			return Rat{}, false
		}
		node = *e
	case string:
		// A name is a variable reference, never a constant.
		return Rat{}, false
	default:
		return literalExponentRat(expr)
	}
	if node.Op == "const" {
		if node.Units != nil {
			u, err := ParseUnit(*node.Units)
			if err != nil || !isPureNumber(&u) {
				return Rat{}, false
			}
		}
		if _, isNode := node.Value.(ExprNode); isNode {
			return Rat{}, false
		}
		if _, isStr := node.Value.(string); isStr {
			return Rat{}, false
		}
		return literalExponentRat(node.Value)
	}
	if len(node.Args) == 0 {
		return Rat{}, false
	}
	vals := make([]Rat, len(node.Args))
	for i, a := range node.Args {
		v, ok := constantExponentValue(a)
		if !ok {
			return Rat{}, false
		}
		vals[i] = v
	}
	switch node.Op {
	case "+":
		acc := Rat{Num: 0, Den: 1}
		for _, v := range vals {
			var ok bool
			if acc, ok = acc.AddChecked(v); !ok {
				return Rat{}, false
			}
		}
		return acc, true
	case "*":
		acc := Rat{Num: 1, Den: 1}
		for _, v := range vals {
			var ok bool
			if acc, ok = acc.MulChecked(v); !ok {
				return Rat{}, false
			}
		}
		return acc, true
	case "-":
		if len(vals) == 1 {
			return Rat{Num: 0, Den: 1}.SubChecked(vals[0])
		}
		acc := vals[0]
		for _, v := range vals[1:] {
			var ok bool
			if acc, ok = acc.SubChecked(v); !ok {
				return Rat{}, false
			}
		}
		return acc, true
	case "/":
		if len(vals) != 2 || vals[1].Num == 0 {
			return Rat{}, false
		}
		// The reciprocal's sign is normalised by newRatChecked.
		return vals[0].MulChecked(Rat{Num: vals[1].Den, Den: vals[1].Num})
	}
	return Rat{}, false
}
