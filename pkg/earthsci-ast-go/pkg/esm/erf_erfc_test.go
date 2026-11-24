// esm-spec §4.2: the `erf` (error function) and `erfc` (complementary error
// function) elementary functions, as evaluated by the binding's standard
// library (`math.Erf` / `math.Erfc`).
//
// The reference values are arithmetic: erf(0.5) = 0.5204998778130465…,
// erf(2) = 0.9953222650189527…, and erfc(10) = 2.0884875837625446…e−45 are
// pinned here and in the shared conformance fixture
// `conformance/scalar_operator_semantics/fixtures/erf_erfc.esm`. Unlike
// `gamma` there is no binding-defined behavior at x ≤ 0: both functions are
// defined for every real argument, with erf(−x) = −erf(x) and
// erfc(−x) = 2 − erfc(x).
package esm

import (
	"math"
	"testing"
)

func TestErfErfcReferenceValues(t *testing.T) {
	cases := []struct {
		op   string
		x    float64
		want float64
	}{
		{"erf", 0.5, 0.5204998778130465},
		{"erf", 1.0, 0.8427007929497148},
		{"erf", 2.0, 0.9953222650189527},
		{"erf", 0.001, 0.0011283787909692363},
		{"erfc", 0.5, 0.4795001221869535},
		{"erfc", 1.0, 0.15729920705028516},
		{"erfc", 10.0, 2.0884875837625446e-45}, // the tail
	}
	for _, c := range cases {
		got := ev(t, c.op, c.x)
		if math.Abs(got-c.want) > 1e-13*math.Abs(c.want) {
			t.Errorf("%s(%v) = %v, want %v", c.op, c.x, got, c.want)
		}
		// And it IS the library function, bit for bit.
		var lib float64
		if c.op == "erf" {
			lib = math.Erf(c.x)
		} else {
			lib = math.Erfc(c.x)
		}
		if got != lib {
			t.Errorf("%s(%v) = %v, library %v", c.op, c.x, got, lib)
		}
	}
}

func TestErfErfcComplementIdentity(t *testing.T) {
	// erf(x) + erfc(x) = 1 in exact arithmetic; the two readings agree to the
	// last ulp where both are finite.
	for _, x := range []float64{0.001, 0.5, 1.0, 2.0, -0.5} {
		if got := ev(t, "erf", x) + ev(t, "erfc", x); math.Abs(got-1.0) > 1e-15 {
			t.Errorf("x=%v: erf+erfc = %v, want 1", x, got)
		}
	}
	// erfc is the numerically safe spelling of the tail: 1 − erfc(10) is
	// exactly 1.0 in doubles while erfc(10) itself is a representable 2.09e−45.
	if got := 1.0 - ev(t, "erfc", 10.0); got != 1.0 {
		t.Errorf("1 - erfc(10) = %v, want 1 (the tail must not round away)", got)
	}
}

func TestErfErfcSymmetry(t *testing.T) {
	// erf is odd and erfc is its even complement.
	for _, x := range []float64{0.5, 1.0, 2.0, 10.0} {
		if got := ev(t, "erf", -x); math.Abs(got+ev(t, "erf", x)) > 1e-15*math.Abs(ev(t, "erf", x)) {
			t.Errorf("x=%v: erf(-x) = %v, want -erf(x) = %v", x, got, -ev(t, "erf", x))
		}
		if got := ev(t, "erfc", -x); math.Abs(got-(2.0-ev(t, "erfc", x))) > 1e-15 {
			t.Errorf("x=%v: erfc(-x) = %v, want 2 - erfc(x) = %v", x, got, 2.0-ev(t, "erfc", x))
		}
	}
}

func TestErfErfcLimitsAndDefinedEverywhere(t *testing.T) {
	// erf → ±1 and erfc → 0 as |x| → ∞; no poles anywhere (unlike gamma).
	// erfc(27) is below 1e-300: the Go library underflows to 0, which is the
	// library value, so the pin is the magnitude, not a specific double.
	if got := ev(t, "erf", 27.0); got != 1.0 {
		t.Errorf("erf(27) = %v, want 1", got)
	}
	if got := ev(t, "erf", -27.0); got != -1.0 {
		t.Errorf("erf(-27) = %v, want -1", got)
	}
	if got := ev(t, "erfc", 27.0); got >= 1e-300 {
		t.Errorf("erfc(27) = %v, want < 1e-300", got)
	}
	if got := ev(t, "erf", 0.0); got != 0.0 {
		t.Errorf("erf(0) = %v, want 0", got)
	}
	if got := ev(t, "erfc", 0.0); got != 1.0 {
		t.Errorf("erfc(0) = %v, want 1", got)
	}
	// Every real argument, including negative ones, is in domain.
	for _, x := range []float64{-10.0, -2.0, -0.5, -0.001} {
		if got := ev(t, "erf", x); math.IsNaN(got) || math.IsInf(got, 0) {
			t.Errorf("erf(%v) = %v, want finite", x, got)
		}
		if got := ev(t, "erfc", x); math.IsNaN(got) || math.IsInf(got, 0) {
			t.Errorf("erfc(%v) = %v, want finite", x, got)
		}
	}
}
