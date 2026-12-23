package esm

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/require"
)

func TestMountLiftOverConformance(t *testing.T) {
	path := filepath.Join("..", "..", "..", "..", "tests", "conformance", "lift_over", "host.esm")
	file, err := LoadPath(path)
	require.NoError(t, err)

	col := file.Models["Col"]
	require.Equal(t, []string{"x", "y", "lev"}, *col.Variables["y"].Shape)
	require.Equal(t, []string{"x", "y"}, *col.Variables["s2"].Shape)
	par := col.Subsystems["par"].(map[string]any)
	param := par["variables"].(map[string]any)["kfac"].(map[string]any)
	require.Equal(t, []string{"x", "y"}, liftStrings(param["shape"]))

	flat, err := Flatten(file)
	require.NoError(t, err)
	var shape []string
	for _, v := range flat.StateVariables {
		if v.Name == "Col.y" {
			shape = v.Shape
		}
	}
	require.Equal(t, []string{"x", "y", "lev"}, shape)

	emitted, err := ToJSONCompact(file)
	require.NoError(t, err)
	require.NotContains(t, emitted, `"lift_over":`)
	require.NotContains(t, emitted, `"apply_operator"`)
	reloaded, err := LoadString(emitted)
	require.NoError(t, err)
	again, err := ToJSONCompact(reloaded)
	require.NoError(t, err)
	require.Equal(t, emitted, again)
}

func TestMountLiftOverComputedFAQInput(t *testing.T) {
	path := filepath.Join("..", "..", "..", "..", "tests", "conformance", "lift_over", "computed-host.esm")
	file, err := LoadPath(path)
	require.NoError(t, err)
	rhs, ok := asExprNode(file.Models["Col"].Equations[0].RHS)
	require.True(t, ok)
	require.Len(t, rhs.OutputIdx, 2)
	x, level := rhs.OutputIdx[0], rhs.OutputIdx[1]
	require.NotEqual(t, "i", level)
	want := fmt.Sprintf(`{"op":"faq","args":["u","scale"],"output_idx":["i"],"ranges":{"i":[0,2]},
      "expr":{"op":"*","args":[
        {"op":"index","args":["u",%q,{"op":"+","args":["i",1]}]},
        {"op":"index","args":["scale",%q]}
      ]}}`, x, x)
	require.Len(t, rhs.Args, 1)
	operandJSON, err := json.Marshal(rhs.Args[0])
	require.NoError(t, err)
	require.JSONEq(t, want, string(operandJSON))
	index, ok := asExprNode(rhs.Expr)
	require.True(t, ok)
	require.Equal(t, "index", index.Op)
	require.Equal(t, []any{rhs.Args[0], level}, index.Args)
}

func TestMountLiftOverComputedFAQSingleton(t *testing.T) {
	fixtures := filepath.Join("..", "..", "..", "..", "tests", "conformance", "lift_over")
	columnBytes, err := os.ReadFile(filepath.Join(fixtures, "computed-column.esm"))
	require.NoError(t, err)
	column, err := decodeJSONView(columnBytes)
	require.NoError(t, err)
	model := column["models"].(map[string]any)["Col"].(map[string]any)
	rhs := model["equations"].([]any)[0].(map[string]any)["rhs"].(map[string]any)
	index := rhs["expr"].(map[string]any)
	args := index["args"].([]any)
	for _, value := range []any{rhs["args"].([]any)[0], args[0]} {
		operand := value.(map[string]any)
		operand["output_idx"] = append(operand["output_idx"].([]any), 1)
	}
	index["args"] = append(args, 1)
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, "computed-column.esm"), column)
	host, err := os.ReadFile(filepath.Join(fixtures, "computed-host.esm"))
	require.NoError(t, err)
	file, err := LoadString(string(host), WithBasePath(dir))
	require.NoError(t, err)
	require.NoError(t, ResolveSubsystemRefs(file, dir))
	emitted, err := ToJSONCompact(file)
	require.NoError(t, err)
	require.Contains(t, emitted, `"output_idx":["i",1]`)
}

