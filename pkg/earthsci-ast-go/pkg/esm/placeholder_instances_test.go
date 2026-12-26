package esm

import (
	"encoding/json"
	"testing"
)

// placeholder_instances_test.go: what `_var` stands for (esm-spec §6.4).

func jsonD(name string) map[string]any {
	return map[string]any{"op": "D", "args": []any{name}, "wrt": "t"}
}

func jsonOp(op string, args ...any) map[string]any {
	return map[string]any{"op": op, "args": args}
}

func jsonOverCells(body any) map[string]any {
	return map[string]any{
		"op": "faq", "args": []any{}, "expr": body,
		"output_idx": []any{"i"}, "ranges": map[string]any{"i": []any{1, 2}},
	}
}

func jsonEquation(lhs, rhs any) map[string]any {
	return map[string]any{"lhs": lhs, "rhs": rhs}
}

func flattenDocument(t *testing.T, document any) (*FlattenedSystem, error) {
	t.Helper()
	raw, err := json.Marshal(document)
	if err != nil {
		t.Fatal(err)
	}
	file, err := LoadString(string(raw))
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	return Flatten(file)
}

func variableNames(table []FlattenedVariable) []string {
	names := []string{}
	for _, v := range table {
		names = append(names, v.Name)
	}
	return names
}

// `_var` stands for the ODE states of the target only (esm-spec §6.4). It used
// to stand for an algebraic unknown too: the operator then wrote a second
// equation for it, refused with `equation_count_mismatch`. And for an arrayed
// observed, which is in StateVariables as well: `m[i] = i a` silently became
// `D(m) = i a + u m`.
func TestPlaceholderStandsForODEStatesOnly(t *testing.T) {
	for name, tc := range map[string]struct {
		variable            string
		declaration         map[string]any
		equation            map[string]any
		algebraic, observed []string
	}{
		"algebraic unknown": {
			"h", map[string]any{"type": "unknown", "default": 1.0},
			jsonEquation(0, jsonOp("-", "h", "a")),
			[]string{"Chem.h"}, []string{},
		},
		"arrayed observed": {
			"m", map[string]any{"type": "unknown", "shape": []any{"x"}},
			jsonEquation(jsonOverCells(jsonOp("index", "m", "i")), jsonOverCells(jsonOp("*", "i", "a"))),
			[]string{}, []string{"Chem.m"},
		},
	} {
		t.Run(name, func(t *testing.T) {
			flat, err := flattenDocument(t, map[string]any{
				"esm": "2.7.0", "metadata": map[string]any{"name": "ode_states_only"},
				"index_sets": map[string]any{"x": map[string]any{"kind": "interval", "size": 2}},
				"models": map[string]any{
					"Chem": map[string]any{
						"variables": map[string]any{
							"a":         map[string]any{"type": "unknown", "default": 1.0},
							tc.variable: tc.declaration,
						},
						"equations": []any{jsonEquation(jsonD("a"), jsonOp("-", "a")), tc.equation},
					},
					"Adv": map[string]any{
						"variables": map[string]any{"u": map[string]any{"type": "parameter", "default": 0.5}},
						"equations": []any{jsonEquation(jsonD("_var"), jsonOp("*", "u", "_var"))},
					},
				},
				"coupling": []any{map[string]any{"type": "operator_compose", "systems": []any{"Chem", "Adv"}}},
			})
			if err != nil {
				t.Fatal(err)
			}
			if len(flat.Equations) != 2 {
				t.Errorf("%d equations, want 2", len(flat.Equations))
			}
			mustEqualJSON(t, variableNames(flat.AlgebraicVariables), tc.algebraic)
			mustEqualJSON(t, variableNames(flat.ObservedVariables), tc.observed)
		})
	}
}

// mustEqualJSON compares two values as the JSON they marshal to.
func mustEqualJSON(t *testing.T, got, want any) {
	t.Helper()
	g, err := json.Marshal(got)
	if err != nil {
		t.Fatal(err)
	}
	w, err := json.Marshal(want)
	if err != nil {
		t.Fatal(err)
	}
	if string(g) != string(w) {
		t.Errorf("got  %s\nwant %s", g, w)
	}
}
