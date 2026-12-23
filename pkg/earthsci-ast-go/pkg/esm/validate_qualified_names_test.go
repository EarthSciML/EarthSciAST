package esm

import (
	"strings"
	"testing"
)

// TestMessagesNameVariablesByQualifiedName pins CONFORMANCE_SPEC §7.2 where the
// shared corpus does not reach: nested subsystems, bound references in each
// spelling, and coupling expressions, which no component owns.
func TestMessagesNameVariablesByQualifiedName(t *testing.T) {
	const doc = `{
	  "esm": "2.7.0",
	  "metadata": {"name": "Q"},
	  "index_sets": {"i": {"kind": "interval", "size": 2}},
	  "models": {"Decay": {
	    "variables": {
	      "x": {"type": "unknown", "units": "1", "default": 1, "lb": "Inner.v"},
	      "y": {"type": "unknown", "units": "1", "default": 1, "lb": "Decay.missing_bound"}
	    },
	    "equations": [
	      {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 1},
	      {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 1}
	    ],
	    "subsystems": {"Inner": {
	      "variables": {
	        "k": {"type": "parameter", "units": "1", "default": 1},
	        "v": {"type": "parameter", "units": "1", "shape": ["i"], "default": [1, 2, 3]},
	        "w": {"type": "parameter", "units": "1", "default": [1, 2]}
	      },
	      "equations": [{"lhs": "k", "rhs": "missing"}]
	    }}
	  }}
	}`
	file, err := LoadString(doc)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	inner := "/models/Decay/subsystems/Inner"
	for _, want := range []struct {
		code, path string
		names      []string
	}{
		{ErrorUndefinedVariable, inner + "/equations/0/rhs", []string{"'Decay.Inner.missing'"}},
		{ErrorEquationDefinesParameter, inner + "/equations/0/lhs", []string{"'Decay.Inner.k'"}},
		{ErrorInlineArrayShapeMismatch, inner + "/variables/v/default", []string{"'Decay.Inner.v'"}},
		{ErrorArrayDefaultWithoutShape, inner + "/variables/w/default", []string{"'Decay.Inner.w'"}},
		{CodeVariableBoundShapeMismatch, "/models/Decay/variables/x/lb", []string{"'Decay.x'", "'Decay.Inner.v'"}},
		{ErrorUndefinedVariable, "/models/Decay/variables/y/lb", []string{`"Decay.missing_bound"`, "'Decay.y'"}},
	} {
		found := false
		for _, e := range ValidateStructuralWithCodes(file).StructuralErrors {
			if e.Code != want.code || e.Path != want.path {
				continue
			}
			found = true
			for _, name := range want.names {
				if !strings.Contains(e.Message, name) {
					t.Errorf("[%s] at %s does not name %s: %s", e.Code, e.Path, name, e.Message)
				}
			}
		}
		if !found {
			t.Errorf("no [%s] at %s", want.code, want.path)
		}
	}

	flatErr := unresolvedReferenceError(file)
	if flatErr == nil || !strings.Contains(flatErr.Error(), "'Decay.Inner.missing'") {
		t.Errorf("flatten does not name 'Decay.Inner.missing': %v", flatErr)
	}
	s := newStructuralScan(file)
	s.validateExpressionVariables("bare", s.couplingScope(), "/coupling/0/transform", "")
	if len(s.errors) != 1 || s.errors[0].Message != "Undefined variable 'bare'" {
		t.Errorf("a coupling name belongs to no component and is left as written: %+v", s.errors)
	}
}
