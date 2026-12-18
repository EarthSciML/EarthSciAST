package esm

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

// TestSubstitutionCorpus drives every case of the shared substitution corpus
// (tests/substitution/*.json, CONFORMANCE_SPEC §2.2.3) through Substitute and
// compares the result with the expected tree as JSON values.
func TestSubstitutionCorpus(t *testing.T) {
	paths, err := filepath.Glob(filepath.Join(repoTestsDir(t), "substitution", "*.json"))
	if err != nil || len(paths) == 0 {
		t.Fatalf("no substitution corpus files found (%v)", err)
	}
	for _, path := range paths {
		raw, err := os.ReadFile(path)
		if err != nil {
			t.Fatalf("read %s: %v", path, err)
		}
		var cases []struct {
			Description string                     `json:"description"`
			Input       json.RawMessage            `json:"input"`
			Bindings    map[string]json.RawMessage `json:"bindings"`
			Expected    json.RawMessage            `json:"expected"`
		}
		if err := json.Unmarshal(raw, &cases); err != nil {
			t.Fatalf("parse %s: %v", path, err)
		}
		for _, c := range cases {
			t.Run(filepath.Base(path)+"/"+c.Description, func(t *testing.T) {
				input, err := UnmarshalExpression(c.Input)
				if err != nil {
					t.Fatalf("input: %v", err)
				}
				bindings := make(map[string]Expression, len(c.Bindings))
				for k, v := range c.Bindings {
					b, err := UnmarshalExpression(v)
					if err != nil {
						t.Fatalf("binding %s: %v", k, err)
					}
					bindings[k] = b
				}
				got, err := Substitute(input, bindings)
				if err != nil {
					t.Fatalf("substitute: %v", err)
				}
				expected, err := UnmarshalExpression(c.Expected)
				if err != nil {
					t.Fatalf("expected: %v", err)
				}
				if g, w := jsonValue(t, got), jsonValue(t, expected); !reflect.DeepEqual(g, w) {
					t.Errorf("got %v\nwant %v", g, w)
				}
			})
		}
	}
}

// jsonValue round-trips an expression through JSON into plain Go values, so two
// trees compare by their wire form rather than by their in-memory types.
func jsonValue(t *testing.T, e Expression) any {
	t.Helper()
	raw, err := json.Marshal(e)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	var v any
	if err := json.Unmarshal(raw, &v); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	return v
}
