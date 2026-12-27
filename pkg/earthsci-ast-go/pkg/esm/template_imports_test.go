package esm

// Tests for esm-spec §9.7 — template-library files,
// `operator_imports`, and load-time `metaparameters`
// (docs/content/rfcs/template-library-imports.md; esm-libraries-spec §2.1c).
//
// Drives the shared conformance fixtures under
// tests/conformance/expression_templates/ and the resolver-level invalid
// fixtures under tests/invalid/template_imports/, mirroring the Julia
// reference testset EarthSciAST.jl/test/template_imports_test.jl.

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func tiRepoRoot(t *testing.T) string {
	t.Helper()
	root, err := filepath.Abs(filepath.Join("..", "..", "..", ".."))
	if err != nil {
		t.Fatalf("resolve repo root: %v", err)
	}
	return root
}

func tiConfDir(t *testing.T, parts ...string) string {
	t.Helper()
	return filepath.Join(append([]string{tiRepoRoot(t), "tests", "conformance",
		"expression_templates"}, parts...)...)
}

// tiCanonJSON normalizes any JSON-marshalable value to a canonical string:
// marshal → plain decode (every number becomes float64) → marshal with Go's
// sorted map keys. Both sides of a golden comparison go through the same
// normalization, so json.Number / int64 / float64 encodings compare equal.
// Fixture literals avoid integral-valued floats (conformance README), so the
// float64 round-trip cannot conflate int and float spellings.
func tiCanonJSON(t *testing.T, v any) string {
	t.Helper()
	b, err := json.Marshal(v)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	var plain any
	if err := json.Unmarshal(b, &plain); err != nil {
		t.Fatalf("re-decode: %v", err)
	}
	out, err := json.Marshal(plain)
	if err != nil {
		t.Fatalf("re-marshal: %v", err)
	}
	return string(out)
}

// tiExpandRaw runs the raw §9.7 pipeline (resolve → lower) over a fixture,
// mirroring the Julia golden generator
// scripts/generate-template-import-goldens.jl.
func tiExpandRaw(t *testing.T, path string) string {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	out, err := resolveAndLowerJSON(string(data), filepath.Dir(path), nil)
	if err != nil {
		t.Fatalf("resolve+lower %s: %v", path, err)
	}
	var v any
	if err := json.Unmarshal([]byte(out), &v); err != nil {
		t.Fatalf("decode expanded: %v", err)
	}
	return tiCanonJSON(t, v)
}

func tiGolden(t *testing.T, path string) string {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read golden %s: %v", path, err)
	}
	var v any
	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatalf("decode golden %s: %v", path, err)
	}
	return tiCanonJSON(t, v)
}

func tiErrCode(t *testing.T, err error) string {
	t.Helper()
	var etErr *ExpressionTemplateError
	if errors.As(err, &etErr) {
		return etErr.Code
	}
	return fmt.Sprintf("<%T: %v>", err, err)
}

// ---------------------------------------------------------------------------
// Conformance fixture groups vs the committed Julia goldens
// ---------------------------------------------------------------------------

// The exported raw-pipeline surface (ResolveAndLower) is resolveAndLowerJSON
// verbatim — external conformance runners depend on the two never diverging.
func TestResolveAndLower_ExportMatchesInternal(t *testing.T) {
	path := tiConfDir(t, "import_smoke", "fixture.esm")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	exported, err := ResolveAndLower(string(data), filepath.Dir(path), nil)
	if err != nil {
		t.Fatalf("ResolveAndLower: %v", err)
	}
	internal, err := resolveAndLowerJSON(string(data), filepath.Dir(path), nil)
	if err != nil {
		t.Fatalf("resolveAndLowerJSON: %v", err)
	}
	if exported != internal {
		t.Errorf("ResolveAndLower diverges from resolveAndLowerJSON")
	}
}

func TestTemplateImports_ConformanceGoldens(t *testing.T) {
	cases := []struct{ group, fixture, golden string }{
		{"import_smoke", "fixture.esm", "expanded.esm"},
		{"import_diamond", "fixture.esm", "expanded.esm"},
		{"import_order_determinism", "fixture_import_order.esm", "expanded_import_order.esm"},
		{"import_order_determinism", "fixture_priority_override.esm", "expanded_priority_override.esm"},
		// §5.5.3.1 rule 1: integer ratio {op:/,args:[1,N]} inside a nested
		// aggregate expr stays integer on the AST-golden pathway.
		{"faq_int_ratio_golden", "fixture.esm", "expanded.esm"},
		// §9.7.7 import-edge renaming / namespacing + free-name rebinding.
		{"import_rename_two_instances", "fixture.esm", "expanded.esm"},
		{"import_where_rename_two_instances", "fixture.esm", "expanded.esm"},
		{"import_rebind_keyed_factors", "fixture.esm", "expanded.esm"},
		{"import_rename_diamond", "fixture.esm", "expanded.esm"},
		{"import_rename_integral_axis", "fixture.esm", "expanded.esm"},
		// §9.7.6 substitution is per-FIELD: a metaparameter named after the
		// structural string field beside it must not rewrite that field.
		{"metaparam_axis_name_collision", "fixture.esm", "expanded.esm"},
		// §9.7.6 fourth structural family (loop symbols, references, enums,
		// units, free text) and map keys as declared names.
		{"metaparam_structural_field_collision", "fixture.esm", "expanded.esm"},
		// §9.7.7 rename through map entries spelled like structural keys: a
		// map entry name is never dispatched on.
		{"import_rename_name_keyed_map_entries", "fixture.esm", "expanded.esm"},
		// esm-spec §9.3: a library's `enum` ops resolve against the library's own block.
		{"import_library_enum", "fixture.esm", "expanded.esm"},
		{"import_library_enum", "fixture_importer_redeclares.esm", "expanded_importer_redeclares.esm"},
	}
	for _, tc := range cases {
		t.Run(tc.group+"/"+tc.golden, func(t *testing.T) {
			got := tiExpandRaw(t, tiConfDir(t, tc.group, tc.fixture))
			want := tiGolden(t, tiConfDir(t, tc.group, tc.golden))
			if got != want {
				t.Errorf("expanded form diverges from golden:\n got=%s\nwant=%s", got, want)
			}
		})
	}
}

// TestTemplateImports_MetaparamSubstitutionIsPerField pins esm-spec §9.7.6
// substitution as per-FIELD, not per-NODE, over the shared fixture.
//
// The fixture names four metaparameters after the structural string field
// standing beside them — `lev` (the `dim`/`wrt`/`var` axis names), `max` (an
// operator name), `flux` (a node `id`) and `continuous` (an `expect_cadence`
// enum value) — and writes each one in an expression position too, so both
// halves of the split are pinned at once. Go was the only binding that skipped
// `op`/`id`/`expect_cadence` and the only one that did NOT skip `dim`; all five
// now hold the same skip set.
func TestTemplateImports_MetaparamSubstitutionIsPerField(t *testing.T) {
	path := tiConfDir(t, "metaparam_axis_name_collision", "fixture.esm")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	out, err := resolveAndLowerJSON(string(data), filepath.Dir(path), nil)
	if err != nil {
		t.Fatalf("resolve+lower: %v", err)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(out), &doc); err != nil {
		t.Fatalf("decode expanded: %v", err)
	}
	eqs := doc["models"].(map[string]any)["M"].(map[string]any)["equations"].([]any)
	defRHS := func(name string) map[string]any {
		t.Helper()
		for _, e := range eqs {
			eq := e.(map[string]any)
			if lhs, ok := eq["lhs"].(string); ok && lhs == name {
				return eq["rhs"].(map[string]any)
			}
		}
		t.Fatalf("no defining equation for %q", name)
		return nil
	}

	// NODE-HEADER fields survive verbatim…
	rhs0 := eqs[0].(map[string]any)["rhs"].(map[string]any)
	for k, want := range map[string]string{
		"op": "max", "id": "flux", "expect_cadence": "continuous",
	} {
		if rhs0[k] != want {
			t.Errorf("%s = %#v; want %q — a node-header field is not an expression position",
				k, rhs0[k], want)
		}
	}
	// …while the genuine expression position in the SAME node closes: the skip
	// is per-KEY, not per-NODE.
	if args := rhs0["args"].([]any); len(args) != 2 || args[0] != "c" || args[1] != float64(3) {
		t.Errorf("rhs.args = %#v; want [\"c\", 3]", rhs0["args"])
	}

	// AXIS fields name a spatial coordinate (§4.9.1, §4.2), never a value.
	gargs := defRHS("g")["args"].([]any)
	for i, k := range []string{"dim", "wrt", "var"} {
		if got := gargs[i].(map[string]any)[k]; got != "lev" {
			t.Errorf("g.args[%d].%s = %#v; want %q — an axis name is not an "+
				"expression position", i, k, got, "lev")
		}
	}
	if gargs[3] != float64(4) {
		t.Errorf("g.args[3] = %#v; want 4 — the expression position beside the "+
			"axis fields must still close", gargs[3])
	}

	// The two remaining collisions close in ordinary argument positions.
	sargs := defRHS("s")["args"].([]any)
	if len(sargs) != 2 || sargs[0] != float64(5) || sargs[1] != float64(7) {
		t.Errorf("s.args = %#v; want [5, 7]", sargs)
	}

	// OP-REGISTRY fields: a closed-registry id or literal enum parameterizing
	// the node's op is a name, not a value, so it is not an expression position
	// either. Each node carries a genuine expression position alongside it.
	rargs := defRHS("r")["args"].([]any)
	reduceAgg := rargs[0].(map[string]any)
	if reduceAgg["reduce"] != "max" {
		t.Errorf("reduce = %#v; want %q — a reduction-operator name is not an "+
			"expression position", reduceAgg["reduce"], "max")
	}
	if a := reduceAgg["expr"].(map[string]any)["args"].([]any); a[1] != float64(3) {
		t.Errorf("reduce node expr.args[1] = %#v; want 3", a[1])
	}
	semiAgg := rargs[1].(map[string]any)
	if semiAgg["semiring"] != "min_sum" {
		t.Errorf("semiring = %#v; want %q", semiAgg["semiring"], "min_sum")
	}
	if a := semiAgg["expr"].(map[string]any)["args"].([]any); a[1] != float64(6) {
		t.Errorf("semiring node expr.args[1] = %#v; want 6", a[1])
	}
	bcast := rargs[2].(map[string]any)
	if bcast["fn"] != "max" {
		t.Errorf("fn = %#v; want %q", bcast["fn"], "max")
	}
	if a := bcast["args"].([]any); a[1] != float64(3) {
		t.Errorf("broadcast args[1] = %#v; want 3", a[1])
	}
	open := rargs[3].(map[string]any)
	if got := open["attrs"].(map[string]any)["limiter"]; got != "max" {
		t.Errorf("attrs.limiter = %#v; want %q — an open op's scalar attributes "+
			"mirror the fixed dim/side/wrt/var slots, not `args`", got, "max")
	}
	if a := open["args"].([]any); a[1] != float64(3) {
		t.Errorf("open-op args[1] = %#v; want 3", a[1])
	}
}

