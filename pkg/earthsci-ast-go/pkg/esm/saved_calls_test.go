package esm

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

// What a save writes for a document edited after its load: the calls of what was
// not edited, and every edit. Unedited documents are covered by the shared
// fixtures of tests/conformance/round_trip and tests/conformance/flatten_wire.

const savedCallsOperators = `{
	"outer": {"defines": "outer", "params": ["a"], "body": {"op": "+", "args": [{"op": "apply_operator", "args": [], "name": "half", "bindings": {"a": "a"}}, 1]}},
	"half": {"defines": "half", "params": ["a"], "body": {"op": "*", "args": [0.5, "a"]}},
	"ident": {"defines": "ident", "params": ["a"], "body": "a"},
	"twice": {"defines": "twice", "params": ["a"], "body": {"op": "+", "args": ["a", "a"]}},
	"transposed": {"defines": "transposed", "params": ["a"], "body": {"op": "transpose", "args": ["a"], "perm": [1, 0]}},
	"sized": {"defines": "sized", "params": ["a"], "body": {"op": "*", "args": [2, ` + sizedCallsBounds + `]}},
	"reshaped": {"defines": "reshaped", "params": ["a"], "body": {"op": "*", "args": [2, ` + savedCallsReshape + `]}}
}`

// The parameter a as a range bound and as a reshape extent, where no call may
// stand.
const sizedCallsBounds = `{"op": "faq", "args": [], "output_idx": [], "ranges": {"i": [1, "a"]}, "expr": "i"}`
const savedCallsReshape = `{"op": "reshape", "args": ["y"], "shape": ["a"]}`

func savedCall(name, a string) string {
	return fmt.Sprintf(`{"op": "apply_operator", "args": [], "name": %q, "bindings": {"a": %s}}`, name, a)
}

// scopedCalls is expression, over k, as a coupling transform reads it: over N.o.
func scopedCalls(expression string) string { return strings.ReplaceAll(expression, `"k"`, `"N.o"`) }

// loadSavedCalls loads a document with expression as an equation's right-hand
// side and, over N.o, as a coupling transform.
func loadSavedCalls(t *testing.T, expression string) *ESMFile {
	t.Helper()
	file, err := LoadString(`{
		"esm": "2.7.0", "metadata": {"name": "edited"},
		"models": {
			"M": {
				"variables": {"y": {"type": "unknown"}, "k": {"type": "parameter", "default": 2}},
				"operators": ` + savedCallsOperators + `,
				"equations": [{"lhs": "y", "rhs": ` + expression + `}]
			},
			"N": {"variables": {"o": {"type": "unknown"}}, "equations": [{"lhs": "o", "rhs": 1}]}
		},
		"coupling": [{"type": "variable_map", "from": "N.o", "to": "M.k", "transform": ` + scopedCalls(expression) + `}]
	}`)
	if err != nil {
		t.Fatal(err)
	}
	return file
}

// requireSaved checks that both places loadSavedCalls puts the expression in are
// saved as want is, beside every definition.
func requireSaved(t *testing.T, file *ESMFile, want string) {
	t.Helper()
	saved, err := ToJSON(file)
	if err != nil {
		t.Fatal(err)
	}
	if result, err := validateJSONSchema(saved); err != nil {
		t.Fatal(err)
	} else if !result.IsValid {
		t.Fatal(result.SchemaErrors)
	}
	var doc struct {
		Models map[string]struct {
			Operators any
			Equations []struct{ RHS any }
		}
		Coupling []struct{ Transform any }
	}
	if err := json.Unmarshal([]byte(saved), &doc); err != nil {
		t.Fatal(err)
	}
	m := doc.Models["M"]
	for what, pair := range map[string][2]any{
		"right-hand side": {m.Equations[0].RHS, want},
		"transform":       {doc.Coupling[0].Transform, scopedCalls(want)},
		"operators":       {m.Operators, savedCallsOperators},
	} {
		var wanted any
		if err := json.Unmarshal([]byte(pair[1].(string)), &wanted); err != nil {
			t.Fatal(err)
		}
		if got, want := vmCanonJSON(t, pair[0]), vmCanonJSON(t, wanted); got != want {
			t.Errorf("saved %s\n got %s\nwant %s", what, got, want)
		}
	}
}

