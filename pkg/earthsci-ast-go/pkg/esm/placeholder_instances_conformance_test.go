package esm

import (
	"encoding/json"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// placeholder_instances_conformance_test.go drives the SHARED manifest at
// tests/conformance/placeholder_instances/ (esm-spec §6.4, "Intermediate
// equations"; CONFORMANCE_SPEC §5.63): an observed unknown of an operator model
// that depends on `_var` exists once per matched state, in the instance scope of
// that state (`Advection.Chemistry.O3.flux`).

const placeholderInstancesDir = "../../../../tests/conformance/placeholder_instances"

type placeholderCase struct {
	ID                    string                    `json:"id"`
	Path                  string                    `json:"path"`
	StateVariables        []string                  `json:"state_variables"`
	ObservedVariables     []string                  `json:"observed_variables"`
	Warning               string                    `json:"warning"`
	WarningNames          []string                  `json:"warning_names"`
	Equations             json.RawMessage           `json:"equations"`
	Declarations          map[string]map[string]any `json:"declarations"`
	MergedVariableRenames map[string]string         `json:"merged_variable_renames"`
	PlaceholderInstances  map[string][]string       `json:"placeholder_instances"`
}

type placeholderManifest struct {
	BindingsRequired []string          `json:"bindings_required"`
	Cases            []placeholderCase `json:"cases"`
	Refusals         []struct {
		ID           string   `json:"id"`
		Path         string   `json:"path"`
		Code         string   `json:"code"`
		MessageNames []string `json:"message_names"`
	} `json:"refusals"`
}

func loadPlaceholderManifest(t *testing.T) placeholderManifest {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join(placeholderInstancesDir, "manifest.json"))
	if err != nil {
		t.Fatalf("read manifest: %v", err)
	}
	var m placeholderManifest
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("parse manifest: %v", err)
	}
	if len(m.Cases) == 0 || len(m.Refusals) == 0 || !slices.Contains(m.BindingsRequired, "go") {
		t.Fatal("the placeholder_instances manifest does not cover this binding")
	}
	return m
}

// checkNamesInOrder checks that text names every one of names, in order.
func checkNamesInOrder(t *testing.T, text string, names []string) {
	t.Helper()
	last := -1
	for _, name := range names {
		at := strings.Index(text, name)
		if at <= last {
			t.Errorf("%q does not name %v in order", text, names)
			return
		}
		last = at
	}
}

// canonicalEquations is equations as CanonicalizeDocument writes them.
func canonicalEquations(t *testing.T, equations any) any {
	t.Helper()
	raw, err := json.Marshal(equations)
	if err != nil {
		t.Fatal(err)
	}
	var plain []any
	if err := json.Unmarshal(raw, &plain); err != nil {
		t.Fatal(err)
	}
	return CanonicalizeDocument(plain)
}

func TestPlaceholderInstancesCases(t *testing.T) {
	for _, tc := range loadPlaceholderManifest(t).Cases {
		t.Run(tc.ID, func(t *testing.T) {
			path := filepath.Join(placeholderInstancesDir, tc.Path)
			raw, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			file, err := LoadString(string(raw))
			if err != nil {
				t.Fatal(err)
			}
			if result := ValidateStructuralWithCodes(file); len(result.StructuralErrors) > 0 {
				t.Errorf("validate: %+v", result.StructuralErrors)
			}
			flat, warnings, err := flattenCapturingWarnings(t, path)
			if err != nil {
				t.Fatal(err)
			}

			observed := variableNames(flat.ObservedVariables)
			solvedFor := slices.DeleteFunc(variableNames(flat.StateVariables), func(name string) bool {
				return slices.Contains(observed, name)
			})
			mustEqualJSON(t, solvedFor, tc.StateVariables)
			mustEqualJSON(t, observed, tc.ObservedVariables)
			equations := []any{}
			for _, eq := range flat.Equations {
				equations = append(equations, jsonEquation(eq.LHS, eq.RHS))
			}
			mustEqualJSON(t, canonicalEquations(t, equations), canonicalEquations(t, tc.Equations))
			// The map is nil when no name was merged away.
			if !maps.Equal(flat.Metadata.MergedVariableRenames, tc.MergedVariableRenames) {
				t.Errorf("renames %v, want %v", flat.Metadata.MergedVariableRenames, tc.MergedVariableRenames)
			}
			instances := map[string][]string{}
			for _, intermediate := range flat.Metadata.PlaceholderInstances {
				instances[intermediate.Name] = append([]string{}, intermediate.Instances...)
			}
			mustEqualJSON(t, instances, tc.PlaceholderInstances)
			for name, fields := range tc.Declarations {
				i := slices.IndexFunc(flat.ObservedVariables, func(v FlattenedVariable) bool { return v.Name == name })
				if i < 0 {
					t.Fatalf("no observed %s", name)
				}
				v := flat.ObservedVariables[i]
				mustEqualJSON(t, map[string]any{"shape": v.Shape, "units": v.Units, "description": v.Description}, fields)
			}

			if tc.Warning == "" {
				if len(warnings) > 0 {
					t.Errorf("unexpected warnings %q", warnings)
				}
			} else if len(warnings) != 1 || !strings.Contains(warnings[0], tc.Warning) {
				t.Errorf("warnings %q, want one %s", warnings, tc.Warning)
			} else {
				checkNamesInOrder(t, warnings[0], tc.WarningNames)
			}
		})
	}
}

func TestPlaceholderInstancesRefusals(t *testing.T) {
	for _, tc := range loadPlaceholderManifest(t).Refusals {
		t.Run(tc.ID, func(t *testing.T) {
			_, _, err := flattenCapturingWarnings(t, filepath.Join(placeholderInstancesDir, tc.Path))
			checkRefusal(t, err, tc.Code)
			if err != nil {
				checkNamesInOrder(t, err.Error(), tc.MessageNames)
			}
		})
	}
}