// TestTemplateImports_MetaparamStructuralFieldCollision pins the fourth §9.7.6
// structural family and the name-keyed-map rule over the shared fixture. Five
// metaparameters are spelled like structural values — `row_id` (a join key
// column, free text), `m` (a unit symbol), `edge` (a placement tag, a comment,
// citation text), `ode` (an enum) — and each also sits in an expression
// position, where it closes; so does `a`, a dense range bound beside the loop
// symbol `p` (a metaparameter spelled like a loop symbol is
// `metaparameter_name_conflict`).
func TestTemplateImports_MetaparamStructuralFieldCollision(t *testing.T) {
	path := tiConfDir(t, "metaparam_structural_field_collision", "fixture.esm")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	out, err := resolveAndLowerJSON(string(data), filepath.Dir(path), nil)
	if err != nil {
		t.Fatalf("resolve+lower: %v", err)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(out), &doc); err != nil {
		t.Fatalf("decode expanded: %v", err)
	}
	m := doc["models"].(map[string]any)["M"].(map[string]any)
	eqs := m["equations"].([]any)
	defRHS := func(name string) map[string]any {
		t.Helper()
		for _, e := range eqs {
			eq := e.(map[string]any)
			if lhs, ok := eq["lhs"].(string); ok && lhs == name {
				return eq["rhs"].(map[string]any)
			}
		}
		t.Fatalf("no defining equation for %q", name)
		return nil
	}
	want := func(what string, got any, wantJSON string) {
		t.Helper()
		var w any
		if err := json.Unmarshal([]byte(wantJSON), &w); err != nil {
			t.Fatalf("bad expectation %s: %v", wantJSON, err)
		}
		if tiCanonJSON(t, got) != tiCanonJSON(t, w) {
			t.Errorf("%s = %s; want %s", what, tiCanonJSON(t, got), wantJSON)
		}
	}

	want("system_kind", m["system_kind"], `"ode"`)
	want("reference", m["reference"], `{"citation":"edge","doi":"edge","url":"edge","notes":"row_id"}`)
	u := m["variables"].(map[string]any)["u"].(map[string]any)
	want("u.default_units", u["default_units"], `"m"`)
	want("u.location", u["location"], `"edge"`)
	for _, e := range eqs {
		eq := e.(map[string]any)
		if _, bare := eq["lhs"].(string); bare {
			continue
		}
		want("D equation _comment", eq["_comment"], `"edge"`)
		want("D equation rhs.args", eq["rhs"].(map[string]any)["args"], `["c",3]`)
	}

	// A join clause's key columns and the loop symbols they are read at are
	// names; substituting them makes the document schema-invalid.
	r := defRHS("r")
	want("r.output_idx", r["output_idx"], `["p"]`)
	want("r.join", r["join"], `[{"on":[["row_id","row_id"]],"syms":["p","b"]}]`)
	want("r.expr.args", r["expr"].(map[string]any)["args"], `[22,5]`)
	k := defRHS("k")
	want("k.reduce", k["reduce"], `"max"`)
	want("k.ranges.p", k["ranges"].(map[string]any)["p"], `[1,11]`)
	want("k.expr.args", k["expr"].(map[string]any)["args"], `["c",7]`)

	// A map key is a declared name, not a field: variables named `source` and
	// `type` still have their guesses substituted.
	want("guesses", m["guesses"], `{"source":{"op":"*","args":[5,2]},"type":{"op":"*","args":[5,3]}}`)
	want("source rhs.args", defRHS("source")["args"], `["c",22]`)
	want("type rhs.args", defRHS("type")["args"], `["c",7]`)
}

// TestMetaparamSubstitution_TablesMatchSharedClassification compares the skip
// set and the name-keyed map set to the classification of every string-capable
// schema property (scripts/check-metaparameter-substitution-fields.py); all
// five bindings compare against the same file.
func TestMetaparamSubstitution_TablesMatchSharedClassification(t *testing.T) {
	path := filepath.Join(tiRepoRoot(t), "tests", "metaparameter_substitution",
		"field_classification.json")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	var cls struct {
		SkipKeys []string `json:"skip_keys"`
		MapKeys  []string `json:"name_keyed_map_keys"`
	}
	if err := json.Unmarshal(data, &cls); err != nil {
		t.Fatalf("decode %s: %v", path, err)
	}
	compare := func(name string, have map[string]struct{}, want []string) {
		t.Helper()
		wantSet := keySet(want)
		for k := range wantSet {
			if _, ok := have[k]; !ok {
				t.Errorf("%s is missing %q", name, k)
			}
		}
		for k := range have {
			if _, ok := wantSet[k]; !ok {
				t.Errorf("%s has %q, which the classification does not", name, k)
			}
		}
	}
	compare("metaSubstSkipKeys", metaSubstSkipKeys, cls.SkipKeys)
	compare("nameKeyedMapKeys", nameKeyedMapKeys, cls.MapKeys)
}

// TestMatchScoping_ConformanceGoldens drives the §9.6.1 `where` match-scoping
// fixtures through the raw §9.7 pipeline and asserts the lowered
// models.m.variables subtree is byte-identical to the committed Julia goldens
// (the goldens carry golden-specific metadata, so the comparison is scoped to
// the rewritten variables exactly as the reference testset does).
func TestMatchScoping_ConformanceGoldens(t *testing.T) {
	// The lowered subtree to compare is the model's EQUATIONS, not its
	// `variables`: esm 1.0.0 moved every rewritable expression out of the
	// variable declarations and into the equation list, so `variables` now holds
	// only declarations that no rewrite rule can touch.
	modelMEquations := func(doc string) any {
		var v map[string]any
		if err := json.Unmarshal([]byte(doc), &v); err != nil {
			t.Fatalf("decode: %v", err)
		}
		return v["models"].(map[string]any)["m"].(map[string]any)["equations"]
	}
	for _, group := range []string{
		"constrained_match_scope",          // shape-constrained div rule; one fires, one survives
		"per_variable_scheme_literal_args", // ground-pattern per-variable selector
		"two_div_two_meshes",               // identical patterns, distinct `where` scopes
	} {
		t.Run(group, func(t *testing.T) {
			gotDoc := tiExpandRaw(t, tiConfDir(t, group, "fixture.esm"))
			wantBytes, err := os.ReadFile(tiConfDir(t, group, "expanded.esm"))
			if err != nil {
				t.Fatalf("read golden: %v", err)
			}
			got := tiCanonJSON(t, modelMEquations(gotDoc))
			want := tiCanonJSON(t, modelMEquations(string(wantBytes)))
			if got != want {
				t.Errorf("%s: lowered equations diverge from golden:\n got=%s\nwant=%s", group, got, want)
			}
		})
	}
}

// TestTemplateImports_WhereRenameCarriesShape pins the §9.7.7 composition fix:
// a `where`-constrained div rule imported twice under prefix has its
// where.F.shape rewritten x -> meshA.x / meshB.x in lockstep with the index set,
// so each instance registers and fires only on its own field. Without the
// rewrite this raised operator_constraint_unknown_index_set.
func TestTemplateImports_WhereRenameCarriesShape(t *testing.T) {
	doc := tiExpandRaw(t, tiConfDir(t, "import_where_rename_two_instances", "fixture.esm"))
	var v map[string]any
	if err := json.Unmarshal([]byte(doc), &v); err != nil {
		t.Fatalf("decode: %v", err)
	}
	// Each `div_*` is an observed unknown, so the lowered node is the RHS of its
	// defining equation.
	defs := map[string]any{}
	for _, e := range v["models"].(map[string]any)["TwoGrids"].(map[string]any)["equations"].([]any) {
		eq := e.(map[string]any)
		if lhs, ok := eq["lhs"].(string); ok {
			defs[lhs] = eq["rhs"]
		}
	}
	for name, wantN := range map[string]float64{"div_A": 16, "div_B": 8} {
		expr, ok := defs[name].(map[string]any)
		if !ok {
			t.Fatalf("%s: no defining equation", name)
		}
		if expr["op"] != "*" {
			t.Errorf("%s: op = %v; want * (div node not lowered)", name, expr["op"])
		}
		coef := expr["args"].([]any)[0].(map[string]any)
		if coef["op"] != "/" || coef["args"].([]any)[1].(float64) != wantN {
			t.Errorf("%s: coef = %v; want (1/%v)", name, coef, wantN)
		}
	}
}