func TestSavedCallsBesideAndInsideAnEdit(t *testing.T) {
	expression := `{"op": "+", "args": [%s, %s, ` + savedCall("ident", "3") + `, %s]}`
	half := savedCall("half", `"k"`)
	original := fmt.Sprintf(expression, half,
		savedCall("half", savedCall("ident", `"k"`)), savedCall("transposed", `"k"`))
	file := loadSavedCalls(t, original)
	requireSaved(t, file, original)
	for _, root := range []Expression{
		file.Models["M"].Equations[0].RHS,
		file.Coupling[0].(VariableMapCoupling).Transform,
	} {
		args := root.(ExprNode).Args
		args[1].(ExprNode).Args[0] = 0.25
		perm := args[3].(ExprNode).Perm
		perm[0], perm[1] = perm[1], perm[0]
	}
	requireSaved(t, file, fmt.Sprintf(expression, half,
		`{"op": "*", "args": [0.25, `+savedCall("ident", `"k"`)+`]}`,
		`{"op": "transpose", "args": ["k"], "perm": [0, 1]}`))
}

func TestSavedCallsSharedExpansion(t *testing.T) {
	nested := `"k"`
	for range 10 {
		nested = savedCall("twice", nested)
	}
	requireSaved(t, loadSavedCalls(t, nested), nested)
}

// Build the shared tree directly: LoadString itself decodes through JSON,
// which would duplicate every repeated operand before the save is tested.
func TestSavedCallsDeepSharedExpansion(t *testing.T) {
	file := loadSavedCalls(t, savedCall("twice", `"k"`))
	build := func(name string) (any, string) {
		var expr, ref any = name, name
		var call string
		for range 36 {
			node := map[string]any{
				"op": "apply_operator", "args": []any{}, "name": "twice",
				"bindings": map[string]any{"a": ref},
			}
			ref, call = node, callText(node)
			expr = ExprNode{Op: "+", Args: []any{expr, expr}, origin: &templateOrigin{Call: call}}
		}
		return expr, call
	}
	rhs, nested := build("k")
	file.Models["M"].Equations[0].RHS = rhs
	vm := file.Coupling[0].(VariableMapCoupling)
	vm.Transform, _ = build("N.o")
	file.Coupling[0] = vm
	requireSaved(t, file, nested)
}

func TestSavedCallsWhereNoCallMayStand(t *testing.T) {
	for _, tc := range []struct{ name, operand, size, expanded string }{
		{"sized", sizedCallsBounds, savedCall("ident", "3"), "3"},
		{"sized", sizedCallsBounds, savedCall("twice", "3"), `{"op": "+", "args": [3, 3]}`},
		{"reshaped", savedCallsReshape, "3", "3"},
	} {
		file := loadSavedCalls(t, savedCall(tc.name, tc.size))
		for _, root := range []Expression{
			file.Models["M"].Equations[0].RHS,
			file.Coupling[0].(VariableMapCoupling).Transform,
		} {
			root.(ExprNode).Args[0] = 4.0
		}
		bounds := strings.ReplaceAll(tc.operand, `"a"`, tc.expanded)
		requireSaved(t, file, `{"op": "*", "args": [4, `+bounds+`]}`)
	}
}

func TestSavedCallsArrayArgument(t *testing.T) {
	call := savedCall("half", `{"op":"faq","args":[],"ranges":{"i":{"from":"lev"}},"output_idx":["i"],"expr":"i"}`)
	requireSaved(t, loadSavedCalls(t, call), call)
}

func TestSavedCallsNestedArrayAfterEdit(t *testing.T) {
	const array = `{"op":"faq","args":[],"output_idx":["i"],"ranges":{"i":{"from":"lev"}},"expr":"i"}`
	file := loadSavedCalls(t, savedCall("outer", array))
	file.Models["M"].Equations[0].RHS.(ExprNode).Args[1] = 2
	file.Coupling[0].(VariableMapCoupling).Transform.(ExprNode).Args[1] = 2
	requireSaved(t, file, `{"op":"+","args":[`+savedCall("half", array)+`,2]}`)
}