const mountLiftLeaf = `{
  "esm":"2.4.0", "metadata":{"name":"Column"},
  "index_sets":{"lev":{"kind":"interval","size":2}},
  "models":{"Column":{
    "variables":{
      "p":{"type":"parameter","shape":["lev"],"default":[1,2]},
      "offset":{"type":"parameter","default":4},
      "q":{"type":"unknown"}
    },
    "equations":[{"lhs":"q","rhs":{"op":"+","args":["p","offset"]}}]
  }}
}`

func mountLiftHostText(edge, indexSets string, nested bool) string {
	models := `{"C":` + edge + `}`
	if nested {
		models = `{"Outer":{"variables":{},"equations":[],"subsystems":{
		  "Middle":{"variables":{},"equations":[],"subsystems":{"C":` + edge + `}}
		}}}`
	}
	return fmt.Sprintf(`{
	  "esm":"2.4.0","metadata":{"name":"Host"},
	  "metaparameters":{"NX":{"type":"integer","default":1}},
	  "index_sets":%s,"models":%s
	}`, indexSets, models)
}

func TestMountLiftOverDefaultsAndRenaming(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, "leaf.esm"), json.RawMessage(mountLiftLeaf))
	for _, nested := range []bool{false, true} {
		for _, direct := range []bool{false, true} {
			t.Run(fmt.Sprintf("nested=%v/direct=%v", nested, direct), func(t *testing.T) {
				// The leaf's original lev is renamed before the lift, so the
				// host can reuse that spelling. The second extent folds to 3.
				text := mountLiftHostText(
					`{"ref":"leaf.esm","lift_over":["lev","x"],"index_set_rename":{"lev":"layer"}}`,
					`{"lev":{"kind":"interval","size":2},"x":{"kind":"interval","size":{"op":"+","args":["NX",2]}}}`, nested)
				var file *ESMFile
				var err error
				if direct {
					file, err = LoadString(text, WithBasePath(dir))
					require.NoError(t, err)
					require.NoError(t, ResolveSubsystemRefs(file, dir))
				} else {
					path := filepath.Join(dir, "host.esm")
					writeJSON(t, path, json.RawMessage(text))
					file, err = LoadPath(path)
					require.NoError(t, err)
				}
				emitted, err := ToJSONCompact(file)
				require.NoError(t, err)
				require.NotContains(t, emitted, `"lift_over":`)
				require.Contains(t, emitted, `"shape":["lev","x","layer"]`)
				require.Contains(t, emitted, `"default":[[[1,2],[1,2],[1,2]],[[1,2],[1,2],[1,2]]]`)
				require.Contains(t, emitted, `"q":{"shape":["lev","x","layer"]`)
			})
		}
	}
}

func TestMountLiftOverDiagnostics(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, "leaf.esm"), json.RawMessage(mountLiftLeaf))
	host := filepath.Join(dir, "host.esm")
	for _, tc := range []struct {
		name, rawAxes, indexSets, code string
	}{
		{"empty", `[]`, `{}`, CodeLiftOverInvalid},
		{"null", `null`, `{}`, CodeLiftOverInvalid},
		{"wrong type", `"x"`, `{}`, CodeLiftOverInvalid},
		{"duplicate", `["x","x"]`, `{}`, CodeLiftOverInvalid},
		{"undefined", `["x"]`, `{}`, CodeUndefinedIndexSet},
		{"overlap", `["lev"]`, `{"lev":{"kind":"interval","size":4}}`, CodeLiftOverInvalid},
		{"non-integer default extent", `["x"]`, `{"x":{"kind":"derived","from_faq":"groups"}}`, CodeLiftOverUnsupported},
	} {
		t.Run(tc.name, func(t *testing.T) {
			text := mountLiftHostText(`{"ref":"leaf.esm","lift_over":`+tc.rawAxes+`}`, tc.indexSets, false)
			writeJSON(t, host, json.RawMessage(text))
			_, err := LoadPath(host)
			var diagnostic DiagnosticError
			require.ErrorAs(t, err, &diagnostic)
			require.Equal(t, tc.code, diagnostic.DiagnosticCode())
		})
	}
}