// TestTemplateImports_IntegralRenameFollowsAxis pins the §9.7.7 occurrence list
// for an `integral` rewrite rule: the rename must rewrite the AXIS-NAMING scalar
// fields of the match — the integration variable `var` AND a bare-axis-name
// `lower`/`upper` bound — alongside `wrt`/`dim`, or a renamed rule instance
// keeps matching on the library's own axis, never fires on the consumer's
// renamed one, and the integral survives lowering (unlowered_operator).
func TestTemplateImports_IntegralRenameFollowsAxis(t *testing.T) {
	doc := tiExpandRaw(t, tiConfDir(t, "import_rename_integral_axis", "fixture.esm"))
	var v map[string]any
	if err := json.Unmarshal([]byte(doc), &v); err != nil {
		t.Fatalf("decode: %v", err)
	}
	// (the fixture's prose mentions the op by name, so match the op FIELD)
	models := tiCanonJSON(t, v["models"])
	if strings.Contains(models, `"op":"integral"`) {
		t.Errorf("an `integral` survived lowering; the renamed rule did not fire:\n%s", models)
	}
	defs := map[string]any{}
	for _, e := range v["models"].(map[string]any)["Column"].(map[string]any)["equations"].([]any) {
		eq := e.(map[string]any)
		if lhs, ok := eq["lhs"].(string); ok {
			defs[lhs] = eq["rhs"]
		}
	}
	// Each instance lowers on its OWN axis, at its OWN cell measure: the rename
	// carried `var`/`upper` per edge, so col's rule fired on lev and row's on lat.
	for name, want := range map[string]struct {
		axis string
		n    float64
	}{"Q": {"lev", 4}, "P": {"lat", 3}} {
		agg, ok := defs[name].(map[string]any)
		if !ok {
			t.Fatalf("%s: no defining equation", name)
		}
		if agg["op"] != "faq" {
			t.Errorf("%s: op = %v; want aggregate (integral not lowered)", name, agg["op"])
		}
		ranges := agg["ranges"].(map[string]any)
		for _, sym := range []string{"i", "j"} {
			if from := ranges[sym].(map[string]any)["from"]; from != want.axis {
				t.Errorf("%s: ranges.%s.from = %v; want %s", name, sym, from, want.axis)
			}
		}
		measure := agg["expr"].(map[string]any)["args"].([]any)[1].(map[string]any)
		if measure["op"] != "/" || measure["args"].([]any)[1].(float64) != want.n {
			t.Errorf("%s: cell measure = %v; want (1/%v)", name, measure, want.n)
		}
	}
}

// TestTemplateImports_MetaparamDoesNotRewriteDimSlot pins `dim` as opaque to
// §9.7.6 metaparameter substitution, alongside `wrt`.
//
// `dim` is a scalar field naming a spatial axis (esm-spec §4.9.1) — an axis
// NAME, not an expression position. Go was the only binding that omitted it
// from the substitution skip set, so a bound metaparameter sharing a name with
// an axis rewrote the axis into an integer: with `x` bound to 3,
// {"op":"grad","args":["x"],"dim":"x"} became {"op":"grad","args":[3],"dim":3}
// in Go alone, while `wrt` in the same node was correctly left alone. Julia,
// TypeScript, Python and Rust all skip `dim`; this asserts Go agrees.
func TestTemplateImports_MetaparamDoesNotRewriteDimSlot(t *testing.T) {
	// One node carrying BOTH kinds of slot: `x` in `args` is an ordinary
	// expression position and must fold; `x` in `dim`/`wrt` is an axis name and
	// must not.
	var node any
	if err := json.Unmarshal(
		[]byte(`{"op":"grad","args":["x"],"dim":"x","wrt":"x"}`), &node); err != nil {
		t.Fatal(err)
	}
	got := substituteMetaparams(node, map[string]any{"x": int64(3)})
	obj, ok := got.(map[string]any)
	if !ok {
		t.Fatalf("substituteMetaparams returned %T; want map", got)
	}
	// The two axis-naming slots must behave IDENTICALLY — that symmetry is the
	// invariant the divergence broke.
	for _, k := range []string{"dim", "wrt"} {
		if obj[k] != "x" {
			t.Errorf("%s = %#v; want %q — an axis name is not an expression position",
				k, obj[k], "x")
		}
	}
	// Positive control, in the SAME node: the skip is per-KEY, not per-node. A
	// regression that bailed out of the whole map on meeting a skipped key would
	// leave the two assertions above green for the wrong reason, so `args` — a
	// genuine expression position sitting beside `dim`/`wrt` — must still fold.
	args, ok := obj["args"].([]any)
	if !ok {
		t.Fatalf("args is %T; want []any", obj["args"])
	}
	if len(args) != 1 || args[0] != int64(3) {
		t.Errorf("args = %#v; want [3] — skipping `dim` must not stop ordinary "+
			"expression-position substitution in the same node", args)
	}
}

// TestTemplateImports_MetaparamDoesNotRewriteDimInDocument is the document-level
// half of the test above: it drives the real §9.7 pipeline
// (`resolveAndLowerJSON`, the surface `LoadPath` and the conformance runners
// share) rather than the unexported walker, so it proves the divergence was
// REACHABLE and not merely latent behind an earlier check.
//
// The reachable spelling is deliberate. §9.7.6 forbids a metaparameter name
// colliding with a visible variable / parameter / species / INDEX-SET name
// (`metaparameter_name_conflict`), so the obvious repro — metaparameter `lev`
// plus index set `lev` — never reaches substitution. But §4.9.1 clause (ii)
// makes the value of a `dim` field name a spatial coordinate STRUCTURALLY, with
// no `index_sets` entry required, and a bare coordinate is none of the four
// kinds the collision check covers. So `lev` may legally be a metaparameter and
// a `dim` axis in one document — and before the fix the axis silently became
// `"dim": 3` here while every other binding kept `"dim": "lev"`.
func TestTemplateImports_MetaparamDoesNotRewriteDimInDocument(t *testing.T) {
	src := `{
      "esm": "0.8.0",
      "metadata": {"name": "t"},
      "metaparameters": {"lev": {"type": "integer", "default": 3}},
      "models": {
        "M": {
          "variables": {"c": {"type": "unknown", "units": "1", "default": 0.5}},
          "equations": [{"lhs": {"op": "D", "args": ["c"], "wrt": "t"},
                         "rhs": {"op": "*", "args": [
                           {"op": "grad", "args": ["c"], "dim": "lev"}, "lev"]}}]
        }
      }
    }`
	out, err := resolveAndLowerJSON(src, ".", nil)
	if err != nil {
		t.Fatalf("resolve+lower: %v", err)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(out), &doc); err != nil {
		t.Fatalf("decode expanded: %v", err)
	}
	rhs, ok := tiDig(doc, "models", "M", "equations", 0, "rhs").(map[string]any)
	if !ok {
		t.Fatalf("rhs is not an object: %#v", tiDig(doc, "models", "M", "equations", 0, "rhs"))
	}
	rhsArgs, ok := rhs["args"].([]any)
	if !ok || len(rhsArgs) != 2 {
		t.Fatalf("rhs.args = %#v; want two entries", rhs["args"])
	}
	grad, ok := rhsArgs[0].(map[string]any)
	if !ok {
		t.Fatalf("rhs.args[0] = %#v; want the grad node", rhsArgs[0])
	}
	// The axis slot survives as an axis NAME…
	if grad["dim"] != "lev" {
		t.Errorf("grad.dim = %#v; want %q — the §4.9.1 axis name must survive the "+
			"§9.7.6 close", grad["dim"], "lev")
	}
	// …while the genuine expression position beside it closes to the integer.
	if rhsArgs[1] != float64(3) {
		t.Errorf("rhs.args[1] = %#v; want 3 — the expression position must still close",
			rhsArgs[1])
	}
}

// tiDig walks a decoded JSON document by string keys and int array indices,
// returning nil at the first step that does not exist or has the wrong shape.
func tiDig(v any, path ...any) any {
	for _, step := range path {
		switch s := step.(type) {
		case string:
			m, ok := v.(map[string]any)
			if !ok {
				return nil
			}
			v = m[s]
		case int:
			a, ok := v.([]any)
			if !ok || s < 0 || s >= len(a) {
				return nil
			}
			v = a[s]
		default:
			return nil
		}
	}
	return v
}

// TestTemplateImports_RenameStillRewritesDimAxis guards the other side of the
// change above: `dim` joining metaSubstSkipKeys also puts it in the DERIVED
// renameProtectedKeys, and a protected key is copied verbatim by the §9.7.7
// rename walk. It must still rename, because renameWalk tests renameAxisKeys
// FIRST — this pins that ordering so a future reshuffle cannot silently make an
// index-set rename stop following a `dim` axis.
//
// The ordering argument holds for a STRING `dim` — the axis branch claims the
// key only when the value is a string. A non-string `dim` (schema-invalid, but
// the §9.7.2 walk runs at load, before validation) now falls through to the
// protected-key branch and is copied verbatim instead of being recursed. That
// is the same behavior the other four bindings already have, since `dim` is in
// their rename-protected sets too, so it is convergence rather than drift.
func TestTemplateImports_RenameStillRewritesDimAxis(t *testing.T) {
	var node any
	if err := json.Unmarshal(
		[]byte(`{"op":"grad","args":["c"],"dim":"x","wrt":"x"}`), &node); err != nil {
		t.Fatal(err)
	}
	walked := renameWalk(node, map[string]string{}, map[string]string{"x": "lev"},
		map[string]string{})
	out, ok := walked.(map[string]any)
	if !ok {
		t.Fatalf("renameWalk returned %T; want map", walked)
	}
	for _, k := range []string{"dim", "wrt"} {
		if out[k] != "lev" {
			t.Errorf("%s = %#v; want %q — the rename must follow the axis", k, out[k], "lev")
		}
	}
}

// TestTemplateImports_LibraryEnumKeepsLibraryValue pins esm-spec §9.3 across a
// template import: the importer's same-name enum (g_per_hp_hr = 7) does not
// reach the library's template body, which keeps the library's 1, while the
// importer's own `enum` ops — including one bound into the template's
// parameter — resolve against the importer's block.
func TestTemplateImports_LibraryEnumKeepsLibraryValue(t *testing.T) {
	f, err := LoadPath(tiConfDir(t, "import_library_enum", "fixture_importer_redeclares.esm"))
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	got := map[string]string{}
	for _, eq := range f.Models["Consumer"].Equations {
		if lhs, ok := eq.LHS.(string); ok {
			got[lhs] = tiCanonJSON(t, eq.RHS)
		}
	}
	want := map[string]string{
		"isPerHorsepowerHour": `{"args":[1,{"args":[],"op":"const","value":1}],"op":"=="}`,
		"importerCode":        `{"args":[],"op":"const","value":7}`,
		"callerBoundCode":     `{"args":[{"args":[],"op":"const","value":7},{"args":[],"op":"const","value":1}],"op":"=="}`,
		// The library's own call binds `g_per_gallon`, so it keeps the library's 2;
		// a symbol the importer binds, directly or through a forwarded
		// parameter, takes the importer's 9.
		"gallonCode":        `{"args":[],"op":"const","value":2}`,
		"importerBoundCode": `{"args":[],"op":"const","value":9}`,
		"forwardedCode":     `{"args":[],"op":"const","value":9}`,
	}
	for lhs, w := range want {
		if got[lhs] != w {
			t.Errorf("%s = %s; want %s", lhs, got[lhs], w)
		}
	}
}

