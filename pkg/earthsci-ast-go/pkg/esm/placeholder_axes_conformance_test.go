package esm

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// placeholder_axes_conformance_test.go drives the SHARED manifest at
// tests/conformance/placeholder_axes/ (esm-spec §6.4, "Axes of `_var`" and
// "Another operator model's intermediate"; CONFORMANCE_SPEC §5.64). This binding
// has no evaluator, so it checks names, shapes, reads and refusals.

const placeholderAxesDir = "../../../../tests/conformance/placeholder_axes"

type placeholderAxesManifest struct {
	BindingsRequired []string `json:"bindings_required"`
	Cases            []struct {
		ID                string              `json:"id"`
		Path              string              `json:"path"`
		StateVariables    []string            `json:"state_variables"`
		ObservedVariables []string            `json:"observed_variables"`
		Shapes            map[string][]string `json:"shapes"`
		Reads             map[string][]any    `json:"reads"`
		Warning           string              `json:"warning"`
	} `json:"cases"`
	Refusals []struct {
		ID           string   `json:"id"`
		Path         string   `json:"path"`
		Code         string   `json:"code"`
		MessageNames []string `json:"message_names"`
	} `json:"refusals"`
}

func loadPlaceholderAxesManifest(t *testing.T) placeholderAxesManifest {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join(placeholderAxesDir, "manifest.json"))
	if err != nil {
		t.Fatalf("read manifest: %v", err)
	}
	var m placeholderAxesManifest
	if err := json.Unmarshal(raw, &m); err != nil {
		t.Fatalf("parse manifest: %v", err)
	}
	if len(m.Cases) == 0 || len(m.Refusals) == 0 || !slices.Contains(m.BindingsRequired, "go") {
		t.Fatal("the placeholder_axes manifest does not cover this binding")
	}
	return m
}

// flattenPath loads, checks and flattens the document at path, its mounts
// included, and returns the warnings of the flatten.
func flattenPath(t *testing.T, path string) (*FlattenedSystem, []string, []StructuralError, error) {
	t.Helper()
	file, err := LoadPath(path)
	if err != nil {
		return nil, nil, nil, err
	}
	findings := ValidateStructuralWithCodes(file).StructuralErrors
	var warnings []string
	saved := couplingWarnf
	couplingWarnf = func(format string, args ...any) {
		warnings = append(warnings, format)
		for _, arg := range args {
			if text, ok := arg.(string); ok {
				warnings[len(warnings)-1] += " " + text
			}
		}
	}
	defer func() { couplingWarnf = saved }()
	flat, err := Flatten(file)
	return flat, warnings, findings, err
}

func TestPlaceholderAxesCases(t *testing.T) {
	for _, tc := range loadPlaceholderAxesManifest(t).Cases {
		t.Run(tc.ID, func(t *testing.T) {
			flat, warnings, findings, err := flattenPath(t, filepath.Join(placeholderAxesDir, tc.Path))
			if err != nil {
				t.Fatal(err)
			}
			if len(findings) > 0 {
				t.Errorf("validate: %+v", findings)
			}
			observed := variableNames(flat.ObservedVariables)
			solvedFor := slices.DeleteFunc(variableNames(flat.StateVariables), func(name string) bool {
				return slices.Contains(observed, name)
			})
			mustEqualJSON(t, solvedFor, tc.StateVariables)
			mustEqualJSON(t, observed, tc.ObservedVariables)
			shapes := map[string][]string{}
			for _, v := range slices.Concat(flat.StateVariables, flat.ObservedVariables) {
				if _, named := tc.Shapes[v.Name]; named {
					shapes[v.Name] = v.Shape
				}
			}
			mustEqualJSON(t, shapes, tc.Shapes)
			reads := map[string][]any{}
			for _, eq := range flat.Equations {
				name, _ := eq.LHS.(string)
				if _, check := tc.Reads[name]; check {
					rhs, _ := asExprNode(eq.RHS)
					if rhs.Op == "faq" {
						reads[name] = []any{rhs.OutputIdx}
						walkExprNodes(rhs, func(node ExprNode) {
							if node.Op == "index" {
								reads[name] = append(reads[name], node.Args)
							}
						})
					} else if rhs.Op == "*" {
						reads[name] = rhs.Args
					}
				}
				if exprHasVarPlaceholder(eq.LHS) || exprHasVarPlaceholder(eq.RHS) {
					t.Errorf("%v still reads `_var`", eq.LHS)
				}
			}
			if tc.Reads != nil {
				mustEqualJSON(t, jsonTree(reads), tc.Reads)
			}
			if tc.Warning == "" && len(warnings) > 0 {
				t.Errorf("unexpected warnings %q", warnings)
			} else if tc.Warning != "" && (len(warnings) != 1 || !strings.Contains(warnings[0], tc.Warning)) {
				t.Errorf("warnings %q, want one %s", warnings, tc.Warning)
			}
		})
	}
}

func TestPlaceholderAxesRefusals(t *testing.T) {
	for _, tc := range loadPlaceholderAxesManifest(t).Refusals {
		t.Run(tc.ID, func(t *testing.T) {
			_, _, findings, err := flattenPath(t, filepath.Join(placeholderAxesDir, tc.Path))
			message := ""
			if len(findings) > 0 && findings[0].Code == tc.Code {
				message = findings[0].Message
			} else {
				checkRefusal(t, err, tc.Code)
				if err != nil {
					message = err.Error()
				}
			}
			for _, name := range tc.MessageNames {
				if !strings.Contains(message, name) {
					t.Errorf("%q does not name %s", message, name)
				}
			}
		})
	}
}
