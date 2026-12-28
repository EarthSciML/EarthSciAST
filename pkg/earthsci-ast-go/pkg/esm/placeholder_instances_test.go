package esm

import (
	"encoding/json"
	"errors"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// placeholder_instances_test.go: what `_var` stands for, and where the instances
// of an operator model's intermediate can be read (esm-spec §6.4).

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

// checkRefusal checks that err is a refusal with the diagnostic code.
func checkRefusal(t *testing.T, err error, code string) {
	t.Helper()
	var refusal DiagnosticError
	if !errors.As(err, &refusal) || refusal.DiagnosticCode() != code {
		t.Errorf("got %v, want a refusal %s", err, code)
	}
}

// placeholderFixture is a shared fixture as an editable document. It is edited
// as decoded JSON, whose keys re-encode in sorted order.
func placeholderFixture(t *testing.T, name string) map[string]any {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join(placeholderInstancesDir, "fixtures", name+".esm"))
	if err != nil {
		t.Fatal(err)
	}
	var document map[string]any
	if err := json.Unmarshal(raw, &document); err != nil {
		t.Fatal(err)
	}
	return document
}

// at walks a decoded document by keys and indices.
func at(document any, path ...any) any {
	for _, step := range path {
		if i, ok := step.(int); ok {
			document = document.([]any)[i]
		} else {
			document = document.(map[string]any)[step.(string)]
		}
	}
	return document
}

func object(document any, path ...any) map[string]any {
	return at(document, path...).(map[string]any)
}

func TestInstanceCouplingEndpointThatNamesNoneIsRefused(t *testing.T) {
	for _, name := range []string{"Adv.Chem.a.nothing", "Adv.Chem.z.flux", "Adv.Chem.flux"} {
		document := placeholderFixture(t, "read_by_full_name")
		object(document, "coupling", 0)["from"] = name
		if _, err := flattenDocument(t, document); err == nil || !strings.Contains(err.Error(), name) {
			t.Errorf("%s: got %v, want a refusal that names it", name, err)
		}
	}
}

func TestPlaceholderZeroStatesWithMatchingSubsystem(t *testing.T) {
	document := placeholderFixture(t, "no_state_left")
	object(document, "models", "Adv")["subsystems"] = map[string]any{
		"Chem": object(placeholderFixture(t, "scope_name_taken"), "models", "Adv", "subsystems", "Chem"),
	}
	if _, err := flattenDocument(t, document); err != nil {
		t.Fatal(err)
	}
}

func TestInstanceScopeRenamedOntoSubsystemIsRefused(t *testing.T) {
	document := placeholderFixture(t, "state_merged_away_after")
	delete(object(document, "models"), "Diag") // it reads a name below `Adv.Other`
	object(document, "models", "Adv")["subsystems"] = map[string]any{"Other": map[string]any{
		"variables": map[string]any{"p": map[string]any{"type": "parameter", "default": 1.0}},
		"equations": []any{},
	}}
	_, err := flattenDocument(t, document)
	checkRefusal(t, err, CodePlaceholderScopeNameTaken)
}

func TestTwoStatesMergedIntoOneHaveOneScope(t *testing.T) {
	document := placeholderFixture(t, "state_merged_away_after")
	again := maps.Clone(object(document, "coupling", 1))
	again["translate"] = map[string]any{"Other.y": "Chem.b"}
	document["coupling"] = append(document["coupling"].([]any), again)
	delete(object(document, "models"), "Diag")
	flat, err := flattenDocument(t, document)
	if err != nil {
		t.Fatal(err)
	}
	observed := variableNames(flat.ObservedVariables)
	slices.Sort(observed)
	mustEqualJSON(t, observed, []string{"Adv.Other.y.flux", "Adv.Other.y.slope", "Adv.twice"})
	if len(flat.Equations) != 4 {
		t.Errorf("%d equations, want 4", len(flat.Equations))
	}
	for _, name := range []string{"Adv.flux", "Adv.Chem.a.flux", "Adv.Chem.b.flux"} {
		if got := flat.Metadata.MergedVariableRenames[name]; got != "Adv.Other.y.flux" {
			t.Errorf("%s is renamed to %q", name, got)
		}
	}
}

func TestEventReadsAnInstance(t *testing.T) {
	read := func(document any) (any, error) {
		flat, err := flattenDocument(t, document)
		if err != nil {
			return nil, err
		}
		node, _ := asExprNode(flat.ContinuousEvents[0].Conditions[0])
		return node.Args[0], nil
	}
	several := placeholderFixture(t, "event_several_states")
	source := object(several, "models", "Adv")
	one := placeholderFixture(t, "one_state")
	operator := object(one, "models", "Adv")
	object(operator, "variables")["count"] = at(source, "variables", "count")
	equations := source["equations"].([]any)
	operator["equations"] = append(operator["equations"].([]any), equations[len(equations)-1])
	operator["continuous_events"] = source["continuous_events"]
	if got, err := read(one); err != nil || got != "Adv.Chem.a.flux" {
		t.Errorf("the authored name reads %v, %v", got, err)
	}

	args := at(source, "continuous_events", 0, "conditions", 0, "args").([]any)
	args[0] = "Adv.Chem.b.flux"
	if got, err := read(several); err != nil || got != "Adv.Chem.b.flux" {
		t.Errorf("the full name reads %v, %v", got, err)
	}
	args[0] = "Adv.Chem.c.flux"
	_, err := read(several)
	checkRefusal(t, err, ErrorUnresolvedScopedRef)

	// A merge that renames one of the scopes leaves the local name ambiguous.
	args[0] = "flux"
	merged := placeholderFixture(t, "state_merged_away_after")
	object(several, "models")["Other"] = at(merged, "models", "Other")
	several["coupling"] = append(several["coupling"].([]any), at(merged, "coupling", 1))
	_, err = read(several)
	checkRefusal(t, err, CodePlaceholderUnknownNotRepeated)
}

