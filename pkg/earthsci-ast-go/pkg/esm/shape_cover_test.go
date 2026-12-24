package esm

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Flatten over the shared declared_shape_cover documents (esm-spec §6.3
// `shape`, §4.3.1, §11.4.3). The evaluating bindings run them for values; here
// each refused one is refused with its code, and each legal one flattens with
// its initial conditions in the unknown's frame.
func TestDeclaredShapeCoverFlatten(t *testing.T) {
	tier := filepath.Join("..", "..", "..", "..", "tests", "conformance", "declared_shape_cover")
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
		if fixture.ExpectedFault == nil && !strings.HasSuffix(fixture.ID, "_covers") {
			continue
		}
		t.Run(fixture.ID, func(t *testing.T) {
			file, err := LoadPath(filepath.Join(tier, fixture.Path))
			if err != nil {
				t.Fatal(err)
			}
			flat, err := Flatten(file)
			if fixture.ExpectedFault != nil {
				var coded *ExpressionTemplateError
				var conflict *ConflictingDerivativeError
				code := ""
				switch {
				case errors.As(err, &coded):
					code = coded.Code
				case errors.As(err, &conflict):
					code = "conflicting_derivative"
				}
				if code != fixture.ExpectedFault.Code {
					t.Fatalf("got %v, want %s", err, fixture.ExpectedFault.Code)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			for _, ic := range flat.FieldICs {
				if node, ok := asExprNode(ic.Expr); ok && node.Op == opAggregate && len(node.OutputIdx) != 2 {
					t.Errorf("%s: output_idx %v", ic.State, node.OutputIdx)
				}
			}
		})
	}
}