// TestTemplateImports_LibraryEnumOwnCallNeedsNoImporterEnums pins that a symbol a
// library binds in its own call resolves against the library's `enums` block,
// so an importer that declares no enums still loads (esm-spec §9.3).
func TestTemplateImports_LibraryEnumOwnCallNeedsNoImporterEnums(t *testing.T) {
	f, err := LoadPath(tiConfDir(t, "import_library_enum", "fixture.esm"))
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	for _, eq := range f.Models["Consumer"].Equations {
		if lhs, _ := eq.LHS.(string); lhs == "gallonCode" {
			if got, want := tiCanonJSON(t, eq.RHS), `{"args":[],"op":"const","value":2}`; got != want {
				t.Fatalf("gallonCode = %s; want %s", got, want)
			}
			return
		}
	}
	t.Fatal("no gallonCode equation")
}

// TestTemplateImports_LibraryEnumUndeclared pins that a library body naming an
// enum the library does not declare is `unknown_enum`, reported against the
// library and the template — even when the importer declares it (esm-spec §9.3).
func TestTemplateImports_LibraryEnumUndeclared(t *testing.T) {
	for _, fixture := range []string{"fixture.esm", "fixture_importer_declares.esm"} {
		t.Run(fixture, func(t *testing.T) {
			_, err := LoadPath(tiConfDir(t, "import_library_enum_undeclared", fixture))
			if code := tiErrCode(t, err); code != "unknown_enum" {
				t.Fatalf("code = %s; want unknown_enum", code)
			}
			for _, part := range []string{"lib.esm", "plus_horsepower_code"} {
				if !strings.Contains(err.Error(), part) {
					t.Errorf("error does not name %q: %v", part, err)
				}
			}
		})
	}
}

// TestTemplateImports_WhereRenameUnknownIndexSet confirms a `where` shape naming
// a set the library never declares survives the rename as spelled and is
// rejected at rule registration — the fix does not paper over genuine typos.
func TestTemplateImports_WhereRenameUnknownIndexSet(t *testing.T) {
	_, err := LoadPath(tiConfDir(t, "import_where_rename_unknown_index_set", "fixture.esm"))
	if code := tiErrCode(t, err); code != "operator_constraint_unknown_index_set" {
		t.Errorf("code = %s; want operator_constraint_unknown_index_set", code)
	}
}

// TestMatchScoping_ConstraintUnknownIndexSet pins the §9.6.1/§9.6.6 registration
// diagnostic: a `where` shape naming an index set absent from the consuming
// document's registry is rejected at load.
func TestMatchScoping_ConstraintUnknownIndexSet(t *testing.T) {
	_, err := LoadPath(tiConfDir(t, "constraint_unknown_index_set", "fixture.esm"))
	if code := tiErrCode(t, err); code != "operator_constraint_unknown_index_set" {
		t.Errorf("code = %s; want operator_constraint_unknown_index_set", code)
	}
}

// TestMakearrayRegions_EmptyLoadsInvertedRejected pins the §4.3.2 empty-vs-
// inverted makearray bound distinction on the expanded, metaparameter-folded
// tree: the same file loads at the scheme's minimum extent (empty bound) and is
// rejected one below it (inverted bound).
func TestMakearrayRegions_EmptyLoadsInvertedRejected(t *testing.T) {
	valid := filepath.Join(tiRepoRoot(t), "tests", "valid", "makearray_empty_region_min_extent.esm")
	// Default N = 2 folds the interior region [2, N-1] to the empty bound [2, 1].
	if _, err := LoadPath(valid); err != nil {
		t.Fatalf("empty-bound makearray must load at default N=2: %v", err)
	}
	// N = 1 folds the interior region to [2, 0] — inverted (stop < start - 1).
	_, err := LoadPath(valid, WithMetaparameters(map[string]int64{"N": 1}))
	if code := tiErrCode(t, err); code != "makearray_region_inverted" {
		t.Errorf("N=1 code = %s; want makearray_region_inverted", code)
	}
}

// TestMakearrayRegions_BelowOneRefusedUnlessEmpty pins §4.3.2: positions are
// 1-based, so a non-empty region starting below 1 is refused at load; an empty
// one is not, and an inverted pair keeps its own code.
func TestMakearrayRegions_BelowOneRefusedUnlessEmpty(t *testing.T) {
	node := func(regions ...[]any) map[string]any {
		rs := make([]any, len(regions))
		for i, r := range regions {
			rs[i] = r
		}
		return map[string]any{"op": "makearray", "args": []any{}, "regions": rs}
	}
	pair := func(lo, hi int) []any { return []any{lo, hi} }
	cases := []struct {
		region []any
		want   string
	}{
		{[]any{pair(0, 2)}, "makearray_region_out_of_range"},
		{[]any{pair(1, 2), pair(0, 0)}, "makearray_region_out_of_range"},
		{[]any{pair(0, -1)}, ""},
		{[]any{pair(1, 2), pair(0, -1)}, ""},
		{[]any{pair(0, -2)}, "makearray_region_inverted"},
	}
	for _, c := range cases {
		err := validateMakearrayRegions(node(c.region), "")
		got := ""
		if err != nil {
			got = tiErrCode(t, err)
		}
		if got != c.want {
			t.Errorf("region %v: code %q, want %q", c.region, got, c.want)
		}
	}
}

// TestSubsystemIndexSetMerge pins the §4.7 mounted index_sets merge: a mounted
// mesh file's axes join the importing document's registry (deep-equal
// redeclaration idempotent; a merged-in axis appears), while a size disagreement
// is subsystem_index_set_conflict (exercised by the invalid-fixture loop).
func TestSubsystemIndexSetMerge(t *testing.T) {
	valid := filepath.Join(tiRepoRoot(t), "tests", "valid", "subsystem_index_set_merge.esm")
	f, err := LoadPath(valid)
	if err != nil {
		t.Fatalf("LoadPath(merge): %v", err)
	}
	// `vertices` is not declared by the host; the mount brings it in (size 4).
	if f.IndexSets["vertices"].Size == nil || *f.IndexSets["vertices"].Size != 4 {
		t.Errorf("vertices size = %v; want 4 (merged from mounted mesh)", f.IndexSets["vertices"].Size)
	}
	// `cells` is deep-equal-redeclared (size 5), idempotent.
	if f.IndexSets["cells"].Size == nil || *f.IndexSets["cells"].Size != 5 {
		t.Errorf("cells size = %v; want 5", f.IndexSets["cells"].Size)
	}
}

func TestTemplateImports_ImportSmokeTypedLoad(t *testing.T) {
	f, err := LoadPath(tiConfDir(t, "import_smoke", "fixture.esm"))
	if err != nil {
		t.Fatalf("Load: %v", err)
	}
	if f.IndexSets["lon"].Size == nil || *f.IndexSets["lon"].Size != 288 {
		t.Errorf("lon size = %v; want 288", f.IndexSets["lon"].Size)
	}
	if f.IndexSets["lat"].Size == nil || *f.IndexSets["lat"].Size != 181 {
		t.Errorf("lat size = %v; want 181", f.IndexSets["lat"].Size)
	}
}

func TestTemplateImports_DiamondDedupsAtFirstOccurrence(t *testing.T) {
	f, err := LoadPath(tiConfDir(t, "import_diamond", "fixture.esm"))
	if err != nil {
		t.Fatalf("Load: %v", err)
	}
	if f.IndexSets["cells"].Size == nil || *f.IndexSets["cells"].Size != 10 {
		t.Errorf("cells size = %v; want 10 (NC default, deduped once)", f.IndexSets["cells"].Size)
	}
}

func TestTemplateImports_EffectiveOrderAndPriority(t *testing.T) {
	// Winner sanity, independent of the goldens: earlier import wins the
	// equal-priority tie (2*x); explicit priority 10 out-ranks it (5*x).
	check := func(fixture string, want string) {
		t.Helper()
		got := tiExpandRaw(t, tiConfDir(t, "import_order_determinism", fixture))
		if !strings.Contains(got, want) {
			t.Errorf("%s: expanded form %s does not contain %s", fixture, got, want)
		}
	}
	check("fixture_import_order.esm", `"args":[2,"x"]`)
	check("fixture_priority_override.esm", `"args":[5,"x"]`)
}

// ---------------------------------------------------------------------------
// Valid suite: library file + minimal consumer
// ---------------------------------------------------------------------------

func TestTemplateImports_ValidSuiteLibraryFile(t *testing.T) {
	libPath := filepath.Join(tiRepoRoot(t), "tests", "valid", "template_import_lib.esm")
	// A model-less template-library document loads (esm-spec §9.7.1);
	// round-trip strips every §9.7 construct, leaving the folded registry.
	lib, err := LoadPath(libPath)
	if err != nil {
		t.Fatalf("LoadPath(lib): %v", err)
	}
	if len(lib.Models) != 0 {
		t.Errorf("library file has models: %v", lib.Models)
	}
	if lib.IndexSets["cells"].Size == nil || *lib.IndexSets["cells"].Size != 8 {
		t.Errorf("cells size = %v; want 8 (size \"N\" folded by default)", lib.IndexSets["cells"].Size)
	}
	// Loader-API binding overrides the default on the library itself.
	lib12, err := LoadPath(libPath, WithMetaparameters(map[string]int64{"N": 12}))
	if err != nil {
		t.Fatalf("LoadPath(lib, N=12): %v", err)
	}
	if lib12.IndexSets["cells"].Size == nil || *lib12.IndexSets["cells"].Size != 12 {
		t.Errorf("cells size = %v; want 12 (API > default)", lib12.IndexSets["cells"].Size)
	}
}

