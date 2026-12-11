package esm

// Units fixtures consumption runner (gt-dt0o).
//
// The units_*.esm files in tests/valid/ carry inline `tests` blocks
// (id / parameter_overrides / initial_conditions / time_span / assertions)
// added in gt-p3v. Schema parse coverage is asserted in
// units_fixtures_test.go (TestUnitsFixturesCrossBinding). This file closes
// the schema-vs-execution gap: every assertion's target (all of which are
// observed variables at t = 0) is actually evaluated under the test's
// bindings and compared against the expected value within the resolved
// tolerance (assertion → test → model, falling back to rtol = 1e-6).
//
// Corrupting an expected value in any fixture — or reverting the
// pressure_drop fix from gt-p3v — must cause this suite to fail.
//
// The Go `Model` struct does not currently carry the inline `tests` block,
// so this runner walks the raw JSON directly rather than going through
// LoadString. The shape is schema-validated elsewhere; here we only need
// the fields listed above.

import (
	"encoding/json"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"testing"
)

type unitsFixtureTolerance struct {
	Rel float64
	Abs float64
}

func parseTol(raw any) (unitsFixtureTolerance, bool) {
	if raw == nil {
		return unitsFixtureTolerance{}, false
	}
	m, ok := raw.(map[string]any)
	if !ok {
		return unitsFixtureTolerance{}, false
	}
	out := unitsFixtureTolerance{}
	if v, ok := m["rel"]; ok {
		if f, ok := v.(float64); ok {
			out.Rel = f
		}
	}
	if v, ok := m["abs"]; ok {
		if f, ok := v.(float64); ok {
			out.Abs = f
		}
	}
	return out, true
}

func resolveUnitsFixtureTol(modelTol, testTol, assertionTol any) (float64, float64) {
	for _, raw := range []any{assertionTol, testTol, modelTol} {
		if t, ok := parseTol(raw); ok {
			return t.Rel, t.Abs
		}
	}
	return 1e-6, 0.0
}

// resolveUnitsFixtureObserved evaluates each OBSERVED unknown from its DEFINING
// EQUATION, iterating to a fixed point so a chain of observeds resolves in any
// declaration order.
//
// esm 1.0.0 has no `observed` type and no `expression` field: an observed
// unknown is one an equation defines with a bare-variable LHS (esm-spec §6.3.1),
// so the definitions are collected from `equations` and the `unknown` type is
// what gates them.
func resolveUnitsFixtureObserved(variables map[string]any, equations []any, bindings map[string]float64) {
	defs := map[string]any{}
	for _, e := range equations {
		eq, ok := e.(map[string]any)
		if !ok {
			continue
		}
		lhs, ok := eq["lhs"].(string)
		if !ok {
			continue
		}
		v, ok := variables[lhs].(map[string]any)
		if !ok || v["type"] != "unknown" {
			continue
		}
		if _, seen := defs[lhs]; !seen {
			defs[lhs] = eq["rhs"]
		}
	}
	n := len(defs) + 1
	for i := 0; i < n; i++ {
		progress := false
		for vname, expr := range defs {
			if _, already := bindings[vname]; already {
				continue
			}
			val, err := Evaluate(expr, bindings)
			if err != nil {
				continue
			}
			bindings[vname] = val
			progress = true
		}
		if !progress {
			return
		}
	}
}

func buildUnitsFixtureBindings(
	variables map[string]any,
	initialConditions, parameterOverrides map[string]any,
) map[string]float64 {
	bindings := map[string]float64{}
	for vname, vraw := range variables {
		v, ok := vraw.(map[string]any)
		if !ok {
			continue
		}
		typ, _ := v["type"].(string)
		if typ != "parameter" && typ != "state" {
			continue
		}
		if d, ok := v["default"].(float64); ok {
			bindings[vname] = d
		}
	}
	for k, v := range initialConditions {
		if f, ok := v.(float64); ok {
			bindings[k] = f
		}
	}
	for k, v := range parameterOverrides {
		if f, ok := v.(float64); ok {
			bindings[k] = f
		}
	}
	return bindings
}

