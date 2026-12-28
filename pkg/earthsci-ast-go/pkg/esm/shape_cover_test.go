package esm

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

// Validate and Flatten over the shared declared_shape_cover and
// broadcast_alignment documents (esm-spec §4.3.4, §6.3, §6.3.1, §11.4.3). The
// evaluating bindings run them for values; here each refused one is refused with
// its code, and each legal one is valid and flattens with its initial conditions
// in the unknown's frame.
func TestShapeCoverCorpora(t *testing.T) {
	for _, tier := range []string{"declared_shape_cover", "broadcast_alignment"} {
		t.Run(tier, func(t *testing.T) { runShapeCoverCorpus(t, tier) })
	}
}

func runShapeCoverCorpus(t *testing.T, name string) {
	tests := filepath.Join("..", "..", "..", "..", "tests")
	tier := filepath.Join(tests, "conformance", name)
	raw, err := os.ReadFile(filepath.Join(tier, "manifest.json"))
	if err != nil {
		t.Fatal(err)
	}
	var manifest struct {
		Fixtures []struct {
			ID            string `json:"id"`
			Path          string `json:"path"`
			ExpectedFault *struct {
				Code string `json:"code"`
			} `json:"expected_fault"`
		} `json:"fixtures"`
	}
	if err := json.Unmarshal(raw, &manifest); err != nil {
		t.Fatal(err)
	}
	if len(manifest.Fixtures) == 0 {
		t.Fatal("no fixtures")
	}
	for _, fixture := range manifest.Fixtures {
		switch fixture.ID {
		case "unread_param_foreign_index_set":
			continue // refused by a build, on the application it lifts
		case "initial_condition_some_cells":
			continue // two initial conditions over different cells of one state are not supported here
		}
		t.Run(fixture.ID, func(t *testing.T) {
			path := filepath.Join(tier, fixture.Path)
			if !strings.HasPrefix(fixture.Path, "fixtures/") {
				path = filepath.Join(tests, fixture.Path)
			}
			file, err := LoadPath(path)
			if err != nil {
				t.Fatal(err)
			}
			flat, err := Flatten(file)
			// An executing binding may refuse to build a structurally valid
			// split definition. Go still validates and flattens it below.
			if fixture.ExpectedFault != nil && fixture.ExpectedFault.Code != "unsupported_construct" {
				var coded *ExpressionTemplateError
				var conflict *ConflictingDerivativeError
				code := ""
				switch {
				case errors.As(err, &coded):
					code = coded.Code
				case errors.As(err, &conflict):
					code = "conflicting_derivative"
				case err == nil:
					// Some rules are validation's alone.
					for _, e := range Validate(file).StructuralErrors {
						if e.Code == fixture.ExpectedFault.Code {
							return
						}
					}
				}
				if code != fixture.ExpectedFault.Code {
					t.Fatalf("got %v, want %s", err, fixture.ExpectedFault.Code)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if result := Validate(file); !result.IsValid {
				t.Errorf("%+v %+v", result.SchemaErrors, result.StructuralErrors)
			}
			for _, ic := range flat.FieldICs {
				if node, ok := asExprNode(ic.Expr); ok && node.Op == opAggregate && strings.HasSuffix(fixture.ID, "_covers") && len(node.OutputIdx) != 2 {
					t.Errorf("%s: output_idx %v", ic.State, node.OutputIdx)
				}
			}
		})
	}
}

func TestDeclaredShapeCoverSolvedValidation(t *testing.T) {
	file, err := LoadPath(filepath.Join("..", "..", "..", "..", "tests", "conformance",
		"declared_shape_cover", "fixtures", "initial_condition_solved_long.esm"))
	if err != nil {
		t.Fatal(err)
	}
	errors := Validate(file).StructuralErrors
	for _, e := range errors {
		if e.Code == CodeArrayShapeMismatch && e.Path == "/models/InitialConditionSolvedLong/equations/3/rhs" {
			return
		}
	}
	t.Fatalf("missing solved initial shape diagnostic in %v", errors)
}

func BenchmarkDeclaredShapeCoverScalars(b *testing.B) {
	for _, count := range []int{1000, 10000} {
		b.Run(strconv.Itoa(count), func(b *testing.B) {
			var flat FlattenedSystem
			for i := range count {
				name := "M.x" + strconv.Itoa(i)
				flat.ObservedVariables = append(flat.ObservedVariables, FlattenedVariable{Name: name})
				flat.Equations = append(flat.Equations, FlattenedEquation{LHS: name, RHS: 0.0})
			}
			for b.Loop() {
				if err := checkShapeCovers(&flat, flat.shapeLookup()); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}

// An output range is reported as its author wrote it, an empty one included,
// as every other binding reports it. Only a range with another step is
// renumbered `1..n` (esm-spec §4.3.1).
func TestProducerSpansReportRangesAsWritten(t *testing.T) {
	for _, c := range []struct {
		rng  []any
		want [2]int64
	}{
		{[]any{int64(1), int64(3)}, [2]int64{1, 3}},
		{[]any{int64(5), int64(1)}, [2]int64{5, 1}},
		{[]any{int64(5), int64(1), int64(1)}, [2]int64{5, 1}},
		{[]any{int64(1), int64(2), int64(5)}, [2]int64{1, 3}},
	} {
		node := ExprNode{Op: opAggregate, OutputIdx: []any{"k"}, Ranges: map[string]any{"k": c.rng}, Expr: "k"}
		spans, ok := producerSpans(node, []string{"lev"}, map[string]int64{"lev": 3}, false)
		if !ok || len(spans) != 1 || !spans[0].known || [2]int64{spans[0].lo, spans[0].hi} != c.want {
			t.Errorf("range %v: spans %+v, want %v", c.rng, spans, c.want)
		}
	}
}

func TestJoinedArrayShapeDiagnostics(t *testing.T) {
	file, err := LoadPath(filepath.Join("..", "..", "..", "..", "tests", "conformance",
		"broadcast_alignment", "fixtures", "whole_rhs_scalar_operand_extents.esm"))
	if err != nil {
		t.Fatal(err)
	}
	_, err = Flatten(file)
	var coded *ExpressionTemplateError
	if !errors.As(err, &coded) || coded.Code != CodeArrayShapeMismatch {
		t.Errorf("flatten: got %v, want array_shape_mismatch", err)
	}
	diagnostics := Validate(file).StructuralErrors
	for _, diagnostic := range diagnostics {
		if diagnostic.Code == CodeArrayShapeMismatch {
			return
		}
	}
	t.Fatalf("missing joined array shape diagnostic in %v", diagnostics)
}