func TestTemplateImports_ValidSuiteMinimalConsumer(t *testing.T) {
	m, err := LoadPath(filepath.Join(tiRepoRoot(t), "tests", "valid", "template_import_minimal.esm"))
	if err != nil {
		t.Fatalf("LoadPath(minimal): %v", err)
	}
	if m.IndexSets["cells"].Size == nil || *m.IndexSets["cells"].Size != 8 {
		t.Errorf("cells size = %v; want 8 (§9.7.5 merge into consumer)", m.IndexSets["cells"].Size)
	}
	// `y` is an observed unknown, so its (template-expanded) definition is the
	// RHS of its defining EQUATION, not a field on the variable.
	model := m.Models["M"]
	yDef, has := ObservedDefinition(&model, "y")
	if !has {
		t.Fatal("y has no defining equation")
	}
	y, ok := yDef.(ExprNode)
	if !ok {
		t.Fatalf("y definition is %T; want ExprNode", yDef)
	}
	if y.Op != "*" {
		t.Errorf("y op = %s; want *", y.Op)
	}
	if got := mustJSON(t, y.Args); got != `["x",8]` {
		t.Errorf("y args = %s; want [\"x\",8]", got)
	}
}

// ---------------------------------------------------------------------------
// metaparameter_resolutions: subsystem-ref bindings (§9.7.6 site 3)
// ---------------------------------------------------------------------------

func TestTemplateImports_MetaparameterResolutions(t *testing.T) {
	cases := []struct {
		wrapper, golden string
		n               int64
	}{
		{"wrapper_n4.esm", "expanded_n4.esm", 4},
		{"wrapper_n8.esm", "expanded_n8.esm", 8},
	}
	for _, tc := range cases {
		t.Run(tc.wrapper, func(t *testing.T) {
			f, err := LoadPath(tiConfDir(t, "metaparameter_resolutions", tc.wrapper))
			if err != nil {
				t.Fatalf("Load: %v", err)
			}
			sub, ok := f.Models["Sweep"].Subsystems["Problem"].(map[string]any)
			if !ok {
				t.Fatalf("Problem subsystem is %T; want map", f.Models["Sweep"].Subsystems["Problem"])
			}
			// The Expression positions are the DEFINING EQUATIONS of the three
			// observed unknowns; a variable carries no `expression` field in esm
			// 1.0.0.
			defs := map[string]any{}
			eqs, _ := sub["equations"].([]any)
			for _, e := range eqs {
				eq, ok := e.(map[string]any)
				if !ok {
					continue
				}
				if lhs, ok := eq["lhs"].(string); ok {
					defs[lhs] = eq["rhs"]
				}
			}
			// Expression position: bare "N" substituted as an integer literal.
			nptsJSON := mustJSON(t, defs["npts"])
			if nptsJSON != fmt.Sprintf("%d", tc.n) {
				t.Errorf("npts definition = %s; want %d", nptsJSON, tc.n)
			}
			// Expression-position division stays an AST division (no folding).
			halfJSON := mustJSON(t, defs["half"])
			wantHalf := fmt.Sprintf(`{"args":[%d,2],"op":"/"}`, tc.n)
			if halfJSON != wantHalf {
				t.Errorf("half definition = %s; want %s", halfJSON, wantHalf)
			}
			// Structural site: the aggregate dense range folded exactly.
			ramp, ok := defs["ramp"].(map[string]any)
			if !ok {
				t.Fatalf("ramp definition is %T; want an aggregate node", defs["ramp"])
			}
			rangesJSON := mustJSON(t, ramp["ranges"])
			wantRanges := fmt.Sprintf(`{"i":[1,%d]}`, tc.n/2)
			if rangesJSON != wantRanges {
				t.Errorf("ramp ranges = %s; want %s", rangesJSON, wantRanges)
			}
			// The models subtree matches the golden, fully structurally.
			b, err := json.Marshal(f.Models)
			if err != nil {
				t.Fatalf("marshal models: %v", err)
			}
			var gotModels any
			if err := json.Unmarshal(b, &gotModels); err != nil {
				t.Fatalf("re-decode models: %v", err)
			}
			goldenPath := tiConfDir(t, "metaparameter_resolutions", tc.golden)
			goldenBytes, err := os.ReadFile(goldenPath)
			if err != nil {
				t.Fatalf("read golden: %v", err)
			}
			var golden map[string]any
			if err := json.Unmarshal(goldenBytes, &golden); err != nil {
				t.Fatalf("decode golden: %v", err)
			}
			got := tiCanonJSON(t, gotModels)
			want := tiCanonJSON(t, golden["models"])
			if got != want {
				t.Errorf("models subtree diverges from %s:\n got=%s\nwant=%s", tc.golden, got, want)
			}
		})
	}
}

func TestTemplateImports_LoaderAPIBindingsAndDefaults(t *testing.T) {
	problem := tiConfDir(t, "metaparameter_resolutions", "problem.esm")
	fdef, err := LoadPath(problem)
	if err != nil {
		t.Fatalf("LoadPath(problem): %v", err)
	}
	// `npts` is an observed unknown defined by `npts ~ N`; the folded
	// metaparameter shows up in its defining EQUATION.
	nptsDef := func(f *ESMFile) Expression {
		t.Helper()
		model := f.Models["Problem"]
		def, ok := ObservedDefinition(&model, "npts")
		if !ok {
			t.Fatal("npts has no defining equation")
		}
		return def
	}
	if got := mustJSON(t, nptsDef(fdef)); got != "2" {
		t.Errorf("default npts = %s; want 2", got)
	}
	fapi, err := LoadPath(problem, WithMetaparameters(map[string]int64{"N": 6}))
	if err != nil {
		t.Fatalf("LoadPath(problem, N=6): %v", err)
	}
	if got := mustJSON(t, nptsDef(fapi)); got != "6" {
		t.Errorf("API npts = %s; want 6 (API > default)", got)
	}
	// Binding a name the document does not declare is an error.
	_, err = LoadPath(problem, WithMetaparameters(map[string]int64{"Q": 1}))
	if code := tiErrCode(t, err); code != "operator_import_unknown_name" {
		t.Errorf("unknown API binding code = %s; want operator_import_unknown_name", code)
	}
}

// A CONSUMER file is saved without its imports, folded (esm-spec §9.7.6):
// `operator_imports` IS an import edge and is consumed. The imported rule that
// fired is saved with the component, as `reference_only` (§9.6.4 rule 5).
//
// import_smoke/fixture.esm declares NO top-level `operators` registry
// and NO top-level `metaparameters` block, so there is no DECLARATION here to
// preserve — contrast TestTemplateImports_LibraryRoundTripsToItself. NLON / NLAT
// are declared by the IMPORTED grid and closed at the edge (`bindings`), so they
// are folded away and must not reappear in the consumer's scope.
func TestTemplateImports_RoundTripConsumesImportsAndFolds(t *testing.T) {
	f, err := LoadPath(tiConfDir(t, "import_smoke", "fixture.esm"))
	if err != nil {
		t.Fatalf("Load: %v", err)
	}
	out, err := f.ToJSON()
	if err != nil {
		t.Fatalf("ToJSON: %v", err)
	}
	text := string(out)
	for _, construct := range []string{"operator_imports", "metaparameters"} {
		if strings.Contains(text, construct) {
			t.Errorf("round-trip output still contains %s", construct)
		}
	}
	rule := siDecodeDoc(t, text)["models"].(map[string]any)["Advection"].(map[string]any)["operators"].(map[string]any)["central_D_lon_zero_grad_bc"].(map[string]any)
	if rule["reference_only"] != true {
		t.Errorf("the rule that fired is saved as %v", rule)
	}
}

// A TEMPLATE-LIBRARY file MUST round-trip to ITSELF (esm-spec §9.6.4 rule 5,
// §9.7.6 "Ordering within load").
//
// The top-level `operators` registry and `metaparameters` block are
// DECLARATIONS — peers of `index_sets`, not `apply_operator` call
// sites. Option A expands call sites; it does NOT delete declarations. Both
// survive `parse → emit` VERBATIM.
//
// The resolver deleted both, so a pure library file emitted as
// `{esm, metadata, index_sets}` — NONE of the five top-level payload keys, which
// the schema's top-level `anyOf` rejects. A conforming library was legal on disk
// and illegal the instant it was loaded and re-emitted.
//
// VERBATIM is asserted, not merely "present": the close/fold/compose phases
// mutate the working registry in place (`size: "N"` → `size: 8`), so preserving
// the WORKING copy would emit the folded form and the library would still not
// round-trip to ITSELF. Mirrors the Rust `template_library_round_trips_to_itself`
// and the TypeScript `§9.6.4 rule 5: a template library round-trips to itself`.
func TestTemplateImports_LibraryRoundTripsToItself(t *testing.T) {
	for _, lib := range []string{"template_import_lib.esm", "template_import_rename_lib.esm"} {
		t.Run(lib, func(t *testing.T) {
			path := filepath.Join(tiRepoRoot(t), "tests", "valid", lib)
			src, err := os.ReadFile(path)
			if err != nil {
				t.Fatalf("read: %v", err)
			}
			// The library may spell its block `expression_templates`, which a
			// load reads as `operators` (esm-spec §9.6.12): compare against that.
			newSpelling, _, _, err := rewriteOldSpellings(string(src))
			if err != nil {
				t.Fatalf("read old spellings: %v", err)
			}
			var onDisk map[string]any
			if err := json.Unmarshal([]byte(newSpelling), &onDisk); err != nil {
				t.Fatalf("parse source: %v", err)
			}

			// The reference-preserving EMIT surface (the cross-binding
			// byte-identity surface, CONFORMANCE_SPEC §5.9).
			emittedText, err := EmitReferencePreserving(string(src), filepath.Dir(path), nil)
			if err != nil {
				t.Fatalf("EmitReferencePreserving: %v", err)
			}
			var emitted map[string]any
			if err := json.Unmarshal([]byte(emittedText), &emitted); err != nil {
				t.Fatalf("parse emit: %v", err)
			}

			// ...and the typed Load → Serialize surface.
			loaded, err := LoadPath(path)
			if err != nil {
				t.Fatalf("Load: %v", err)
			}
			typedText, err := ToJSON(loaded)
			if err != nil {
				t.Fatalf("Serialize: %v", err)
			}
			var typed map[string]any
			if err := json.Unmarshal([]byte(typedText), &typed); err != nil {
				t.Fatalf("parse typed emit: %v", err)
			}

			for _, key := range []string{"operators", "metaparameters"} {
				if onDisk[key] == nil {
					t.Fatalf("%s is only a meaningful pin if it authors `%s`", lib, key)
				}
				want := tiCanonJSON(t, onDisk[key])
				if got := tiCanonJSON(t, emitted[key]); got != want {
					t.Errorf("%s: `%s` must survive emit VERBATIM (§9.6.4 rule 5)\n got: %s\nwant: %s",
						lib, key, got, want)
				}
				if got := tiCanonJSON(t, typed[key]); got != want {
					t.Errorf("%s: `%s` must survive typed round-trip VERBATIM\n got: %s\nwant: %s",
						lib, key, got, want)
				}
			}

			// The emitted document must still carry a top-level payload key —
			// this is the schema `anyOf` that the deletion violated.
			payload := false
			for _, k := range []string{"models", "reaction_systems", "data_sources",
				"operators", "operators"} {
				if emitted[k] != nil {
					payload = true
				}
			}
			if !payload {
				t.Errorf("%s: emitted form carries none of the five top-level payload keys: %s",
					lib, emittedText)
			}

			// And it must re-load: legal on disk MUST mean legal after a
			// round-trip.
			if _, err := LoadString(emittedText, WithBasePath(filepath.Dir(path))); err != nil {
				t.Errorf("%s: emitted form must re-load: %v", lib, err)
			}
		})
	}
}