func mapOr(m map[string]any, key string) map[string]any {
	if v, ok := m[key].(map[string]any); ok {
		return v
	}
	return nil
}

func checkUnitsFixtureAssertion(
	t *testing.T,
	label string,
	actual, expected, rel, abs float64,
) {
	t.Helper()
	diff := math.Abs(actual - expected)
	bound := abs
	if rel > 0 {
		relBound := rel * math.Max(math.Abs(expected), math.SmallestNonzeroFloat64)
		if relBound > bound {
			bound = relBound
		}
	}
	if !(diff <= bound) {
		t.Fatalf("%s: actual=%g expected=%g rel=%g abs=%g diff=%g",
			label, actual, expected, rel, abs, diff)
	}
}

func TestUnitsFixturesInlineTestsExecution(t *testing.T) {
	repoRoot, err := filepath.Abs(filepath.Join("..", "..", "..", ".."))
	if err != nil {
		t.Fatalf("resolve repo root: %v", err)
	}
	fixtures := []string{
		"units_conversions.esm",
		"units_dimensional_analysis.esm",
		"units_propagation.esm",
		"units_negated_literal_neutral.esm",
		"units_sum_undeterminable_operands.esm",
		"units_ifelse_undeterminable_branch.esm",
		"units_comparisons_and_connectives.esm",
	}
	totalTests := 0
	for _, name := range fixtures {
		t.Run(name, func(t *testing.T) {
			path := filepath.Join(repoRoot, "tests", "valid", name)
			raw, err := os.ReadFile(path)
			if err != nil {
				t.Fatalf("read %s: %v", path, err)
			}
			var doc map[string]any
			if err := json.Unmarshal(raw, &doc); err != nil {
				t.Fatalf("unmarshal %s: %v", name, err)
			}
			models := mapOr(doc, "models")
			if len(models) == 0 {
				t.Fatalf("%s: no models", name)
			}
			fixtureTests := 0
			for mname, mraw := range models {
				model, ok := mraw.(map[string]any)
				if !ok {
					continue
				}
				testsRaw, _ := model["tests"].([]any)
				if len(testsRaw) == 0 {
					continue
				}
				variables := mapOr(model, "variables")
				modelTol := model["tolerance"]
				for _, tcRaw := range testsRaw {
					tc, ok := tcRaw.(map[string]any)
					if !ok {
						continue
					}
					id, _ := tc["id"].(string)
					ic := mapOr(tc, "initial_conditions")
					po := mapOr(tc, "parameter_overrides")
					bindings := buildUnitsFixtureBindings(variables, ic, po)
					equations, _ := model["equations"].([]any)
					resolveUnitsFixtureObserved(variables, equations, bindings)

					assertionsRaw, _ := tc["assertions"].([]any)
					testTol := tc["tolerance"]
					subname := fmt.Sprintf("%s/%s", mname, id)
					t.Run(subname, func(t *testing.T) {
						for _, aRaw := range assertionsRaw {
							a, ok := aRaw.(map[string]any)
							if !ok {
								continue
							}
							variable, _ := a["variable"].(string)
							expected, _ := a["expected"].(float64)
							aTol := a["tolerance"]
							rel, abs := resolveUnitsFixtureTol(modelTol, testTol, aTol)
							actual, ok := bindings[variable]
							if !ok {
								t.Fatalf("%s::%s::%s: observed %q did not resolve (bindings=%v)",
									name, mname, id, variable, bindings)
							}
							label := fmt.Sprintf("%s::%s::%s::%s", name, mname, id, variable)
							checkUnitsFixtureAssertion(t, label, actual, expected, rel, abs)
						}
					})
					fixtureTests++
					totalTests++
				}
			}
			if fixtureTests == 0 {
				t.Fatalf("%s: expected at least one inline test across its models", name)
			}
		})
	}
	if totalTests == 0 {
		t.Fatalf("expected at least one inline test across the units fixtures")
	}
}
