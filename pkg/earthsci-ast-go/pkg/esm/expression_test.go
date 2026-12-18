package esm

import (
	"math"
	"reflect"
	"testing"
)

func TestFreeVariables(t *testing.T) {
	tests := []struct {
		name     string
		expr     Expression
		expected map[string]bool
	}{
		{
			name:     "number literal",
			expr:     5.0,
			expected: map[string]bool{},
		},
		{
			name:     "single variable",
			expr:     "x",
			expected: map[string]bool{"x": true},
		},
		{
			name: "addition with variables",
			expr: ExprNode{
				Op:   "+",
				Args: []any{"x", "y"},
			},
			expected: map[string]bool{"x": true, "y": true},
		},
		{
			name: "complex expression",
			expr: ExprNode{
				Op: "*",
				Args: []any{
					ExprNode{Op: "+", Args: []any{"x", 1.0}},
					"y",
				},
			},
			expected: map[string]bool{"x": true, "y": true},
		},
		{
			name: "derivative with wrt",
			expr: ExprNode{
				Op:   "D",
				Args: []any{"x"},
				Wrt:  stringPtr("t"),
			},
			expected: map[string]bool{"x": true, "t": true},
		},
		{
			name: "gradient with dim",
			expr: ExprNode{
				Op:   "grad",
				Args: []any{"u"},
				Dim:  stringPtr("x"),
			},
			expected: map[string]bool{"u": true, "x": true},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			result := FreeVariables(tt.expr)
			if !reflect.DeepEqual(result, tt.expected) {
				t.Errorf("FreeVariables() = %v, expected %v", result, tt.expected)
			}
		})
	}
}

func TestContains(t *testing.T) {
	expr := ExprNode{
		Op: "*",
		Args: []any{
			ExprNode{Op: "+", Args: []any{"x", 1.0}},
			"y",
		},
	}

	tests := []struct {
		varName  string
		expected bool
	}{
		{"x", true},
		{"y", true},
		{"z", false},
	}

	for _, tt := range tests {
		t.Run(tt.varName, func(t *testing.T) {
			result := Contains(expr, tt.varName)
			if result != tt.expected {
				t.Errorf("Contains(%s) = %v, expected %v", tt.varName, result, tt.expected)
			}
		})
	}
}

func TestSimplify(t *testing.T) {
	tests := []struct {
		name     string
		expr     Expression
		expected Expression
	}{
		{
			name:     "number literal unchanged",
			expr:     5.0,
			expected: 5.0,
		},
		{
			name:     "variable unchanged",
			expr:     "x",
			expected: "x",
		},
		{
			name:     "constant addition",
			expr:     ExprNode{Op: "+", Args: []any{2.0, 3.0}},
			expected: 5.0,
		},
		{
			name:     "addition with zero",
			expr:     ExprNode{Op: "+", Args: []any{"x", 0.0}},
			expected: "x",
		},
		{
			name:     "zero plus variable",
			expr:     ExprNode{Op: "+", Args: []any{0.0, "x"}},
			expected: "x",
		},
		{
			name:     "addition all zeros",
			expr:     ExprNode{Op: "+", Args: []any{0.0, 0.0, 0.0}},
			expected: 0.0,
		},
		{
			name:     "multiplication with one",
			expr:     ExprNode{Op: "*", Args: []any{"x", 1.0}},
			expected: "x",
		},
		{
			name:     "multiplication with zero",
			expr:     ExprNode{Op: "*", Args: []any{"x", 0.0}},
			expected: 0.0,
		},
		{
			name:     "constant multiplication",
			expr:     ExprNode{Op: "*", Args: []any{2.0, 3.0}},
			expected: 6.0,
		},
		{
			name:     "overflowed product followed by zero stays unfolded",
			expr:     ExprNode{Op: "*", Args: []any{1e308, 1e308, 0.0}},
			expected: ExprNode{Op: "*", Args: []any{1e308, 1e308, 0.0}},
		},
		{
			name:     "subtraction with zero",
			expr:     ExprNode{Op: "-", Args: []any{"x", 0.0}},
			expected: "x",
		},
		{
			name:     "constant subtraction",
			expr:     ExprNode{Op: "-", Args: []any{5.0, 2.0}},
			expected: 3.0,
		},
		{
			name:     "division by one",
			expr:     ExprNode{Op: "/", Args: []any{"x", 1.0}},
			expected: "x",
		},
		{
			name:     "zero divided by something",
			expr:     ExprNode{Op: "/", Args: []any{0.0, "x"}},
			expected: 0.0,
		},
		{
			name:     "constant division",
			expr:     ExprNode{Op: "/", Args: []any{6.0, 2.0}},
			expected: 3.0,
		},
		{
			name:     "power of zero",
			expr:     ExprNode{Op: "^", Args: []any{"x", 0.0}},
			expected: 1.0,
		},
		{
			name:     "power of one",
			expr:     ExprNode{Op: "^", Args: []any{"x", 1.0}},
			expected: "x",
		},
		{
			name:     "one to any power",
			expr:     ExprNode{Op: "^", Args: []any{1.0, "x"}},
			expected: 1.0,
		},
		{
			name:     "zero to positive power",
			expr:     ExprNode{Op: "^", Args: []any{0.0, 2.0}},
			expected: 0.0,
		},
		{
			name:     "constant exponentiation",
			expr:     ExprNode{Op: "^", Args: []any{2.0, 3.0}},
			expected: 8.0,
		},
		{
			name: "nested simplification",
			expr: ExprNode{
				Op: "+",
				Args: []any{
					ExprNode{Op: "*", Args: []any{"x", 1.0}}, // simplifies to x
					0.0,                                      // removed
				},
			},
			expected: "x",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			result := Simplify(tt.expr)
			if !reflect.DeepEqual(result, tt.expected) {
				t.Errorf("Simplify() = %v, expected %v", result, tt.expected)
			}
		})
	}
}