// The declarations survive, but a metaparameter CONSUMED AT AN IMPORT EDGE is
// still closed and folded away (esm-spec §9.7.6 binding site 1): the imported
// grid declares NLON / NLAT, the edge binds them, and neither the name nor a
// `metaparameters` block may leak into the importing document's emitted scope.
//
// The negative half of TestTemplateImports_LibraryRoundTripsToItself: restoring
// the authored SNAPSHOT must not become "re-export everything the resolver saw".
func TestTemplateImports_EdgeConsumedMetaparameterStillFolds(t *testing.T) {
	path := tiConfDir(t, "import_smoke", "fixture.esm")
	src, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	emittedText, err := EmitReferencePreserving(string(src), filepath.Dir(path), nil)
	if err != nil {
		t.Fatalf("EmitReferencePreserving: %v", err)
	}
	var emitted map[string]any
	if err := json.Unmarshal([]byte(emittedText), &emitted); err != nil {
		t.Fatalf("parse emit: %v", err)
	}
	if _, has := emitted["metaparameters"]; has {
		t.Errorf("edge-consumed metaparameters leaked into the consumer: %s", emittedText)
	}
	for _, name := range []string{"NLON", "NLAT"} {
		if strings.Contains(emittedText, name) {
			t.Errorf("edge-consumed metaparameter %s survived unfolded: %s", name, emittedText)
		}
	}
	isets, _ := emitted["index_sets"].(map[string]any)
	lon, _ := isets["lon"].(map[string]any)
	if got := tiCanonJSON(t, lon["size"]); got != "288" {
		t.Errorf("index_sets.lon.size = %s; want 288 (edge binding folded)", got)
	}
}

// ---------------------------------------------------------------------------
// Invalid fixtures: every §9.7 diagnostic code, machine-checked
// ---------------------------------------------------------------------------

func TestTemplateImports_InvalidFixtures(t *testing.T) {
	repoRoot := tiRepoRoot(t)
	invalidDir := filepath.Join(repoRoot, "tests", "invalid", "template_imports")
	expectedPath := filepath.Join(repoRoot, "tests", "invalid", "expected_errors.json")
	expectedBytes, err := os.ReadFile(expectedPath)
	if err != nil {
		t.Fatalf("read expected_errors.json: %v", err)
	}
	var expected map[string]struct {
		ResolverOnly      bool   `json:"resolver_only"`
		ResolverErrorCode string `json:"resolver_error_code"`
	}
	if err := json.Unmarshal(expectedBytes, &expected); err != nil {
		t.Fatalf("parse expected_errors.json: %v", err)
	}

	files, err := filepath.Glob(filepath.Join(invalidDir, "*.esm"))
	if err != nil {
		t.Fatalf("glob: %v", err)
	}
	if len(files) == 0 {
		t.Fatalf("no template_imports invalid fixtures found")
	}

	seenCodes := map[string]bool{}
	for _, path := range files {
		name := filepath.Base(path)
		t.Run(name, func(t *testing.T) {
			entry, ok := expected[name]
			if !ok {
				t.Fatalf("no expected_errors.json entry for %s", name)
			}
			if !entry.ResolverOnly {
				t.Fatalf("%s is not flagged resolver_only", name)
			}
			// The fixtures are SCHEMA-VALID (the §9.7 constructs are legal
			// schema); with the §9.7 resolver in the Go load path they are
			// rejected at load with the stable diagnostic code.
			_, err := LoadPath(path)
			if err == nil {
				t.Fatalf("expected %s to be rejected, but it loaded", name)
			}
			if code := tiErrCode(t, err); code != entry.ResolverErrorCode {
				t.Errorf("%s: code = %s; want %s", name, code, entry.ResolverErrorCode)
			} else {
				seenCodes[code] = true
			}
		})
	}

	// The fixture set exercises the §9.6.6 §9.7 code table, less two codes no
	// fixture can reach: operator_import_unresolved (exercised by the unit
	// tests below — a missing file is not representable as a fixture) and
	// operator_import_version_too_old, which esm 1.0.0 makes unreachable
	// through the load path. That gate rejects a document declaring below
	// 0.8.0, but a 1.x library rejects every 0.x document on its MAJOR version
	// at parse, before the resolver runs, and every document it accepts
	// declares >= 1.0.0 > 0.8.0 — so the gate is permanently satisfied. The
	// gate function itself is still live and unit-tested directly.
	for _, code := range []string{
		"operator_import_not_library", "operator_library_illegal_payload",
		"subsystem_ref_is_operator_library", "operator_import_cycle",
		"operator_import_name_conflict", "operator_import_unknown_name",
		"operator_import_index_set_conflict",
		"operator_recursive_body",
		"operator_body_expansion_too_deep", "metaparameter_unbound",
		"metaparameter_type_error", "metaparameter_name_conflict",
	} {
		if !seenCodes[code] {
			t.Errorf("code %s not exercised by the invalid fixture set", code)
		}
	}
}

// ---------------------------------------------------------------------------
// Unit-level behavior over generated files
// ---------------------------------------------------------------------------

func tiModelJSON(extraModelFields, topFields string) string {
	return fmt.Sprintf(`{
      "esm": "0.8.0",
      "metadata": {"name": "t"},%s
      "models": {
        "M": {%s
          "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5}},
          "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                         "rhs": {"op": "-", "args": ["x"]}}]
        }
      }
    }`, topFields, extraModelFields)
}

func TestTemplateImports_UnresolvedMissingAndUnparsableRef(t *testing.T) {
	dir := t.TempDir()
	p := filepath.Join(dir, "m.esm")
	writeFileString(t, p, tiModelJSON(
		`"operator_imports": [{"ref": "./nope.esm"}],`, ""))
	_, err := LoadPath(p)
	if code := tiErrCode(t, err); code != "operator_import_unresolved" {
		t.Errorf("missing ref code = %s; want operator_import_unresolved", code)
	}
	writeFileString(t, filepath.Join(dir, "junk.esm"), "{not json")
	writeFileString(t, p, tiModelJSON(
		`"operator_imports": [{"ref": "./junk.esm"}],`, ""))
	_, err = LoadPath(p)
	if code := tiErrCode(t, err); code != "operator_import_unresolved" {
		t.Errorf("junk ref code = %s; want operator_import_unresolved", code)
	}
}

func writeFileString(t *testing.T, path, content string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatalf("write %s: %v", path, err)
	}
}

func TestTemplateImports_OnlyFiltersVisibilityNotInternalWiring(t *testing.T) {
	dir := t.TempDir()
	writeFileString(t, filepath.Join(dir, "lib.esm"), `{
      "esm": "0.8.0",
      "metadata": {"name": "lib"},
      "operators": {
        "t_inner": {"params": [], "body": 7},
        "t_keep": {"params": [], "body": {"op": "*", "args": [2,
          {"op": "apply_operator", "args": [], "name": "t_inner", "bindings": {}}]}},
        "t_drop": {"params": [], "body": 9}
      }
    }`)
	// esm-spec §9.6.4 Option B: t_keep's body reference to t_inner resolved in
	// the LIBRARY's own scope. Bodies are no longer inlined (§9.7.3), so
	// importing `only: [t_keep]` carries the internal-wiring reference-closure
	// (t_inner) along and the reference SURVIVES; `Expand` yields 2 * 7.
	src := tiModelJSON(
		`"operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],`, "")
	view := decodeFixture(t, src)
	orders := extractTemplateOrders(src)
	if _, err := resolveTemplateMachinery(view, orders, dir, nil, resolveOpts{}); err != nil {
		t.Fatalf("resolve: %v", err)
	}
	tpl := view["models"].(map[string]any)["M"].(map[string]any)["operators"].(map[string]any)
	// t_keep kept explicitly; t_inner carried by the reference closure;
	// t_drop (unreferenced, filtered) is gone.
	if len(tpl) != 2 || tpl["t_keep"] == nil || tpl["t_inner"] == nil {
		t.Fatalf("expected {t_keep, t_inner} (closure carry) in scope, got %v", sortedKeys(tpl))
	}
	body := tpl["t_keep"].(map[string]any)["body"]
	// The reference to t_inner SURVIVES (Option B; not inlined to `7`).
	const wantBody = `{"args":[2,{"args":[],"bindings":{},"name":"t_inner","op":"apply_operator"}],"op":"*"}`
	if got := mustJSON(t, body); got != wantBody {
		t.Errorf("composed body = %s; want %s", got, wantBody)
	}
	if got := mustJSON(t, tpl["t_inner"].(map[string]any)["body"]); got != `7` {
		t.Errorf("t_inner body = %s; want 7", got)
	}
	// Referencing a filtered-out name from an expression position fails.
	p2 := filepath.Join(dir, "m2.esm")
	writeFileString(t, p2, tiModelJSON(
		`"operator_imports": [{"ref": "./lib.esm", "only": ["t_keep"]}],
         "operators": {"local_uses_drop": {"params": [],
           "body": {"op": "apply_operator", "args": [], "name": "t_drop", "bindings": {}}}},`, ""))
	_, err := LoadPath(p2)
	if code := tiErrCode(t, err); code != "operator_unknown_definition" {
		t.Errorf("filtered-out reference code = %s; want operator_unknown_definition", code)
	}
}

