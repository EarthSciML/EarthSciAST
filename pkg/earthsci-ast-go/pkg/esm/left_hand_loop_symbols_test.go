package esm

import (
	"path/filepath"
	"reflect"
	"testing"
)

// The loop of a left-hand `faq` hides a declared `k` on the right-hand side
// (esm-spec §4.3): no dependency, no unit and no substitution reaches it.
func TestLeftHandLoopSymbolIsNotTheDeclaredVariable(t *testing.T) {
	path := filepath.Join(conformanceRepoRoot(t), "tests", "conformance", "array_expression_forms", "fixtures", "left_hand_loop_symbols.esm")
	file, err := LoadPath(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, edge := range ExpressionGraphFromFile(file).Edges {
		if edge.Source.Name == "M.k" && edge.Target.Name != "M.outside" {
			t.Errorf("%s depends on M.k", edge.Target.Name)
		}
	}
	result := Validate(file)
	if !result.IsValid || len(result.UnitWarnings) != 0 {
		t.Errorf("validate: %+v", result)
	}

	model := file.Models["M"]
	after, err := SubstituteInEquations(model, map[string]Expression{"k": int64(5)})
	if err != nil {
		t.Fatal(err)
	}
	last := len(model.Equations) - 1
	if !reflect.DeepEqual(after.Equations[:last], model.Equations[:last]) {
		t.Error("a left-hand loop symbol was substituted")
	}
	if reflect.DeepEqual(after.Equations[last], model.Equations[last]) {
		t.Error("the variable k was not substituted")
	}
}
