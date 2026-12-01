package esm

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

// esm-spec §9.6.1: validation warns, on its non-unit Warnings channel, about a
// definition parameter its body never names (`operator_param_unread`).
// Fixtures shared with the other four bindings.

var operatorParamUnreadDir = filepath.Join("..", "..", "..", "..", "tests", "conformance", "operator_param_unread")

func warningPairs(r *ValidationResult, code string) []precisionWarningPair {
	var got []precisionWarningPair
	for _, w := range r.Warnings {
		if w.Code == code {
			got = append(got, precisionWarningPair{w.Code, w.Path})
		}
	}
	return got
}

func TestOperatorParamUnreadWarning(t *testing.T) {
	b, err := os.ReadFile(filepath.Join(operatorParamUnreadDir, "expected.json"))
	if err != nil {
		t.Fatal(err)
	}
	var exp struct {
		Warnings map[string][]precisionWarningPair `json:"warnings"`
	}
	if err := json.Unmarshal(b, &exp); err != nil {
		t.Fatal(err)
	}
	if len(exp.Warnings) == 0 {
		t.Fatal("no fixtures in expected.json")
	}
	for fixture, want := range exp.Warnings {
		t.Run(fixture, func(t *testing.T) {
			file, err := LoadPath(filepath.Join(operatorParamUnreadDir, fixture))
			if err != nil {
				t.Fatal(err)
			}
			result := Validate(file)
			if !result.IsValid {
				t.Fatalf("invalid: %+v", result.StructuralErrors)
			}
			var got []precisionWarningPair
			for _, w := range result.Warnings {
				got = append(got, precisionWarningPair{w.Code, w.Path})
			}
			if !reflect.DeepEqual(sortedWarningPairs(got), sortedWarningPairs(want)) {
				t.Errorf("warnings: got %+v, want %+v", got, want)
			}
			for _, w := range result.UnitWarnings {
				if w.Code == CodeOperatorParamUnread {
					t.Errorf("an unread-parameter finding on unit_warnings: %+v", w)
				}
			}
		})
	}
}

// An operator-library file is judged too: its top-level `operators` block.
func TestOperatorParamUnreadInLibraryFile(t *testing.T) {
	lib := `{"esm": "2.6.0", "metadata": {"name": "lib"},
	  "operators": {
	    "keep_first": {"params": ["u", "v"], "body": {"op": "+", "args": ["u", 1]}},
	    "both": {"params": ["u", "v"], "body": {"op": "*", "args": ["u", "v"]}},
	    "scoped": {"params": ["u", "v"], "where": {"v": {"shape": ["lev"]}}, "body": "u"}
	  }}`
	file, err := LoadString(lib)
	if err != nil {
		t.Fatal(err)
	}
	result := Validate(file)
	if !result.IsValid {
		t.Fatalf("invalid: %+v", result.StructuralErrors)
	}
	got := warningPairs(result, CodeOperatorParamUnread)
	want := []precisionWarningPair{{CodeOperatorParamUnread, "/operators/keep_first/params/1"}}
	if !reflect.DeepEqual(got, want) {
		t.Errorf("warnings: got %+v, want %+v", got, want)
	}
}