func TestMountLiftOverUnsupportedExpressions(t *testing.T) {
	dir := t.TempDir()
	host := filepath.Join(dir, "host.esm")
	writeJSON(t, host, json.RawMessage(mountLiftHostText(
		`{"ref":"leaf.esm","lift_over":["x"]}`,
		`{"x":{"kind":"interval","size":2}}`, false)))
	for _, tc := range []struct {
		name, expression string
	}{
		{"reshape", `{"op":"reshape","args":["p"],"shape":["lev"]}`},
		{"nested makearray rank", `{"op":"+","args":[1,{"op":"makearray","args":[],"regions":[[[1,2],[1,2]]],"values":[3]}]}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			leaf, err := decodeJSONView([]byte(mountLiftLeaf))
			require.NoError(t, err)
			component := leaf["models"].(map[string]any)["Column"].(map[string]any)
			vars := component["variables"].(map[string]any)
			vars["q"].(map[string]any)["shape"] = []string{"lev"}
			component["equations"].([]any)[0].(map[string]any)["rhs"] = json.RawMessage(tc.expression)
			writeJSON(t, filepath.Join(dir, "leaf.esm"), leaf)

			_, err = LoadPath(host)
			var diagnostic DiagnosticError
			require.ErrorAs(t, err, &diagnostic)
			require.Equal(t, CodeLiftOverUnsupported, diagnostic.DiagnosticCode())
		})
	}
}

// esm-spec §4.7, "Constructs only an evaluation per cell accepts" and "Sibling
// reads".
func TestMountLiftOverRefusesWhatTheLiftedEquationsCannotExpress(t *testing.T) {
	for _, name := range []string{"per-cell-only", "const", "siblings", "siblings-refused-axes", "siblings-bare-array", "siblings-nested", "siblings-subsystem"} {
		t.Run(name, func(t *testing.T) {
			_, err := LoadPath("../../../../tests/conformance/lift_over/" + name + "-host.esm")
			var diagnostic DiagnosticError
			require.ErrorAs(t, err, &diagnostic)
			require.Equal(t, CodeLiftOverUnsupported, diagnostic.DiagnosticCode())
		})
	}
}

func TestMountLiftOverRefusesInferredSiblingArray(t *testing.T) {
	dir := t.TempDir()
	fixtures := "../../../../tests/conformance/lift_over/"
	reader, err := os.ReadFile(fixtures + "siblings-bare-array-reader.esm")
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(filepath.Join(dir, "siblings-bare-array-reader.esm"), reader, 0600))

	host, err := os.ReadFile(fixtures + "siblings-bare-array-host.esm")
	require.NoError(t, err)
	var assembly map[string]any
	require.NoError(t, json.Unmarshal(host, &assembly))
	assembly["esm"] = "2.7.0"
	assembly["models"].(map[string]any)["Shared"] = json.RawMessage(`{
		"variables": {"prof": {"type": "unknown", "units": "1"}, "c": {"type": "parameter", "units": "1", "default": 1}},
		"operators": {"profile": {"params": [], "body": {
			"op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}}, "expr": 1
		}}},
		"equations": [{"lhs": "prof", "rhs": {"op": "apply_operator", "args": [], "name": "profile", "bindings": {}}}]
	}`)
	host, err = json.Marshal(assembly)
	require.NoError(t, err)
	require.NoError(t, os.WriteFile(filepath.Join(dir, "assembly.esm"), host, 0600))
	require.NoError(t, os.WriteFile(filepath.Join(dir, "outer.esm"), []byte(`{
		"esm": "2.7.0", "metadata": {"name": "outer"},
		"models": {"Reader": {"ref": "assembly.esm", "model": "Reader"}}
	}`), 0600))

	for _, name := range []string{"assembly.esm", "outer.esm"} {
		t.Run(name, func(t *testing.T) {
			_, err := LoadPath(filepath.Join(dir, name))
			var diagnostic DiagnosticError
			require.ErrorAs(t, err, &diagnostic)
			require.Equal(t, CodeLiftOverUnsupported, diagnostic.DiagnosticCode())
			require.ErrorContains(t, err, "Shared.prof")
		})
	}
}

func TestMountLiftOverReadsASiblingThatIsNotLifted(t *testing.T) {
	file, err := LoadPath("../../../../tests/conformance/lift_over/siblings-unlifted-host.esm")
	require.NoError(t, err)
	r, ok := asExprNode(file.Models["Reader"].Equations[0].RHS)
	require.True(t, ok)
	body, err := json.Marshal(r.Expr)
	require.NoError(t, err)
	require.JSONEq(t, fmt.Sprintf(`{"op":"+","args":[{"op":"*","args":[
	  {"op":"index","args":["a",%q,"k"]},{"op":"index","args":["Shared.prof","k"]}]},"Shared.c"]}`,
		r.OutputIdx[0]), string(body))
}

func TestMountLiftOverNestedFAQKeepsLoopScope(t *testing.T) {
	dir := t.TempDir()
	for _, tc := range []struct {
		name string
		body string
	}{
		{
			name: "deeper reduction",
			body: `{"op":"faq","args":[],"output_idx":["k"],"ranges":{"k":{"from":"lev"}},
			        "expr":{"op":"faq","args":[],"output_idx":[],"ranges":{"j":[1,2]},
			                "expr":{"op":"+","args":["k","j"]}}}`,
		},
		{
			name: "reduction in gathered FAQ",
			body: `{"op":"faq","args":[],"output_idx":["k"],"ranges":{"k":{"from":"lev"},"j":[1,2]},
			        "expr":{"op":"+","args":["k","j"]}}`,
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			leaf := fmt.Sprintf(`{
			  "esm":"2.4.0","metadata":{"name":"Column"},
			  "index_sets":{"lev":{"kind":"interval","size":2}},
			  "models":{"Column":{
			    "variables":{"y":{"type":"unknown","shape":["lev"],"default":0}},
			    "equations":[{
			      "lhs":{"op":"D","args":["y"],"wrt":"t"},
			      "rhs":{"op":"faq","args":[],"output_idx":["j"],"ranges":{"j":{"from":"lev"}},"expr":%s}
			    }]
			  }}
			}`, tc.body)
			writeJSON(t, filepath.Join(dir, "leaf.esm"), json.RawMessage(leaf))
			host := mountLiftHostText(`{"ref":"leaf.esm","lift_over":["x"]}`,
				`{"x":{"kind":"interval","size":2}}`, false)
			hostPath := filepath.Join(dir, "host.esm")
			writeJSON(t, hostPath, json.RawMessage(host))

			file, err := LoadPath(hostPath)
			require.NoError(t, err)
			eq := file.Models["C"].Equations[0]
			rhs, ok := asExprNode(eq.RHS)
			require.True(t, ok)
			require.Len(t, rhs.OutputIdx, 2)
			levLoop := rhs.OutputIdx[1]
			reduction, ok := asExprNode(rhs.Expr)
			require.True(t, ok)
			require.NotContains(t, reduction.Ranges, levLoop)
			sum, ok := asExprNode(reduction.Expr)
			require.True(t, ok)
			require.Len(t, sum.Args, 2)
			require.Equal(t, levLoop, sum.Args[0])
			require.Contains(t, reduction.Ranges, sum.Args[1])
			lhs, ok := asExprNode(eq.LHS)
			require.True(t, ok)
			require.Equal(t, rhs.OutputIdx, lhs.OutputIdx)
		})
	}
}

func TestLiftedSiblingLocation(t *testing.T) {
	if _, err := LoadPath("../../../../tests/conformance/lift_over/siblings-location-host.esm"); err != nil {
		t.Fatal(err)
	}
}

func TestSiblingShapesFollowOnlyReadDefinitions(t *testing.T) {
	operators := map[string]any{}
	call := func(i int, arg string) any {
		return map[string]any{"op": "apply_operator", "name": fmt.Sprint("f", i), "bindings": map[string]any{"x": arg}}
	}
	var body any = "x"
	for i := 0; i < 24; i++ {
		operators[fmt.Sprint("f", i)] = map[string]any{"params": []any{"x"}, "body": body}
		body = map[string]any{"op": "+", "args": []any{call(i, "x"), call(i, "x")}}
	}
	s := newSiblingShapes(map[string]any{
		"operators": operators,
		"variables": map[string]any{"c": map[string]any{}, "a": map[string]any{"shape": []any{"lev"}}, "out": map[string]any{}},
		"equations": []any{map[string]any{"lhs": "out", "rhs": call(23, "a")}},
	})
	require.Empty(t, s.shape("c"))
	require.Empty(t, s.calls)
	require.Equal(t, []string{"lev"}, s.shape("out"))
	require.Len(t, s.calls, 24)
}
