// esm-spec §4.2: the `gamma` (Γ(x)) and `loggamma` (ln|Γ(x)|) elementary
// functions, as evaluated by the binding's standard library (`math.Gamma` /
// `math.Lgamma`).
//
// The reference values are arithmetic: Γ(0.5) = √π, Γ(5) = 24, Γ(10.3) and
// loggamma(200) = ln(199!) are pinned here and in the shared conformance
// fixture `conformance/scalar_operator_semantics/fixtures/gamma_loggamma.esm`.
// The pole / negative-argument behavior at x ≤ 0 is binding-defined by the
// spec, so those pins live HERE (per binding), not in the shared fixture.
package esm

import (
	"math"
	"testing"
)

// ev is the public scalar evaluator on a literal-only expression.
func ev(t *testing.T, op string, x float64) float64 {
	t.Helper()
	v, err := Evaluate(ExprNode{Op: op, Args: []any{x}}, nil)
	if err != nil {
		t.Fatalf("%s(%v): %v", op, x, err)
	}
	return v
}

func TestGammaLogGammaReferenceValues(t *testing.T) {
	cases := []struct {
		op   string
		x    float64
		want float64
	}{
		{"gamma", 0.5, 1.7724538509055159},   // √π
		{"gamma", 5.0, 24.0},                 // 4!
		{"gamma", 0.001, 999.4237724845956},  // ≈ 1000 − γ
		{"gamma", 10.3, 716430.6890623764},   // Γ(10.3)
		{"loggamma", 0.5, 0.5723649429247001},
		{"loggamma", 1.0, 0.0},
		{"loggamma", 200.0, 857.9336698258574}, // ln(199!)
	}
	for _, c := range cases {
		got := ev(t, c.op, c.x)
		if math.Abs(got-c.want) > 1e-13*math.Abs(c.want) {
			t.Errorf("%s(%v) = %v, want %v", c.op, c.x, got, c.want)
		}
		// And it IS the library function, bit for bit on positive arguments.
		var lib float64
		if c.op == "gamma" {
			lib = math.Gamma(c.x)
		} else {
			lg, _ := math.Lgamma(c.x)
			lib = lg
		}
		if got != lib {
			t.Errorf("%s(%v) = %v, library %v", c.op, c.x, got, lib)
		}
	}
}

func TestGammaLogGammaRatioIdentity(t *testing.T) {
	// Γ(x+a)/Γ(x) = exp(loggamma(x+a) − loggamma(x)), the CAM MG2 spelling:
	// the ratio is computed in log space so it neither overflows nor
	// underflows where the direct quotient would.
	a := 2.5
	for _, x := range []float64{0.001, 0.1, 0.5, 1.0, 2.0, 5.0, 10.0} {
		ratio := math.Exp(ev(t, "loggamma", x+a) - ev(t, "loggamma", x))
		direct := ev(t, "gamma", x+a) / ev(t, "gamma", x)
		if math.Abs(ratio-direct) > 1e-13*math.Abs(direct) {
			t.Errorf("x=%v: ratio %v vs direct %v", x, ratio, direct)
		}
	}
}

func TestGammaLogGammaPolesAreNotFinite(t *testing.T) {
	// At a non-positive integer both functions have a pole; the spec leaves
	// the exact result binding-defined, but it must not be a finite number.
	for _, x := range []float64{0.0, -1.0, -2.0} {
		g := ev(t, "gamma", x)
		lg := ev(t, "loggamma", x)
		if !math.IsInf(g, 0) && !math.IsNaN(g) {
			t.Errorf("gamma(%v) = %v must be non-finite", x, g)
		}
		if !math.IsInf(lg, 0) && !math.IsNaN(lg) {
			t.Errorf("loggamma(%v) = %v must be non-finite", x, lg)
		}
	}
}

func TestGammaLogGammaNegativeNonIntegers(t *testing.T) {
	// Γ is finite and sign-alternating on negative non-integers, and the
	// library evaluates both functions there; loggamma drops the sign.
	if got := ev(t, "gamma", -0.5); got != math.Gamma(-0.5) {
		t.Errorf("gamma(-0.5) = %v, library %v", got, math.Gamma(-0.5))
	}
	lg, _ := math.Lgamma(-0.5)
	if got := ev(t, "loggamma", -0.5); got != lg {
		t.Errorf("loggamma(-0.5) = %v, library %v", got, lg)
	}
	if got := ev(t, "gamma", -0.5); math.Abs(got+3.5449077018110318) > 1e-13 {
		t.Errorf("gamma(-0.5) = %v, want -2√π", got)
	}
	if got := ev(t, "loggamma", -0.5); math.Abs(got-1.2655121234846454) > 1e-13 {
		t.Errorf("loggamma(-0.5) = %v, want ln|Γ(-0.5)|", got)
	}
}

func TestGammaLogGammaDimensionedArgumentIsError(t *testing.T) {
	// esm-spec §4.8.3: gamma/loggamma are strict transcendentals — a
	// dimensioned argument is a provable mismatch. (The scale behavior is
	// pinned exhaustively by transcendental_scale_test.go; this is the
	// evaluator-facing spot check.)
	env, bad := BuildUnitEnv(map[string]string{"x": "m"})
	if len(bad) != 0 {
		t.Fatalf("unit m did not parse: %v", bad)
	}
	for _, op := range []string{"gamma", "loggamma"} {
		if _, err := PropagateDimension(ExprNode{Op: op, Args: []any{"x"}}, env); err == nil {
			t.Errorf("%s(x [m]) must be refused", op)
		}
	}
	env, bad = BuildUnitEnv(map[string]string{"x": "1"})
	if len(bad) != 0 {
		t.Fatalf("unit 1 did not parse: %v", bad)
	}
	for _, op := range []string{"gamma", "loggamma"} {
		if _, err := PropagateDimension(ExprNode{Op: op, Args: []any{"x"}}, env); err != nil {
			t.Errorf("%s(x [1]) must be accepted: %v", op, err)
		}
	}
}
