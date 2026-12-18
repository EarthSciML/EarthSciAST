package esm

import (
	"math"
	"testing"
)

// An n-ary `-` is the left fold of binary subtraction in the order written
// (esm-spec §4.2): (1e16 - 1e16) - 1 is -1, (1e16 - 1) - 1e16 is 0.
func TestNaryMinusIsTheLeftFold(t *testing.T) {
	env := map[string]float64{"c": 1e16, "a": 1}
	for _, tc := range []struct {
		args []any
		want float64
	}{
		{[]any{"c", "c", "a"}, -1},
		{[]any{"c", "a", "c"}, 0},
		{[]any{10.0, 3.0, 2.0}, 5},
		{[]any{"a"}, -1},
	} {
		got, err := Evaluate(ExprNode{Op: "-", Args: tc.args}, env)
		if err != nil {
			t.Fatalf("-%v: %v", tc.args, err)
		}
		if got != tc.want || math.Signbit(got) != math.Signbit(tc.want) {
			t.Errorf("-%v = %v, want %v", tc.args, got, tc.want)
		}
	}
}

// The coefficient walk of esm-spec §4.3.1.1 reads the canonical form of the
// index argument.
func TestCoefficientWalkEdgeForms(t *testing.T) {
	node := func(op string, args ...any) ExprNode { return ExprNode{Op: op, Args: args} }
	k := "k"
	for _, tc := range []struct {
		name   string
		e      any
		affine bool
		coef   int64
	}{
		{"1*k", node("*", int64(1), k), true, 1},
		{"(k+k)-k", node("-", node("+", k, k), k), true, 1},
		{"+(k,-1,0)", node("+", k, int64(-1), int64(0)), true, 1},
		{"-(-(k))", node("-", node("-", k)), true, 1},
		{"-(k,1,0)", node("-", k, int64(1), int64(0)), true, 1},
		{"-k", node("-", k), true, -1},
		{"2*3*k", node("*", int64(2), int64(3), k), true, 6},
		{"p*k", node("*", "p", k), false, 0},
		{"k*k", node("*", k, k), false, 0},
		{"overflow", node("*", int64(math.MaxInt64), int64(2), k), false, 0},
	} {
		a, ok := structuralAffineInSym(tc.e, k, map[string]symBounds{})
		if ok != tc.affine || (ok && a.coef != tc.coef) {
			t.Errorf("%s: affine=%v coef=%d, want affine=%v coef=%d", tc.name, ok, a.coef, tc.affine, tc.coef)
		}
	}
}