func TestTemplateImports_DiamondWithConflictingEdgeBindings(t *testing.T) {
	dir := t.TempDir()
	writeFileString(t, filepath.Join(dir, "grid.esm"), `{
      "esm": "0.8.0", "metadata": {"name": "grid"},
      "metaparameters": {"NC": {"type": "integer"}},
      "index_sets": {"cells": {"kind": "interval", "size": "NC"}},
      "operators": {"nc": {"params": [], "body": "NC"}}
    }`)
	p := filepath.Join(dir, "m.esm")
	writeFileString(t, p, tiModelJSON(
		`"operator_imports": [
           {"ref": "./grid.esm", "bindings": {"NC": 4}},
           {"ref": "./grid.esm", "bindings": {"NC": 8}}],`, ""))
	_, err := LoadPath(p)
	code := tiErrCode(t, err)
	if code != "operator_import_name_conflict" && code != "operator_import_index_set_conflict" {
		t.Errorf("conflicting diamond code = %s; want a §9.7.4/§9.7.5 conflict", code)
	}
	// Equal instantiation on both edges dedups cleanly.
	writeFileString(t, p, tiModelJSON(
		`"operator_imports": [
           {"ref": "./grid.esm", "bindings": {"NC": 4}},
           {"ref": "./grid.esm", "bindings": {"NC": 4}}],`, ""))
	f, err := LoadPath(p)
	if err != nil {
		t.Fatalf("equal-binding diamond should load: %v", err)
	}
	if f.IndexSets["cells"].Size == nil || *f.IndexSets["cells"].Size != 4 {
		t.Errorf("cells size = %v; want 4", f.IndexSets["cells"].Size)
	}
}

func TestTemplateImports_EdgeBindingUnknownNameAndNonInteger(t *testing.T) {
	dir := t.TempDir()
	writeFileString(t, filepath.Join(dir, "lib.esm"), `{
      "esm": "0.8.0", "metadata": {"name": "lib"},
      "metaparameters": {"N": {"type": "integer", "default": 8}},
      "operators": {"n": {"params": [], "body": "N"}}
    }`)
	p := filepath.Join(dir, "m.esm")
	writeFileString(t, p, tiModelJSON(
		`"operator_imports": [{"ref": "./lib.esm", "bindings": {"Q": 1}}],`, ""))
	_, err := LoadPath(p)
	if code := tiErrCode(t, err); code != "operator_import_unknown_name" {
		t.Errorf("unknown edge binding code = %s; want operator_import_unknown_name", code)
	}
	// A non-integer binding: the resolver-level backstop reports
	// metaparameter_type_error (via the raw resolver; the schema also rejects
	// it in the full load path).
	src := tiModelJSON(
		`"operator_imports": [{"ref": "./lib.esm", "bindings": {"N": 2.5}}],`, "")
	view := decodeFixture(t, src)
	_, rerr := resolveTemplateMachinery(view, extractTemplateOrders(src), dir, nil, resolveOpts{})
	if code := tiErrCode(t, rerr); code != "metaparameter_type_error" {
		t.Errorf("non-integer edge binding code = %s; want metaparameter_type_error", code)
	}
}

func TestTemplateImports_FoldRangesRegionsSizeExact(t *testing.T) {
	dir := t.TempDir()
	p := filepath.Join(dir, "m.esm")
	writeFileString(t, p, `{
      "esm": "1.1.0",
      "metadata": {"name": "fold"},
      "metaparameters": {"N": {"type": "integer", "default": 6}},
      "index_sets": {"cells": {"kind": "interval", "size": {"op": "*", "args": ["N", 2]}}},
      "models": {
        "M": {
          "variables": {
            "x": {"type": "unknown", "units": "1", "default": 0.5},
            "agg": {"type": "unknown", "units": "1"},
            "ma": {"type": "unknown", "units": "1"}
          },
          "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                         "rhs": {"op": "-", "args": ["x"]}},
                        {"lhs": "agg",
                         "rhs": {"op": "faq", "output_idx": ["i"], "args": ["x"],
                           "ranges": {"i": [1, {"op": "-", "args": ["N", 1]}]},
                           "expr": {"op": "*", "args": ["x", "i"]}}},
                        {"lhs": "ma",
                         "rhs": {"op": "makearray", "args": [],
                           "regions": [[[{"op": "/", "args": ["N", 2]}, "N"]]],
                           "values": [1.5]}}]
        }
      }
    }`)
	data, err := os.ReadFile(p)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	out, err := resolveAndLowerJSON(string(data), dir, nil)
	if err != nil {
		t.Fatalf("resolve+lower: %v", err)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(out), &doc); err != nil {
		t.Fatalf("decode: %v", err)
	}
	if got := mustJSON(t, doc["index_sets"]); got != `{"cells":{"kind":"interval","size":12}}` {
		t.Errorf("index_sets = %s; want cells size 12", got)
	}
	agg := tiDefinition(t, doc, "M", "agg").(map[string]any)
	if got := mustJSON(t, agg["ranges"]); got != `{"i":[1,5]}` {
		t.Errorf("agg ranges = %s; want {\"i\":[1,5]}", got)
	}
	ma := tiDefinition(t, doc, "M", "ma").(map[string]any)
	if got := mustJSON(t, ma["regions"]); got != `[[[3,6]]]` {
		t.Errorf("ma regions = %s; want [[[3,6]]]", got)
	}
	// The typed load also succeeds.
	if _, err := LoadPath(p); err != nil {
		t.Fatalf("typed Load: %v", err)
	}
}

func TestTemplateImports_ExpressionPositionSubstitutionNeverFolds(t *testing.T) {
	src := `{
      "esm": "0.8.0",
      "metadata": {"name": "subst"},
      "metaparameters": {"N": {"type": "integer", "default": 144}},
      "models": {
        "M": {
          "variables": {
            "x": {"type": "unknown", "units": "1", "default": 0.5},
            "dlon": {"type": "unknown", "units": "1"}
          },
          "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                         "rhs": {"op": "-", "args": ["x"]}},
                        {"lhs": "dlon", "rhs": {"op": "/", "args": [360, "N"]}}]
        }
      }
    }`
	out, err := resolveAndLowerJSON(src, ".", nil)
	if err != nil {
		t.Fatalf("resolve+lower: %v", err)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(out), &doc); err != nil {
		t.Fatalf("decode: %v", err)
	}
	dlon := tiDefinition(t, doc, "M", "dlon")
	if got := mustJSON(t, dlon); got != `{"args":[360,144],"op":"/"}` {
		t.Errorf("dlon = %s; want the un-folded AST division {\"args\":[360,144],\"op\":\"/\"}", got)
	}
}

func tiChainDoc(n int) string {
	var sb strings.Builder
	sb.WriteString(`{"esm": "0.8.0", "metadata": {"name": "chain"}, "models": {"M": {"operators": {`)
	for i := 1; i <= n; i++ {
		if i > 1 {
			sb.WriteString(",")
		}
		if i == n {
			fmt.Fprintf(&sb, `"c_%02d": {"params": [], "body": 1}`, i)
		} else {
			fmt.Fprintf(&sb, `"c_%02d": {"params": [], "body": {"op": "apply_operator", "args": [], "name": "c_%02d", "bindings": {}}}`, i, i+1)
		}
	}
	sb.WriteString(`},
      "variables": {"x": {"type": "unknown", "default": 0.5}},
      "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                     "rhs": {"op": "-", "args": ["x"]}}]}}}`)
	return sb.String()
}

func TestTemplateImports_BodyCompositionDepthBoundIsExact(t *testing.T) {
	// A 3-deep local chain inlines through the §9.6.3 fixpoint untouched.
	src := `{
      "esm": "0.8.0", "metadata": {"name": "chain3"},
      "models": {"M": {
        "operators": {
          "c1": {"params": [], "body": {"op": "+", "args": [1,
            {"op": "apply_operator", "args": [], "name": "c2", "bindings": {}}]}},
          "c2": {"params": [], "body": {"op": "+", "args": [2,
            {"op": "apply_operator", "args": [], "name": "c3", "bindings": {}}]}},
          "c3": {"params": [], "body": 3}
        },
        "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5},
                      "y": {"type": "unknown", "units": "1"}},
        "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                       "rhs": {"op": "-", "args": ["x"]}},
                      {"lhs": "y", "rhs": {"op": "apply_operator",
                                           "args": [], "name": "c1", "bindings": {}}}]}}}`
	v := decodeFixture(t, src)
	if err := LowerExpressionTemplates(v); err != nil {
		t.Fatalf("lowering failed: %v", err)
	}
	if got := mustJSON(t, tiDefinition(t, v, "M", "y")); got != `{"args":[1,{"args":[2,3],"op":"+"}],"op":"+"}` {
		t.Errorf("composed y = %s", got)
	}

	// Exactly MaxTemplateExpansionDepth templates chain: accepted; one more:
	// operator_body_expansion_too_deep. The depth counts TEMPLATES on the
	// longest chain — a 65-template chain is rejected, 64 accepted (the
	// shared generated fixture pins the reject side; this pins the boundary).
	okDoc := decodeFixture(t, tiChainDoc(MaxTemplateExpansionDepth))
	if err := LowerExpressionTemplates(okDoc); err != nil {
		t.Errorf("%d-template chain must be accepted, got: %v", MaxTemplateExpansionDepth, err)
	}
	badDoc := decodeFixture(t, tiChainDoc(MaxTemplateExpansionDepth+1))
	err := LowerExpressionTemplates(badDoc)
	if code := tiErrCode(t, err); code != "operator_body_expansion_too_deep" {
		t.Errorf("%d-template chain code = %s; want operator_body_expansion_too_deep",
			MaxTemplateExpansionDepth+1, code)
	}
}