func TestEvaluate(t *testing.T) {
	bindings := map[string]float64{
		"x": 2.0,
		"y": 3.0,
		"z": 4.0,
	}

	tests := []struct {
		name      string
		expr      Expression
		expected  float64
		expectErr bool
	}{
		{
			name:     "number literal",
			expr:     5.0,
			expected: 5.0,
		},
		{
			name:     "integer literal",
			expr:     5,
			expected: 5.0,
		},
		{
			name:     "variable lookup",
			expr:     "x",
			expected: 2.0,
		},
		{
			name:      "unbound variable",
			expr:      "unknown",
			expectErr: true,
		},
		{
			name:     "addition",
			expr:     ExprNode{Op: "+", Args: []any{"x", "y"}},
			expected: 5.0,
		},
		{
			name:     "subtraction",
			expr:     ExprNode{Op: "-", Args: []any{"x", "y"}},
			expected: -1.0,
		},
		{
			name:     "unary minus",
			expr:     ExprNode{Op: "-", Args: []any{"x"}},
			expected: -2.0,
		},
		{
			name:     "multiplication",
			expr:     ExprNode{Op: "*", Args: []any{"x", "y"}},
			expected: 6.0,
		},
		{
			name:     "division",
			expr:     ExprNode{Op: "/", Args: []any{"y", "x"}},
			expected: 1.5,
		},
		{
			name:     "exponentiation",
			expr:     ExprNode{Op: "^", Args: []any{"x", "y"}},
			expected: 8.0, // 2^3
		},
		{
			name:     "exponential function",
			expr:     ExprNode{Op: "exp", Args: []any{1.0}},
			expected: math.E,
		},
		{
			name:     "natural logarithm",
			expr:     ExprNode{Op: "log", Args: []any{math.E}},
			expected: 1.0,
		},
		{
			name:      "log of non-positive",
			expr:      ExprNode{Op: "log", Args: []any{0.0}},
			expectErr: true,
		},
		{
			name:     "square root",
			expr:     ExprNode{Op: "sqrt", Args: []any{4.0}},
			expected: 2.0,
		},
		{
			name:      "sqrt of negative",
			expr:      ExprNode{Op: "sqrt", Args: []any{-1.0}},
			expectErr: true,
		},
		{
			name:     "absolute value",
			expr:     ExprNode{Op: "abs", Args: []any{-3.0}},
			expected: 3.0,
		},
		{
			name:     "sine",
			expr:     ExprNode{Op: "sin", Args: []any{0.0}},
			expected: 0.0,
		},
		{
			name:     "cosine",
			expr:     ExprNode{Op: "cos", Args: []any{0.0}},
			expected: 1.0,
		},
		{
			name:     "tangent",
			expr:     ExprNode{Op: "tan", Args: []any{0.0}},
			expected: 0.0,
		},
		{
			name:     "sign positive",
			expr:     ExprNode{Op: "sign", Args: []any{5.0}},
			expected: 1.0,
		},
		{
			name:     "sign negative",
			expr:     ExprNode{Op: "sign", Args: []any{-5.0}},
			expected: -1.0,
		},
		{
			name:     "sign zero",
			expr:     ExprNode{Op: "sign", Args: []any{0.0}},
			expected: 0.0,
		},
		{
			name: "complex expression",
			expr: ExprNode{
				Op: "+",
				Args: []any{
					ExprNode{Op: "*", Args: []any{"x", "y"}}, // 2 * 3 = 6
					1.0,
				},
			},
			expected: 7.0,
		},
		{
			name:     "n-ary addition",
			expr:     ExprNode{Op: "+", Args: []any{"x", "y", "z"}},
			expected: 9.0, // 2 + 3 + 4
		},
		{
			name:     "n-ary multiplication",
			expr:     ExprNode{Op: "*", Args: []any{"x", "y", 2.0}},
			expected: 12.0, // 2 * 3 * 2
		},
		// n-ary min/max (esm-spec §4.2 — arity ≥ 2; esm-2is)
		{
			name:     "n-ary min",
			expr:     ExprNode{Op: "min", Args: []any{"x", "y", "z"}},
			expected: 2.0, // min(2, 3, 4)
		},
		{
			name:     "n-ary max",
			expr:     ExprNode{Op: "max", Args: []any{"x", "y", "z"}},
			expected: 4.0, // max(2, 3, 4)
		},
		{
			name:     "binary min",
			expr:     ExprNode{Op: "min", Args: []any{"x", 5.0}},
			expected: 2.0,
		},
		{
			name:     "binary max",
			expr:     ExprNode{Op: "max", Args: []any{"x", 5.0}},
			expected: 5.0,
		},
		{
			name:      "min single arg rejected",
			expr:      ExprNode{Op: "min", Args: []any{"x"}},
			expectErr: true,
		},
		{
			name:      "max single arg rejected",
			expr:      ExprNode{Op: "max", Args: []any{"x"}},
			expectErr: true,
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			result, err := Evaluate(tt.expr, bindings)

			if tt.expectErr {
				if err == nil {
					t.Errorf("Evaluate() expected error but got none")
				}
				return
			}

			if err != nil {
				t.Errorf("Evaluate() unexpected error: %v", err)
				return
			}

			if math.Abs(result-tt.expected) > 1e-10 {
				t.Errorf("Evaluate() = %v, expected %v", result, tt.expected)
			}
		})
	}
}

