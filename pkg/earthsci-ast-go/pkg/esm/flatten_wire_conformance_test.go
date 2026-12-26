package esm

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// The flattened system on the wire (tests/conformance/flatten_wire/): its
// equations and field initial conditions with every elementwise application
// lifted (esm-spec §9.6.11), and every declaration as it was. This binding
// expands references at load, so it checks the `golden` form directly.
func TestFlattenWireConformance(t *testing.T) {
	tier := filepath.Join(conformanceRepoRoot(t), "tests", "conformance", "flatten_wire")
	readJSON := func(name string, out any) {
		t.Helper()
		data, err := os.ReadFile(filepath.Join(tier, name))
		if err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal(data, out); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
	}
	var corpus struct {
		Cases []struct{ Name, Fixture, Golden string }
	}
	readJSON("cases.json", &corpus)
	if len(corpus.Cases) == 0 {
		t.Fatal("no flatten_wire cases")
	}

	check := func(t *testing.T, file *ESMFile, golden string) {
		t.Helper()
		flat, err := Flatten(file)
		if err != nil {
			t.Fatal(err)
		}
		equations, ics, shapes := []any{}, []any{}, map[string]any{}
		for _, eq := range flat.Equations {
			equations = append(equations, map[string]any{"lhs": eq.LHS, "rhs": eq.RHS})
		}
		for _, ic := range flat.FieldICs {
			ics = append(ics, map[string]any{"target": ic.State, "rhs": ic.Expr})
		}
		for _, group := range [][]FlattenedVariable{flat.StateVariables, flat.Parameters, flat.ObservedVariables} {
			for _, v := range group {
				shapes[v.Name] = v.Shape
			}
		}
		encoded, err := json.Marshal(decodedValue(map[string]any{
			"equations": equations, "field_ics": ics, "shapes": shapes,
		}))
		if err != nil {
			t.Fatal(err)
		}
		var got, want any
		if err := json.Unmarshal(encoded, &got); err != nil {
			t.Fatal(err)
		}
		readJSON(golden, &want)
		if !reflect.DeepEqual(got, want) {
			wanted, _ := json.Marshal(want)
			t.Errorf("flattened form differs\n got: %s\nwant: %s", encoded, wanted)
		}
	}

	for _, c := range corpus.Cases {
		t.Run(c.Name, func(t *testing.T) {
			file, err := LoadPath(filepath.Join(tier, c.Fixture))
			if err != nil {
				t.Fatal(err)
			}
			check(t, file, c.Golden)
			if !strings.Contains(c.Name, "transform_application") || c.Name == "imported_transform_application" {
				return
			}
			// A saved transform is still an application.
			saved, err := ToJSON(file)
			if err != nil {
				t.Fatal(err)
			}
			if file, err = LoadString(saved); err != nil {
				t.Fatal(err)
			}
			check(t, file, c.Golden)
		})
	}
}
