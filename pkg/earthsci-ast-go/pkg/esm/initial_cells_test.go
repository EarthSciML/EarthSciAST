package esm

import (
	"errors"
	"testing"
)

// Two explicit initial conditions of one unknown conflict where they set the
// same cell (esm-spec §11.4.3).
func TestInitialConditionsConflictPerCell(t *testing.T) {
	const dir = "../../../../tests/conformance/ic_system/fixtures/"
	flattened := func(name string) (*FlattenedSystem, error) {
		file, err := LoadPath(dir + name)
		if err != nil {
			t.Fatal(err)
		}
		return Flatten(file)
	}
	flat, err := flattened("disjoint_faq.esm")
	if err != nil {
		t.Fatalf("separate cells: %v", err)
	}
	if len(flat.FieldICs) != 2 {
		t.Errorf("got %d initial conditions, want 2", len(flat.FieldICs))
	}
	var conflict *ConflictingDerivativeError
	if _, err := flattened("overlapping_faq.esm"); !errors.As(err, &conflict) {
		t.Errorf("the same cell: got %v, want a ConflictingDerivativeError", err)
	}
}

func TestInitialValuesMeet(t *testing.T) {
	over := func(r any) Expression {
		return ExprNode{Op: "faq", OutputIdx: []any{"i"}, Ranges: map[string]any{"i": r}, Expr: "i"}
	}
	ints := func(v ...int64) []any {
		out := make([]any, len(v))
		for i, x := range v {
			out[i] = x
		}
		return out
	}
	for _, c := range []struct {
		a, b any
		meet bool
	}{
		{ints(1, 2, 3), ints(2, 2, 4), false},
		{ints(1, 2, 3), ints(3, 4), true},
		{ints(4, -1, 1), ints(2, 2), true},
		{ints(1, 1), ints(2, 3), false},
		{ints(2, 1), ints(1, 4), false},
		{map[string]any{"from": "rows"}, ints(2, 2), true},
	} {
		if initialValuesMeet(over(c.a), over(c.b)) != c.meet || initialValuesMeet(over(c.b), over(c.a)) != c.meet {
			t.Errorf("%v and %v: want %v", c.a, c.b, c.meet)
		}
	}
}