func TestUpdateReadsTheOneInstance(t *testing.T) {
	for name, update := range map[string]map[string]any{
		"when":       {"kind": "condition", "when": jsonOp(">", "flux", 1), "expression": 2},
		"expression": {"kind": "schedule", "times": []any{1}, "expression": "flux"},
		"read_vars": {"kind": "schedule", "times": []any{1}, "handler": map[string]any{
			"handler_id": "h", "read_vars": []any{"flux"}, "read_params": []any{}}},
		// In a conversion the file variable is the incoming data, here one with
		// the name of the parameter.
		"unit_conversion": {"kind": "data", "source": "load", "from": map[string]any{
			"file_variable": "held", "unit_conversion": jsonOp("*", "held", "flux")}},
	} {
		t.Run(name, func(t *testing.T) {
			updating := func(fixture string) (*FlattenedSystem, error) {
				document := placeholderFixture(t, fixture)
				document["index_sets"] = map[string]any{"cell": map[string]any{"kind": "interval", "size": 2}}
				document["data_sources"] = map[string]any{"load": map[string]any{
					"kind": "static", "source": map[string]any{"url_template": "file:///unused.nc"}}}
				object(document, "models", "Adv", "variables")["held"] = map[string]any{
					"type": "parameter", "units": "1/s", "shape": []any{"cell"}, "default": 0.0, "update": update,
				}
				return flattenDocument(t, document)
			}
			_, err := updating("several_states")
			checkRefusal(t, err, CodePlaceholderUnknownNotRepeated)
			_, err = updating("no_state_left")
			checkRefusal(t, err, ErrorUnresolvedScopedRef)
			flat, err := updating("one_state")
			if err != nil {
				t.Fatal(err)
			}
			for _, v := range flat.Parameters {
				if v.Name != "Adv.held" || name == "read_vars" {
					continue
				}
				rule := v.UpdateRules()[0]
				if name == "unit_conversion" {
					read := namesRead(rule.From.UnitConversion)
					if !maps.Equal(read, map[string]bool{"held": true, "Adv.Chem.a.flux": true}) {
						t.Errorf("the conversion reads %v", read)
					}
				} else if !namesRead(rule.When, rule.Expression)["Adv.Chem.a.flux"] {
					t.Errorf("the update reads %v, %v", rule.When, rule.Expression)
				}
			}
		})
	}
}

func TestEachInstanceHasItsOwnBound(t *testing.T) {
	document := placeholderFixture(t, "several_states")
	object(document, "models", "Adv", "variables", "flux")["ub"] = "slope"
	flat, err := flattenDocument(t, document)
	if err != nil {
		t.Fatal(err)
	}
	for _, v := range flat.ObservedVariables {
		if v.Name == "Adv.Chem.b.flux" && v.UB != "Adv.Chem.b.slope" {
			t.Errorf("the bound is %v", v.UB)
		}
	}
}

func TestInstancesDoNotDependOnTheOrderOfTheEntries(t *testing.T) {
	document := placeholderFixture(t, "read_by_full_name")
	first, err := flattenDocument(t, document)
	if err != nil {
		t.Fatal(err)
	}
	slices.Reverse(document["coupling"].([]any))
	second, err := flattenDocument(t, document)
	if err != nil {
		t.Fatal(err)
	}
	mustEqualJSON(t, first.Equations, second.Equations)
}

func TestPlaceholderOrdinaryReadsDoNotAllocateForAbsentNames(t *testing.T) {
	names := map[string]bool{"Chem.a": true, "Adv.u": true}
	allocations := func(m FlattenMetadata, im intermediates) float64 {
		return testing.AllocsPerRun(10, func() {
			if err := m.refuseUnknownInstance(names, im, "equation"); err != nil {
				t.Fatal(err)
			}
		})
	}
	baseline := allocations(FlattenMetadata{}, intermediates{})
	m := FlattenMetadata{PlaceholderInstances: []PlaceholderInstances{{Name: "Adv.flux"}}}
	im := intermediates{absent: map[string]bool{"Adv.flux": true}}
	if got := allocations(m, im); got > baseline {
		t.Fatalf("ordinary reads allocated %v times with an absent name, %v without", got, baseline)
	}
}
