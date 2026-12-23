package esm

import (
	"encoding/json"
	"errors"
	"strings"
	"testing"
)

// special_function_gate_test.go pins two esm 2.6.0 rules in Go:
//
//   - the §4.2 version gate: gamma, loggamma, erf and erfc in a document
//     declaring esm < 2.6.0 is `special_function_version_too_old` at load,
//     and emit raises a document that contains one to 2.6.0;
//   - §4.1: op names and variable names are distinct namespaces, so a bare
//     string spelling an op name is an ordinary variable reference.

func TestSpecialFunctionVersionGateFixture(t *testing.T) {
	pins := resolverOnlyPins(t, dsuRepoRoot(t))
	if pins["special_function_version_too_old.esm"] != CodeSpecialFunctionVersionTooOld {
		t.Fatalf("expected_errors.json must pin special_function_version_too_old.esm resolver_only with %q",
			CodeSpecialFunctionVersionTooOld)
	}
	_, err := LoadPath(boundsFixture(t, "invalid", "special_function_version_too_old.esm"))
	var de DiagnosticError
	if err == nil || !errors.As(err, &de) || de.DiagnosticCode() != CodeSpecialFunctionVersionTooOld {
		t.Fatalf("want %s at load, got %v", CodeSpecialFunctionVersionTooOld, err)
	}
	if !strings.Contains(err.Error(), "/models/M/equations/0/rhs/args/0/args/0") {
		t.Errorf("the diagnostic must name the erf node's pointer: %v", err)
	}
}

const specialDoc = `{"esm": "%s", "metadata": {"name": "s"}, "models": {"M": {
  "variables": {"x": {"type": "parameter", "units": "1", "default": 0.5},
                "y": {"type": "unknown", "units": "1"}},
  "equations": [{"lhs": "y", "rhs": {"op": "%s", "args": ["x"]}}]}}}`

func specialDocAt(esm, op string) string {
	return strings.Replace(strings.Replace(specialDoc, "%s", esm, 1), "%s", op, 1)
}

func TestSpecialFunctionVersionGateEachOp(t *testing.T) {
	for _, op := range []string{"gamma", "loggamma", "erf", "erfc"} {
		_, err := LoadString(specialDocAt("2.5.0", op))
		if err == nil || !strings.Contains(err.Error(), CodeSpecialFunctionVersionTooOld) ||
			!strings.Contains(err.Error(), "/models/M/equations/0/rhs") {
			t.Errorf("%s at esm 2.5.0: want %s at /models/M/equations/0/rhs, got %v",
				op, CodeSpecialFunctionVersionTooOld, err)
		}
		if _, err := LoadString(specialDocAt("2.6.0", op)); err != nil {
			t.Errorf("%s at esm 2.6.0 must load: %v", op, err)
		}
	}
	// A bare string `gamma` is a variable, not the op: the gate ignores it.
	bare := `{"esm": "2.5.0", "metadata": {"name": "s"}, "models": {"M": {
  "variables": {"gamma": {"type": "parameter", "units": "1", "default": 0.5},
                "y": {"type": "unknown", "units": "1"}},
  "equations": [{"lhs": "y", "rhs": {"op": "*", "args": [2, "gamma"]}}]}}}`
	if _, err := LoadString(bare); err != nil {
		t.Errorf("a variable named gamma in an esm 2.5.0 document must load: %v", err)
	}
}

func TestSpecialFunctionSaveFloor(t *testing.T) {
	// The floor only ever raises, and only when a special function is present.
	raised := raiseEsmFloors(specialDocAt("2.0.0", "erfc"))
	if !strings.Contains(raised, `"esm": "2.6.0"`) {
		t.Errorf("emit must raise a document containing erfc to 2.6.0: %s", raised)
	}
	plain := raiseEsmFloors(specialDocAt("2.0.0", "exp"))
	if !strings.Contains(plain, `"esm": "2.0.0"`) {
		t.Errorf("a document with no special function keeps its version: %s", plain)
	}
	newer := raiseEsmFloors(specialDocAt("2.7.0", "gamma"))
	if !strings.Contains(newer, `"esm": "2.7.0"`) {
		t.Errorf("the floor never lowers: %s", newer)
	}
}

func TestOpNamedVariableFixtureIsValid(t *testing.T) {
	file, err := LoadPath(boundsFixture(t, "valid", "op_named_variable.esm"))
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	if result := Validate(file); !result.IsValid {
		t.Fatalf("op_named_variable.esm must validate, got %+v %+v", result.SchemaErrors, result.StructuralErrors)
	}
}

func TestUndeclaredOpNamedVariableIsUndefined(t *testing.T) {
	file, _ := loadInvalidFixture(t, "undefined_variable_named_like_op.esm")
	result := Validate(file)
	if !hasStructuralError(result, "undefined_variable", "/models/TestModel/equations/0/rhs") {
		t.Fatalf("a bare undeclared `gamma` must be undefined_variable, got %+v", result.StructuralErrors)
	}
	found := false
	for _, e := range result.StructuralErrors {
		if e.Code == "undefined_variable" && strings.Contains(e.Message, "'TestModel.gamma'") {
			found = true
		}
	}
	if !found {
		t.Errorf("the undefined variable reported must be gamma: %+v", result.StructuralErrors)
	}
}

func TestObservedCycleThroughOpNamedVariables(t *testing.T) {
	file, _ := loadInvalidFixture(t, "observed_cycle_op_named_variable.esm")
	result := Validate(file)
	if !hasStructuralError(result, codeObservedCycle, "/models/M") {
		t.Fatalf("observeds gamma <-> erf must be an observed_cycle at /models/M, got %+v", result.StructuralErrors)
	}
	for _, e := range observedCycleErrors(t, file) {
		for _, name := range []string{"gamma", "erf"} {
			if !strings.Contains(e.Message, name) {
				t.Errorf("the cycle message must name %s: %q", name, e.Message)
			}
		}
	}
}

// The math surfaces keep the two namespaces apart: the variable `gamma` prints
// as a name and the op as a call, and each parses back to what it was.
func TestMathSurfacesSeparateOpAndVariableGamma(t *testing.T) {
	expr := map[string]any{"op": "*", "args": []any{"gamma", map[string]any{"op": "gamma", "args": []any{"x"}}}}
	want, _ := json.Marshal(expr)
	for _, f := range []DocumentFormat{DocumentMarkdown, DocumentTypst} {
		text := PrintMath(expr, []string{"gamma", "x"}, f)
		back, err := ParseMath(text, []string{"gamma", "x"}, f)
		if err != nil {
			t.Fatalf("%v: parse %q: %v", f, text, err)
		}
		got, _ := json.Marshal(back)
		if string(got) != string(want) {
			t.Errorf("%v: %q parsed to %s; want %s", f, text, got, want)
		}
	}
}
