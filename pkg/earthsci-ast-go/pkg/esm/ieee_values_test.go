// esm-spec §4.2: a pole, an overflow or an operand outside a function's domain
// evaluates to the IEEE 754 / C99 Annex F value, never an error.
package esm

import (
	"math"
	"testing"
)

func TestEvaluateIEEEValuesAtPolesAndOutsideTheDomain(t *testing.T) {
	inf, nan := math.Inf(1), math.NaN()
	cases := []struct {
		op   string
		args []any
		want float64
	}{
		{"/", []any{1.0, 0.0}, inf},
		{"/", []any{-1.0, 0.0}, -inf},
		{"/", []any{0.0, 0.0}, nan},
		{"log", []any{0.0}, -inf},
		{"log", []any{-1.0}, nan},
		{"log10", []any{0.0}, -inf},
		{"log10", []any{-1.0}, nan},
		{"sqrt", []any{-1.0}, nan},
		{"exp", []any{1000.0}, inf},
		{"sin", []any{inf}, nan},
		{"^", []any{0.0, -1.0}, inf},
		{"^", []any{-1.0, 0.5}, nan},
		{"^", []any{-1.0, inf}, 1},
		{"^", []any{nan, 0.0}, 1},
		{"^", []any{10.0, 400.0}, inf},
	}
	for _, c := range cases {
		got, err := Evaluate(ExprNode{Op: c.op, Args: c.args}, nil)
		if err != nil {
			t.Errorf("%s%v: %v", c.op, c.args, err)
			continue
		}
		if math.Float64bits(got) != math.Float64bits(c.want) && !(math.IsNaN(got) && math.IsNaN(c.want)) {
			t.Errorf("%s%v = %v, want %v", c.op, c.args, got, c.want)
		}
	}
	// A constant whose value is not finite is left unfolded: no literal spells it.
	if _, ok := Simplify(ExprNode{Op: "log", Args: []any{0.0}}).(ExprNode); !ok {
		t.Errorf("log(0) folded to a literal")
	}
}
