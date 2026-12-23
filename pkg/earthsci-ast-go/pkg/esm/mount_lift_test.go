package esm

import (
	"encoding/json"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"runtime"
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

// spanCall is a reference to the operator definition name.
func spanCall(name string, bindings map[string]any) map[string]any {
	return map[string]any{"op": "apply_operator", "args": []any{}, "name": name, "bindings": bindings}
}

// selfDependentChain is D(x) = -x, y1 = add(x, x), y2 = add(y1, y1), and so on.
// The state x has no shape to infer, so neither has any y.
func selfDependentChain(n int) (component map[string]any, last string) {
	variables := map[string]any{"x": map[string]any{"type": "unknown", "units": "1", "default": 1}}
	equations := []any{map[string]any{
		"lhs": map[string]any{"op": "D", "args": []any{"x"}, "wrt": "t"},
		"rhs": map[string]any{"op": "-", "args": []any{"x"}},
	}}
	last = "x"
	for i := 1; i <= n; i++ {
		y := fmt.Sprint("y", i)
		variables[y] = map[string]any{"type": "unknown", "units": "1"}
		equations = append(equations, map[string]any{"lhs": y, "rhs": spanCall("add", map[string]any{"a": last, "b": last})})
		last = y
	}
	return map[string]any{
		"variables": variables, "equations": equations,
		"operators": map[string]any{"add": map[string]any{
			"params": []any{"a", "b"}, "body": map[string]any{"op": "+", "args": []any{"a", "b"}},
		}},
	}, last
}

// operandChain has n definitions that each call the one before twice, with one
// parameter bound to another scalar: 2^n tuples of names reach the innermost.
func operandChain(n int) (component map[string]any, last string) {
	params := make([]any, n)
	forward, outer := map[string]any{}, map[string]any{}
	for i := range params {
		p := fmt.Sprint("p", i)
		params[i], forward[p], outer[p] = p, p, "u"
	}
	operators := map[string]any{"s0": map[string]any{"params": params, "body": map[string]any{"op": "+", "args": params}}}
	for i, p := range params {
		other := maps.Clone(forward)
		other[p.(string)] = "v"
		operators[fmt.Sprint("s", i+1)] = map[string]any{"params": params, "body": map[string]any{"op": "+", "args": []any{
			spanCall(fmt.Sprint("s", i), forward), spanCall(fmt.Sprint("s", i), other),
		}}}
	}
	scalar := map[string]any{"type": "parameter", "units": "1", "default": 1}
	return map[string]any{
		"variables": map[string]any{"u": scalar, "v": scalar, "out": map[string]any{"type": "unknown", "units": "1"}},
		"equations": []any{map[string]any{"lhs": "out", "rhs": spanCall(fmt.Sprint("s", n), outer)}},
		"operators": operators,
	}, "out"
}

// The check of a sibling's shape must not do twice the work for each further
// link of a chain. Allocations stand for the work: they do not vary with the
// load of the machine.
func TestSiblingShapeWorkDoesNotDoubleAlongAChain(t *testing.T) {
	for name, chain := range map[string]func(int) (map[string]any, string){
		"self-dependent": selfDependentChain, "operands": operandChain,
	} {
		t.Run(name, func(t *testing.T) {
			work := func(n int) float64 {
				shared, last := chain(n)
				models := map[string]any{"Shared": shared, "Reader": map[string]any{
					"equations": []any{map[string]any{"lhs": "r", "rhs": "Shared." + last}},
				}}
				return testing.AllocsPerRun(1, func() {
					require.NoError(t, refuseLiftedSiblingReads(models, map[string]bool{"Reader": true}))
				})
			}
			// Linear work grows 2 times and quadratic work 4; doubling grows 64.
			require.Less(t, work(12), 8*work(6))
		})
	}
}

func TestSiblingShapesThroughReferences(t *testing.T) {
	lev := map[string]any{"shape": []any{"lev"}}
	table := map[string]any{"op": "faq", "output_idx": []any{"k"}, "ranges": map[string]any{"k": map[string]any{"from": "set"}}, "expr": 1}
	operators := map[string]any{
		"add":       map[string]any{"params": []any{"a", "b"}, "body": map[string]any{"op": "+", "args": []any{"a", "b"}}},
		"first":     map[string]any{"params": []any{"a", "b"}, "body": "a"},
		"table":     map[string]any{"params": []any{"set"}, "body": table},
		"outer":     map[string]any{"params": []any{"s"}, "body": spanCall("table", map[string]any{"set": "s"})},
		"free":      map[string]any{"params": []any{}, "body": "q"},
		"shadow":    map[string]any{"params": []any{"q"}, "body": map[string]any{"op": "+", "args": []any{"q", spanCall("free", nil)}}},
		"freeTable": map[string]any{"params": []any{}, "body": table},
		"shadowSet": map[string]any{"params": []any{"set"}, "body": spanCall("freeTable", nil)},
		"loop":      map[string]any{"params": []any{}, "body": spanCall("loop", nil)},
	}
	for name, test := range map[string]struct {
		rhs  any
		want []string
	}{
		"a shadowed free variable":               {spanCall("shadow", map[string]any{"q": "c"}), []string{"lev"}},
		"a shadowed free range":                  {spanCall("shadowSet", map[string]any{"set": "lev"}), []string{"set"}},
		"an array argument":                      {spanCall("add", map[string]any{"a": "q", "b": "c"}), []string{"lev"}},
		"a nested reference":                     {spanCall("add", map[string]any{"a": "c", "b": spanCall("free", nil)}), []string{"lev"}},
		"an argument that is not read":           {spanCall("first", map[string]any{"a": "c", "b": "x"}), []string{}},
		"a range named by a parameter":           {spanCall("outer", map[string]any{"s": "lev"}), []string{"lev"}},
		"a range bound to an expression":         {spanCall("table", map[string]any{"set": spanCall("free", nil)}), nil},
		"an unknown argument":                    {spanCall("add", map[string]any{"a": "q", "b": "x"}), nil},
		"a definition of itself":                 {spanCall("loop", nil), nil},
		"a cycle that another equation resolves": {spanCall("add", map[string]any{"a": "z", "b": "c"}), []string{"lev"}},
	} {
		t.Run(name, func(t *testing.T) {
			shapes := siblingShapes(map[string]any{
				"operators": operators,
				"variables": map[string]any{"q": lev, "c": map[string]any{}, "x": map[string]any{}, "z": map[string]any{}, "out": map[string]any{}},
				"equations": []any{
					map[string]any{"lhs": map[string]any{"op": "D", "args": []any{"x"}, "wrt": "t"}, "rhs": "x"},
					map[string]any{"lhs": "z", "rhs": "out"},
					map[string]any{"lhs": "z", "rhs": spanCall("free", nil)},
					map[string]any{"lhs": "out", "rhs": test.rhs},
				},
			})
			require.Equal(t, test.want, shapes["out"])
		})
	}
}

func TestSiblingReverseChainWork(t *testing.T) {
	const n = 100
	lift := mountLift{shapes: mountLiftVariables{"y0": {"lev"}}}
	var equations []mountLiftEquation
	for i := n; i > 0; i-- {
		name := fmt.Sprint("y", i)
		lift.shapes[name] = nil
		equations = append(equations, mountLiftEquation{map[string]any{"lhs": name, "rhs": fmt.Sprint("y", i-1)}, ""})
	}
	visits := lift.inferShapes(equations)
	require.Equal(t, []string{"lev"}, lift.shapes["y100"])
	require.LessOrEqual(t, visits, 2*n)
}

func TestSiblingDistinctReads(t *testing.T) {
	var args []any
	for i := 0; i < 1024; i++ {
		args = append(args, fmt.Sprint("x", i))
	}
	var reads spanReads
	spanDefinitions{}.collect(map[string]any{"op": "+", "args": append(args, args...)}, &reads)
	require.Len(t, reads.names.seen, len(args))
	require.Len(t, reads.names.ordered, len(args))
	for i, read := range reads.names.ordered {
		require.Equal(t, args[i], read.name)
	}
}

func TestSiblingShapeRetryOrder(t *testing.T) {
	shapes := siblingShapes(map[string]any{
		"variables": map[string]any{
			"out": map[string]any{}, "a": map[string]any{}, "b": map[string]any{},
			"q": map[string]any{"shape": []any{"lev"}},
		},
		"equations": []any{
			map[string]any{"lhs": "out", "rhs": "a"},
			map[string]any{"lhs": "out", "rhs": "b"},
			map[string]any{"lhs": "b", "rhs": 1},
			map[string]any{"lhs": "a", "rhs": "q"},
		},
	})
	require.Equal(t, []string{"lev"}, shapes["out"])
}

// outer(q) returns q + free(), and free() reads the component's own array q.
// Binding outer's parameter to a scalar leaves that read an array, so a lifted
// component may not read the result by its bare name.
func TestLiftedReadOfAShadowedFreeArrayIsRefused(t *testing.T) {
	models := func(bound string) map[string]any {
		return map[string]any{
			"Shared": map[string]any{
				"variables": map[string]any{
					"q": map[string]any{"shape": []any{"lev"}}, "c": map[string]any{"type": "parameter"}, "out": map[string]any{},
				},
				"operators": map[string]any{
					"free":  map[string]any{"params": []any{}, "body": bound},
					"outer": map[string]any{"params": []any{"q"}, "body": map[string]any{"op": "+", "args": []any{"q", spanCall("free", nil)}}},
				},
				"equations": []any{map[string]any{"lhs": "out", "rhs": spanCall("outer", map[string]any{"q": "c"})}},
			},
			"Reader": map[string]any{"equations": []any{map[string]any{"lhs": "r", "rhs": "Shared.out"}}},
		}
	}
	lifted := map[string]bool{"Reader": true}
	require.Error(t, refuseLiftedSiblingReads(models("q"), lifted))
	require.NoError(t, refuseLiftedSiblingReads(models("c"), lifted))
}

// An expanded definition repeats its argument by sharing it, so an expression
// nested n deep has n nodes and 2^n paths. Inference must follow the nodes.
func TestLiftedShapeWorkFollowsSharedNodes(t *testing.T) {
	infer := func(depth int) (bytes uint64) {
		var rhs any = "x"
		for i := 0; i < depth; i++ {
			rhs = spanCall("double", map[string]any{"a": rhs})
		}
		component := map[string]any{
			"variables": map[string]any{"x": map[string]any{}, "y": map[string]any{}},
			"operators": map[string]any{"double": map[string]any{
				"params": []any{"a"}, "body": map[string]any{"op": "+", "args": []any{"a", "a"}},
			}},
			"equations": []any{
				map[string]any{"lhs": map[string]any{"op": "D", "args": []any{"x"}, "wrt": "t"}, "rhs": rhs},
				map[string]any{"lhs": "y", "rhs": rhs},
			},
		}
		expandDocument(map[string]any{"models": map[string]any{"lift": component}})
		lift := mountLift{shapes: mountLiftVariables{}}
		var equations []mountLiftEquation
		collectMountLift(component, "", lift.shapes, &equations)
		var before, after runtime.MemStats
		runtime.ReadMemStats(&before)
		lift.inferShapes(equations)
		runtime.ReadMemStats(&after)
		require.Nil(t, lift.shapes["y"])
		return after.TotalAlloc - before.TotalAlloc
	}
	shallow := infer(6)
	for _, depth := range []int{12, 18} {
		require.Less(t, infer(depth), 8*shallow, "depth %d", depth)
	}
	// 2^60 paths: this ends only if no shared node is walked twice.
	infer(60)
}