func TestTemplateImports_BodyMayNotReferenceMatchRule(t *testing.T) {
	src := tiModelJSON(`"operators": {
      "rule": {"params": ["f"], "match": {"op": "lowerme", "args": ["f"]},
               "body": {"op": "*", "args": [2, "f"]}},
      "uses_rule": {"params": [], "body": {"op": "apply_operator",
                    "args": [], "name": "rule", "bindings": {"f": 1}}}
    },`, "")
	v := decodeFixture(t, src)
	err := LowerExpressionTemplates(v)
	if code := tiErrCode(t, err); code != "operator_unknown_definition" {
		t.Errorf("match-rule body reference code = %s; want operator_unknown_definition", code)
	}
}

func TestTemplateImports_MatchPatternMayNotContainApplyNode(t *testing.T) {
	// esm-spec §9.7.3: match patterns MUST NOT reference templates — the
	// match-with-apply rejection is operator_invalid_definition.
	src := tiModelJSON(`"operators": {
      "frag": {"params": [], "body": 1},
      "rule": {"params": ["f"],
               "match": {"op": "lowerme", "args": [{"op": "apply_operator",
                         "args": [], "name": "frag", "bindings": {}}]},
               "body": {"op": "*", "args": [2, "f"]}}
    },`, "")
	v := decodeFixture(t, src)
	err := LowerExpressionTemplates(v)
	if code := tiErrCode(t, err); code != "operator_invalid_definition" {
		t.Errorf("match-with-apply code = %s; want operator_invalid_definition", code)
	}
}

func TestTemplateImports_VersionGateFlagsEveryConstruct(t *testing.T) {
	for _, snippet := range []string{
		`"metaparameters": {"N": {"type": "integer"}},`,
		`"operators": {"t": {"params": [], "body": 1}},`,
	} {
		src := fmt.Sprintf(`{"esm": "0.7.0", "metadata": {"name": "old"},%s
          "models": {"M": {"variables": {"x": {"type": "unknown", "default": 0.5}},
                           "equations": []}}}`, snippet)
		v := decodeFixture(t, src)
		err := RejectTemplateImportsPreV08(v)
		if code := tiErrCode(t, err); code != "operator_import_version_too_old" {
			t.Errorf("gate code for %s = %s; want operator_import_version_too_old", snippet, code)
		}
	}
	// 0.8.0 files pass the gate.
	ok := decodeFixture(t, `{"esm": "0.8.0", "metadata": {"name": "new"},
      "metaparameters": {"N": {"type": "integer", "default": 1}},
      "operators": {"t": {"params": [], "body": 1}}}`)
	if err := RejectTemplateImportsPreV08(ok); err != nil {
		t.Errorf("0.8.0 file must pass the gate, got: %v", err)
	}
}

// A top-level `operators` block makes the document a
// template-library file, which declares none of these keys (esm-spec §9.7.1).
// Rules are component-local (§9.6.3 constraint 4), so beside a component the
// block would be visible to nothing; loading refuses it instead.
func TestTemplateImports_RootTemplatesBesideComponentPayloadRejected(t *testing.T) {
	head := `{"esm": "1.0.0", "metadata": {"name": "impure"}, "operators": {"double": {"params": ["a"], "body": {"op": "*", "args": [2, "a"]}}}, `
	for _, tc := range []struct{ key, snippet string }{
		{"models", `"models": {"M": {"variables": {"x": {"type": "unknown", "default": 1.0}}, "equations": []}}`},
		{"reaction_systems", `"reaction_systems": {"R": {"species": {}, "reactions": []}}`},
		{"data_sources", `"data_sources": {}`},
		{"coupling", `"coupling": []`},
		{"domain", `"domain": {"temporal": {}}`},
	} {
		_, err := LoadString(head + tc.snippet + "}")
		if code := tiErrCode(t, err); code != "operator_library_illegal_payload" {
			t.Errorf("%s: code = %s; want operator_library_illegal_payload", tc.key, code)
		}
	}
}

func TestTemplateImports_CrossFileChainsAccumulateDepth(t *testing.T) {
	// esm-spec §9.6.4 Option B (§9.7.3): template bodies are no longer inlined
	// at the library boundary — the references survive and merge into the
	// importer's scope, so the depth bound is checked on the FULL merged
	// reference graph. A 64-deep chain in a library PLUS a consumer template
	// referencing its head is a 65-deep chain across files, which exceeds
	// MAX_TEMPLATE_EXPANSION_DEPTH=64 and is rejected (mirroring the Julia
	// reference: the importer re-composes the merged 65-template graph).
	dir := t.TempDir()
	chain := tiChainDoc(MaxTemplateExpansionDepth)
	var chainView map[string]any
	if err := json.Unmarshal([]byte(chain), &chainView); err != nil {
		t.Fatalf("decode chain doc: %v", err)
	}
	tpl := chainView["models"].(map[string]any)["M"].(map[string]any)["operators"]
	libDoc := map[string]any{
		"esm":       "0.8.0",
		"metadata":  map[string]any{"name": "chainlib"},
		"operators": tpl,
	}
	libBytes, err := json.Marshal(libDoc)
	if err != nil {
		t.Fatalf("marshal lib: %v", err)
	}
	writeFileString(t, filepath.Join(dir, "chainlib.esm"), string(libBytes))
	p := filepath.Join(dir, "m.esm")
	writeFileString(t, p, tiModelJSON(
		`"operator_imports": [{"ref": "./chainlib.esm"}],
         "operators": {"uses_head": {"params": [],
           "body": {"op": "apply_operator", "args": [], "name": "c_01", "bindings": {}}}},`, ""))
	_, err = LoadPath(p)
	if code := tiErrCode(t, err); code != "operator_body_expansion_too_deep" {
		t.Errorf("65-deep cross-file chain code = %s; want operator_body_expansion_too_deep", code)
	}
}

func TestTemplateImports_EffectiveOrderBeatsSortedNameFallback(t *testing.T) {
	// The §9.7.4 effective declaration order is imports (array order) then
	// locals — NOT sorted template names. Here the first import's rule name
	// (`z_rule`) sorts AFTER the second's (`a_rule`), so a sorted-name
	// tie-break would pick the wrong winner; the effective sequence must pin
	// z_rule (2*x). Guards the resolver → engine declaration-order plumbing
	// that Go's unordered maps would otherwise lose.
	dir := t.TempDir()
	writeFileString(t, filepath.Join(dir, "lib_first.esm"), `{
      "esm": "0.8.0", "metadata": {"name": "lib_first"},
      "operators": {
        "z_rule": {"params": ["f"], "match": {"op": "lowerme", "args": ["f"]},
                   "body": {"op": "*", "args": [2, "f"]}}
      }
    }`)
	writeFileString(t, filepath.Join(dir, "lib_second.esm"), `{
      "esm": "0.8.0", "metadata": {"name": "lib_second"},
      "operators": {
        "a_rule": {"params": ["f"], "match": {"op": "lowerme", "args": ["f"]},
                   "body": {"op": "*", "args": [3, "f"]}}
      }
    }`)
	p := filepath.Join(dir, "m.esm")
	writeFileString(t, p, `{
      "esm": "0.8.0", "metadata": {"name": "order"},
      "models": {"M": {
        "operator_imports": [
          {"ref": "./lib_first.esm"}, {"ref": "./lib_second.esm"}],
        "variables": {"x": {"type": "unknown", "units": "1", "default": 1.5},
                      "y": {"type": "unknown", "units": "1",
                            "expression": {"op": "lowerme", "args": ["x"]}}},
        "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                       "rhs": {"op": "-", "args": ["x"]}}]}}}`)
	data, err := os.ReadFile(p)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	out, err := resolveAndLowerJSON(string(data), dir, nil)
	if err != nil {
		t.Fatalf("resolve+lower: %v", err)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(out), &doc); err != nil {
		t.Fatalf("decode: %v", err)
	}
	y := doc["models"].(map[string]any)["M"].(map[string]any)["variables"].(map[string]any)["y"].(map[string]any)
	if got := mustJSON(t, y["expression"]); got != `{"args":[2,"x"],"op":"*"}` {
		t.Errorf("y = %s; want the FIRST import's rule to win the tie (2*x)", got)
	}
}

func TestTemplateImports_ZeroParameterTemplatesAreLegal(t *testing.T) {
	// esm-spec §9.6.1 (0.8.0): params MAY be empty — a zero-parameter
	// template is a named constant fragment.
	src := `{
      "esm": "0.8.0", "metadata": {"name": "zp"},
      "models": {"M": {
        "operators": {"two": {"params": [], "body": 2}},
        "variables": {"x": {"type": "unknown", "units": "1", "default": 0.5},
                      "y": {"type": "unknown", "units": "1",
                            "expression": {"op": "apply_operator",
                                           "args": [], "name": "two", "bindings": {}}}},
        "equations": []}}}`
	v := decodeFixture(t, src)
	if err := LowerExpressionTemplates(v); err != nil {
		t.Fatalf("zero-param template must be legal, got: %v", err)
	}
	y := v["models"].(map[string]any)["M"].(map[string]any)["variables"].(map[string]any)["y"].(map[string]any)
	if got := mustJSON(t, y["expression"]); got != "2" {
		t.Errorf("y expression = %s; want 2", got)
	}
}

// tiDefinition returns the RHS of the equation whose LHS is the bare name `v` in
// a RAW document view — the defining expression of an observed unknown. esm
// 1.0.0 removed the variable `expression` field, so every rewrite/substitution
// site that used to live there is now an equation.
func tiDefinition(t *testing.T, doc map[string]any, comp, v string) any {
	t.Helper()
	model, ok := doc["models"].(map[string]any)[comp].(map[string]any)
	if !ok {
		t.Fatalf("model %q not found", comp)
	}
	eqs, _ := model["equations"].([]any)
	for _, e := range eqs {
		eq, ok := e.(map[string]any)
		if !ok {
			continue
		}
		if lhs, ok := eq["lhs"].(string); ok && lhs == v {
			return eq["rhs"]
		}
	}
	t.Fatalf("no defining equation for %s.%s", comp, v)
	return nil
}