// Unified op-spec table (task 5): folding now covers the same ops the
// evaluator does, including min/max/floor/ceil and the `**` alias, which the
// old drifted folding table left untouched.
func TestSimplifyFoldsExtendedOps(t *testing.T) {
	cases := []struct {
		name string
		expr Expression
		want Expression
	}{
		{"min folds", ExprNode{Op: "min", Args: []any{2.0, 3.0}}, 2.0},
		{"max folds", ExprNode{Op: "max", Args: []any{2.0, 3.0}}, 3.0},
		{"floor folds", ExprNode{Op: "floor", Args: []any{2.7}}, 2.0},
		{"ceil folds", ExprNode{Op: "ceil", Args: []any{2.1}}, 3.0},
		{"** alias folds", ExprNode{Op: "**", Args: []any{2.0, 3.0}}, 8.0},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			got := Simplify(c.expr)
			if !reflect.DeepEqual(got, c.want) {
				t.Errorf("Simplify() = %v (%T), want %v (%T)", got, got, c.want, c.want)
			}
		})
	}
}

// The §4.2 evaluable core carries `pow` beside `^` and the `false` literal
// beside `true`; each evaluates, and each folds, to the value every other
// binding gives it.
func TestEvaluatePowAndBooleanLiterals(t *testing.T) {
	cases := []struct {
		name string
		expr Expression
		want float64
	}{
		{"pow is ^", ExprNode{Op: "pow", Args: []any{"x", 3.0}}, 8.0},
		{"true is 1", ExprNode{Op: "true", Args: []any{}}, 1.0},
		{"false is 0", ExprNode{Op: "false", Args: []any{}}, 0.0},
		{"false selects the else branch", ExprNode{Op: "ifelse", Args: []any{
			ExprNode{Op: "false", Args: []any{}}, 2.0, 3.0}}, 3.0},
		{"not false", ExprNode{Op: "not", Args: []any{ExprNode{Op: "false", Args: []any{}}}}, 1.0},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			got, err := Evaluate(c.expr, map[string]float64{"x": 2.0})
			if err != nil {
				t.Fatalf("Evaluate() error: %v", err)
			}
			if got != c.want {
				t.Errorf("Evaluate() = %v, want %v", got, c.want)
			}
		})
	}
	if got := Simplify(ExprNode{Op: "pow", Args: []any{2.0, 3.0}}); !reflect.DeepEqual(got, 8.0) {
		t.Errorf("Simplify(pow(2, 3)) = %v, want 8", got)
	}
	if _, err := Evaluate(ExprNode{Op: "pow", Args: []any{2.0}}, nil); err == nil {
		t.Error("pow with one operand must be an arity error")
	}
}

// Strict numeric coercion (task 6): a variable literally named "0" is a symbol,
// never the number zero, so identity elimination must not drop it.
func TestSimplifyStrictNumericCoercion(t *testing.T) {
	expr := ExprNode{Op: "+", Args: []any{"0", "x"}}
	got := Simplify(expr)
	want := ExprNode{Op: "+", Args: []any{"0", "x"}}
	if !reflect.DeepEqual(got, want) {
		t.Errorf("Simplify(+(\"0\",x)) = %v, want %v (string \"0\" must not fold as zero)", got, want)
	}
}

// Domain-violating constants are left unfolded (folding treats an evaluator
// error as "cannot fold") rather than folded to NaN.
func TestSimplifyLeavesDomainErrorsUnfolded(t *testing.T) {
	expr := ExprNode{Op: "log", Args: []any{-1.0}}
	got := Simplify(expr)
	if !reflect.DeepEqual(got, expr) {
		t.Errorf("Simplify(log(-1)) = %v, want unchanged %v", got, expr)
	}
}

// Helper function for tests
func stringPtr(s string) *string {
	return &s
}

// n-ary `+` and `*` are the left fold over args in the order written, seeded
// with the first operand (esm-spec §4.2): the order and the seed are part of
// the value.
func TestEvaluateNaryLeftFold(t *testing.T) {
	vars := map[string]float64{"big": 1e16, "nbig": -1e16, "one": 1, "nz": math.Copysign(0, -1)}
	cases := []struct {
		name string
		expr Expression
		want float64
	}{
		{"cancel first", ExprNode{Op: "+", Args: []any{"big", "nbig", "one"}}, 1},
		{"absorb first", ExprNode{Op: "+", Args: []any{"big", "one", "nbig"}}, 0},
		{"literals fold in order", ExprNode{Op: "+", Args: []any{1e16, -1e16, 1.0}}, 1},
		{"tenths", ExprNode{Op: "+", Args: []any{0.1, 0.2, 0.3}}, 0.6000000000000001},
		{"product", ExprNode{Op: "*", Args: []any{0.1, 3.0, 0.3}}, 0.09000000000000001},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			got, err := Evaluate(c.expr, vars)
			if err != nil {
				t.Fatalf("Evaluate() error: %v", err)
			}
			if got != c.want {
				t.Errorf("Evaluate() = %v, want %v", got, c.want)
			}
		})
	}
	for _, args := range [][]any{{"nz"}, {"nz", "nz"}} {
		got, err := Evaluate(ExprNode{Op: "+", Args: args}, vars)
		if err != nil || got != 0 || !math.Signbit(got) {
			t.Errorf("+%v = %v (err %v), want -0.0", args, got, err)
		}
	}
}

// Division is IEEE binary64 (esm-spec §11.3.1): a zero denominator gives a
// signed infinity or NaN rather than an error, and folding leaves such a node
// as written because no literal can carry the result.
func TestEvaluateDivisionByZeroIsIEEE(t *testing.T) {
	vars := map[string]float64{"x": 2, "zero": 0, "nz": math.Copysign(0, -1)}
	cases := []struct {
		name string
		args []any
		want float64
	}{
		{"positive over zero", []any{"x", "zero"}, math.Inf(1)},
		{"positive over negative zero", []any{"x", "nz"}, math.Inf(-1)},
		{"zero over zero", []any{"zero", "zero"}, math.NaN()},
	}
	for _, c := range cases {
		node := ExprNode{Op: "/", Args: c.args}
		got, err := Evaluate(node, vars)
		if err != nil || math.Float64bits(got) != math.Float64bits(c.want) && !(math.IsNaN(got) && math.IsNaN(c.want)) {
			t.Errorf("%s: got %v (err %v), want %v", c.name, got, err, c.want)
		}
	}
	literal := ExprNode{Op: "/", Args: []any{1.0, 0.0}}
	if got := Simplify(literal); !reflect.DeepEqual(got, literal) {
		t.Errorf("Simplify(1/0) = %#v, want the node unfolded", got)
	}
}
