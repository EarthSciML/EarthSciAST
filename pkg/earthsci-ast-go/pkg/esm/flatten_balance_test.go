package esm

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// The region cover of an arrayed unknown (esm-spec §4.9.4 item 2, Q-149), the
// validate-time count of item 1, and expression bounds (§6.3.2, Q-151).

// regionDoc is a one-model document whose unknown `u` (shape [x], x of size
// 10 when sized) is written by the given left-hand sides, each with right-hand
// side 0.
func regionDoc(t *testing.T, sized bool, lhss ...string) *ESMFile {
	t.Helper()
	indexSets, shape := "", ""
	if sized {
		indexSets = `"index_sets": {"x": {"kind": "interval", "size": 10}},`
		shape = `"shape": ["x"],`
	}
	eqs := make([]string, len(lhss))
	for i, lhs := range lhss {
		eqs[i] = `{"lhs": ` + lhs + `, "rhs": 0}`
	}
	doc := `{"esm": "2.6.0", "metadata": {"name": "cover"}, ` + indexSets + `
		"models": {"Rod": {"variables": {"u": {"type": "unknown", "units": "1", ` + shape + ` "default": 0.0}},
		"equations": [` + strings.Join(eqs, ", ") + `]}}}`
	file, err := LoadString(doc)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	return file
}

func dIndex(sub string) string {
	return `{"op": "D", "args": [{"op": "index", "args": ["u", ` + sub + `]}], "wrt": "t"}`
}

func faqLHS(sub, rng string) string {
	return `{"op": "faq", "args": [], "output_idx": ["i"], "expr": ` + dIndex(sub) + `, "ranges": {"i": ` + rng + `}}`
}

const plusOne = `{"op": "+", "args": ["i", 1]}`

func wantCoverRefusal(t *testing.T, err error, fragments ...string) {
	t.Helper()
	if err == nil {
		t.Fatal("flatten accepted the document, want equation_count_mismatch")
	}
	var de DiagnosticError
	if !errors.As(err, &de) || de.DiagnosticCode() != ErrorEquationCountMismatch {
		t.Fatalf("flatten refused with %v, want equation_count_mismatch", err)
	}
	for _, f := range fragments {
		if !strings.Contains(err.Error(), f) {
			t.Errorf("message %q does not name %q", err.Error(), f)
		}
	}
}

func TestRegionCoverExact(t *testing.T) {
	for _, sized := range []bool{true, false} {
		file := regionDoc(t, sized, faqLHS(plusOne, "[1, 8]"), dIndex("1"), dIndex("10"))
		if _, err := Flatten(file); err != nil {
			t.Errorf("sized=%v: flatten refused an exact cover: %v", sized, err)
		}
		if res := Validate(file); hasCode(res, ErrorEquationCountMismatch) {
			t.Errorf("sized=%v: validate counted the three region equations as more than one: %+v", sized, res.StructuralErrors)
		}
	}
	// The `[start, 1, stop]` and `{"from": …}` range forms.
	file := regionDoc(t, true, faqLHS(`"i"`, `[1, 1, 5]`), faqLHS(`{"op": "+", "args": ["i", 5]}`, `[1, 5]`))
	if _, err := Flatten(file); err != nil {
		t.Errorf("flatten refused [1,1,5] + [6,10]: %v", err)
	}
	file = regionDoc(t, true, faqLHS(`"i"`, `{"from": "x"}`))
	if _, err := Flatten(file); err != nil {
		t.Errorf("flatten refused a faq over the whole index set: %v", err)
	}
}

func TestLargeRegionCoverQueries(t *testing.T) {
	const size = 12000
	boxes := make([]regionBox, size)
	order := make([]int, size)
	for i := range boxes {
		boxes[i] = regionBox{lo: []int64{1, int64(i + 1)}, hi: []int64{2, int64(i + 1)}}
		order[i] = i
	}
	index := newRegionIndex(boxes, order, 0)
	for i, box := range boxes {
		if first := index.firstBefore(box, i); first != i {
			t.Fatalf("disjoint strip %d overlaps strip %d", i, first)
		}
	}
	for i := range boxes {
		boxes[i] = regionBox{lo: []int64{int64(i + 1)}, hi: []int64{int64(i + 1)}}
	}
	gap := firstUncovered(regionBox{lo: []int64{1}, hi: []int64{size}}, boxes[:size-1])
	if len(gap) != 1 || gap[0] != size {
		t.Fatalf("gap = %v, want [%d]", gap, size)
	}
}

func TestRegionCoverGap(t *testing.T) {
	file := regionDoc(t, true, faqLHS(plusOne, "[1, 7]"), dIndex("1"), dIndex("10"))
	_, err := Flatten(file)
	wantCoverRefusal(t, err, "Rod.u[9]", "written by no equation")
	// Undeclared extent: the space runs to the largest index written, so a
	// hole inside it is still a gap.
	file = regionDoc(t, false, dIndex("1"), dIndex("2"), dIndex("4"))
	_, err = Flatten(file)
	wantCoverRefusal(t, err, "Rod.u[3]")
}

func TestRegionCoverOverlap(t *testing.T) {
	file := regionDoc(t, true, faqLHS(plusOne, "[1, 8]"), dIndex("1"), dIndex("9"), dIndex("10"))
	_, err := Flatten(file)
	wantCoverRefusal(t, err, "Rod.u[9]", "written twice", "Rod.u[2:9]")
	// A whole-variable equation overlaps any region equation.
	file = regionDoc(t, true, `{"op": "D", "args": ["u"], "wrt": "t"}`, dIndex("3"))
	_, err = Flatten(file)
	wantCoverRefusal(t, err, "Rod.u[3]", "written twice")
}

// With no declared space the index space is the smallest box holding every
// element written, so an array indexed from an origin other than 1 covers
// exactly, and a hole inside that box is still a gap.
func TestRegionCoverUndeclaredOrigin(t *testing.T) {
	file := regionDoc(t, false, faqLHS(`"i"`, "[3, 5]"), dIndex("6"))
	if _, err := Flatten(file); err != nil {
		t.Errorf("flatten refused u written over [3, 6] with no declared shape: %v", err)
	}
	file = regionDoc(t, false, faqLHS(`"i"`, "[3, 4]"), dIndex("6"))
	_, err := Flatten(file)
	wantCoverRefusal(t, err, "Rod.u[5]", "written by no equation", "Rod.u[3:6]")

	path := filepath.Join(conformanceRepoRoot(t), "tests", "fixtures", "native_probes", "offset_origin_observed.esm")
	probe, err := LoadPath(path)
	if err != nil {
		t.Fatalf("load %s: %v", path, err)
	}
	if _, err := Flatten(probe); err != nil {
		t.Errorf("offset_origin_observed.esm: flatten: %v", err)
	}
}

func TestRegionCoverOutsideDeclaredSpace(t *testing.T) {
	file := regionDoc(t, true, faqLHS(`"i"`, "[1, 10]"), dIndex("11"))
	_, err := Flatten(file)
	wantCoverRefusal(t, err, "Rod.u[11]", "outside")
}

func TestRegionCoverTwoDimensionalGap(t *testing.T) {
	doc := `{"esm": "2.6.0", "metadata": {"name": "cover2d"},
		"index_sets": {"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 3}},
		"models": {"M": {"variables": {"u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 0.0}},
		"equations": [
			{"lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", "j"]}], "wrt": "t"}, "ranges": {"i": [1, 3], "j": [1, 2]}}, "rhs": 0},
			{"lhs": {"op": "faq", "args": [], "output_idx": ["i"], "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", 3]}], "wrt": "t"}, "ranges": {"i": [1, 2]}}, "rhs": 0}
		]}}}`
	file, err := LoadString(doc)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	// The second region's subscript 3 is a literal inside a faq, which is not
	// an analysable form: no cover check.
	if _, err := Flatten(file); err != nil {
		t.Fatalf("flatten refused a system whose cover is unanalysable: %v", err)
	}
	doc = strings.Replace(doc, `{"op": "faq", "args": [], "output_idx": ["i"], "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", 3]}], "wrt": "t"}, "ranges": {"i": [1, 2]}}`,
		`{"op": "faq", "args": [], "output_idx": ["i", "j"], "expr": {"op": "D", "args": [{"op": "index", "args": ["u", "i", {"op": "+", "args": ["j", 2]}]}], "wrt": "t"}, "ranges": {"i": [1, 2], "j": [1, 1]}}`, 1)
	file, err = LoadString(doc)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	_, err = Flatten(file)
	wantCoverRefusal(t, err, "M.u[3, 3]", "written by no equation")
}

func TestRegionCoverUnanalysableIsNotChecked(t *testing.T) {
	// The subscript 2*i is not an analysable form: the gap it leaves is not
	// checked, and the unknown still counts once.
	file := regionDoc(t, true, faqLHS(`{"op": "*", "args": [2, "i"]}`, "[1, 4]"), dIndex("10"))
	if _, err := Flatten(file); err != nil {
		t.Fatalf("flatten refused on the cover of an unanalysable region: %v", err)
	}
}

func TestRegionCoverStepped(t *testing.T) {
	odd := faqLHS(`"i"`, "[1, 2, 9]")
	onePlus := `{"op": "+", "args": [1, "i"]}`
	for name, even := range map[string]string{
		"stepped": faqLHS(`"i"`, "[2, 2, 10]"),
		"shifted": faqLHS(onePlus, "[1, 2, 10]"),
		"falling": faqLHS(`"i"`, "[10, -2, 1]"),
	} {
		if _, err := Flatten(regionDoc(t, true, odd, even)); err != nil {
			t.Errorf("%s: flatten refused an exact cover: %v", name, err)
		}
	}
	_, err := Flatten(regionDoc(t, true, odd, dIndex("10")))
	wantCoverRefusal(t, err, "Rod.u[2]", "written by no equation")
	_, err = Flatten(regionDoc(t, true, odd, faqLHS(`"i"`, "[2, 3, 8]")))
	wantCoverRefusal(t, err, "Rod.u[5]", "written twice", "Rod.u[1:2:9]")
	_, err = Flatten(regionDoc(t, false, odd))
	wantCoverRefusal(t, err, "Rod.u[2]", "written by no equation")
}

// A stepped cover is decided from starts, steps and counts, whatever its length.
func TestRegionCoverSteppedArithmetic(t *testing.T) {
	axis := func(start, step, stop int64) regionBox {
		r, ok := steppedRange(start, step, stop)
		if !ok {
			t.Fatalf("no range [%d, %d, %d]", start, step, stop)
		}
		return regionBox{lo: []int64{r.lo}, hi: []int64{r.hi}, step: []int64{r.step}}
	}
	for start := int64(1); start <= 6; start++ {
		for step := int64(1); step <= 4; step++ {
			for other := int64(1); other <= 6; other++ {
				for otherStep := int64(1); otherStep <= 4; otherStep++ {
					a, b := axis(start, step, 12), axis(other, otherStep, 11)
					want, meets := int64(0), false
					for i := int64(1); i <= 12 && !meets; i++ {
						want, meets = i, a.holds(0, i) && b.holds(0, i)
					}
					got, ok := commonIndex(a, b, 0)
					if ok != meets || (ok && got != want) {
						t.Errorf("%v and %v share %d (%v), want %d (%v)", a, b, got, ok, want, meets)
					}
				}
			}
		}
	}
	const size = 3_000_000_000_000
	space := axis(1, 1, size)
	thirds := []regionBox{axis(1, 3, size), axis(2, 3, size), axis(3, 3, size-1)}
	if gap := firstUncovered(space, thirds); gap[0] != size {
		t.Errorf("gap = %v, want [%d]", gap, int64(size))
	}
	if index, ok := commonIndex(axis(1, 1<<40, 1<<62), axis(2+(1<<41), (1<<40)+1, 1<<62), 0); ok {
		t.Errorf("shared index %d past int64 arithmetic", index)
	}
}

func TestRegionCoverFixtures(t *testing.T) {
	root := filepath.Join(conformanceRepoRoot(t), "tests", "conformance", "array_region_cover", "fixtures")
	for name, want := range map[string]string{
		"cover_exact.esm":   "",
		"cover_gap.esm":     "Rod.u[9]",
		"cover_overlap.esm": "Rod.u[9]",
	} {
		file, err := LoadPath(filepath.Join(root, name))
		if err != nil {
			t.Fatalf("%s: load: %v", name, err)
		}
		_, err = Flatten(file)
		if want == "" {
			if err != nil {
				t.Errorf("%s: flatten refused: %v", name, err)
			}
			continue
		}
		wantCoverRefusal(t, err, want)
	}
}

// Every faq fixture validates without equation_count_mismatch and flattens:
// an arrayed unknown's region equations count as one.
func TestFaqFixturesBalance(t *testing.T) {
	paths, _ := filepath.Glob(filepath.Join(conformanceRepoRoot(t), "tests", "fixtures", "faq", "*.esm"))
	if len(paths) == 0 {
		t.Fatal("no faq fixtures found")
	}
	for _, path := range paths {
		file, err := LoadPath(path)
		if err != nil {
			t.Errorf("%s: load: %v", filepath.Base(path), err)
			continue
		}
		if res := Validate(file); hasCode(res, ErrorEquationCountMismatch) {
			t.Errorf("%s: validate reports equation_count_mismatch: %+v", filepath.Base(path), res.StructuralErrors)
		}
		if _, err := Flatten(file); err != nil {
			t.Errorf("%s: flatten: %v", filepath.Base(path), err)
		}
	}
}

// The four documents the Q-153 ruling fixed flatten.
func TestQ153FixedDocumentsFlatten(t *testing.T) {
	root := filepath.Join(conformanceRepoRoot(t), "tests")
	for _, rel := range []string{
		"coupling/couple_examples.esm",
		"scoping/deep_nesting_scoped_references.esm",
		"scoping/nested_subsystems.esm",
		"scoping/scoped_reference_resolution.esm",
	} {
		file, err := LoadPath(filepath.Join(root, filepath.FromSlash(rel)))
		if err != nil {
			t.Errorf("%s: load: %v", rel, err)
			continue
		}
		if _, err := Flatten(file); err != nil {
			t.Errorf("%s: flatten: %v", rel, err)
		}
	}
}

func TestValidateCountsRegionEquationsOnce(t *testing.T) {
	// Three equations write `u`, one writes `v`: two unknowns, two equations.
	doc := `{"esm": "2.6.0", "metadata": {"name": "count"},
		"models": {"M": {"variables": {
			"u": {"type": "unknown", "units": "1", "default": 0.0},
			"v": {"type": "unknown", "units": "1", "default": 0.0}},
		"equations": [
			{"lhs": ` + faqLHS(plusOne, "[1, 8]") + `, "rhs": 0},
			{"lhs": ` + dIndex("1") + `, "rhs": 0},
			{"lhs": ` + dIndex("10") + `, "rhs": 0},
			{"lhs": {"op": "D", "args": ["v"], "wrt": "t"}, "rhs": 0}]}}}`
	file, err := LoadString(doc)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	if res := Validate(file); hasCode(res, ErrorEquationCountMismatch) {
		t.Fatalf("validate counted region equations separately: %+v", res.StructuralErrors)
	}
	// Dropping v's equation leaves one equation for two unknowns.
	file.Models["M"] = func() Model {
		m := file.Models["M"]
		m.Equations = m.Equations[:3]
		return m
	}()
	res := Validate(file)
	var found *StructuralError
	for i := range res.StructuralErrors {
		if res.StructuralErrors[i].Code == ErrorEquationCountMismatch {
			found = &res.StructuralErrors[i]
		}
	}
	if found == nil {
		t.Fatalf("validate missed the imbalance: %+v", res.StructuralErrors)
	}
	if found.Details["equations"] != 1 {
		t.Errorf("equations = %v, want 1", found.Details["equations"])
	}
}

func TestVariableBoundExpressionFixture(t *testing.T) {
	path := filepath.Join(conformanceRepoRoot(t), "tests", "valid", "variable_bound_expression.esm")
	file, err := LoadPath(path)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	v := file.Models["MESA"].Variables["E_NaCl"]
	if v.UB == nil || v.UB.Expr == nil {
		t.Fatalf("ub of E_NaCl did not load as an expression: %+v", v.UB)
	}
	if res := Validate(file); !res.IsValid || len(res.StructuralErrors) > 0 {
		t.Fatalf("validate: %+v", res.StructuralErrors)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("flatten: %v", err)
	}
	got, _ := flat.Lookup("MESA.E_NaCl")
	if !sameExpression(got.UB, mustExpr(t, `{"op": "*", "args": [0.9, "MESA.E_NaCl_max"]}`)) {
		t.Errorf("flattened ub = %#v, want 0.9 * MESA.E_NaCl_max", got.UB)
	}
	theta, _ := flat.Lookup("MESA.theta")
	if !sameExpression(theta.LB, mustExpr(t, `{"op": "-", "args": ["MESA.theta_hi", {"op": "*", "args": [0.5, "MESA.theta_hi"]}]}`)) {
		t.Errorf("flattened lb of theta = %#v", theta.LB)
	}

	// Round-trip: the bound expressions come back as written.
	out, err := ToJSON(file)
	if err != nil {
		t.Fatalf("emit: %v", err)
	}
	var emitted, authored map[string]any
	raw, _ := os.ReadFile(path)
	if err := json.Unmarshal(raw, &authored); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal([]byte(out), &emitted); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"E_NaCl", "theta"} {
		for _, b := range []string{"lb", "ub"} {
			a := authored["models"].(map[string]any)["MESA"].(map[string]any)["variables"].(map[string]any)[name].(map[string]any)[b]
			e := emitted["models"].(map[string]any)["MESA"].(map[string]any)["variables"].(map[string]any)[name].(map[string]any)[b]
			aj, _ := json.Marshal(a)
			ej, _ := json.Marshal(e)
			if string(aj) != string(ej) {
				t.Errorf("%s.%s round-trips as %s, want %s", name, b, ej, aj)
			}
		}
	}
}

func TestVariableBoundExpressionRules(t *testing.T) {
	doc := func(ub string) *ESMFile {
		t.Helper()
		file, err := LoadString(`{"esm": "2.7.0", "metadata": {"name": "b"},
			"index_sets": {"s": {"kind": "interval", "size": 2}},
			"models": {"M": {"variables": {
				"x": {"type": "unknown", "units": "1", "default": 0.0, "ub": ` + ub + `},
				"y": {"type": "unknown", "units": "1"},
				"k": {"type": "parameter", "units": "1", "default": 1.0},
				"arr": {"type": "parameter", "units": "1", "shape": ["s"], "default": [1.0, 2.0]}},
			"equations": [
				{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "k"},
				{"lhs": "y", "rhs": {"op": "*", "args": [2, "x"]}}]}}}`)
		if err != nil {
			t.Fatalf("load: %v", err)
		}
		return file
	}
	cases := []struct {
		ub, code, reference string
	}{
		{`{"op": "*", "args": [2, "k"]}`, "", ""},
		{`{"op": "*", "args": [2, "t"]}`, "", ""},
		{`{"op": "*", "args": [2, "nope"]}`, ErrorUndefinedVariable, ""},
		{`{"op": "+", "args": ["k", "arr"]}`, CodeVariableBoundShapeMismatch, "arr"},
		{`{"op": "+", "args": ["k", "x"]}`, CodeVariableBoundCircular, "x"},
		{`{"op":"+","args":["x",{"op":"faq","args":[],"expr":"x","output_idx":[],"ranges":{"x":[1,2]},"reduce":"+"}]}`, CodeVariableBoundCircular, "x"},
		{`{"op": "+", "args": ["k", "y"]}`, CodeVariableBoundCircular, "y"},
	}
	for _, c := range cases {
		res := Validate(doc(c.ub))
		var hit *StructuralError
		for i := range res.StructuralErrors {
			e := &res.StructuralErrors[i]
			if strings.HasPrefix(e.Code, "variable_bound") || e.Code == ErrorUndefinedVariable {
				hit = e
			}
		}
		if c.code == "" {
			if hit != nil {
				t.Errorf("ub %s: unexpected %s %+v", c.ub, hit.Code, hit.Details)
			}
			continue
		}
		if hit == nil || hit.Code != c.code {
			t.Errorf("ub %s: got %+v, want %s", c.ub, hit, c.code)
			continue
		}
		if hit.Path != "/models/M/variables/x/ub" {
			t.Errorf("ub %s: pointer %s, want the bound's field", c.ub, hit.Path)
		}
		if c.reference != "" && hit.Details["reference"] != c.reference {
			t.Errorf("ub %s: details.reference = %v, want %s", c.ub, hit.Details["reference"], c.reference)
		}
		if c.code == ErrorUndefinedVariable && hit.Details["variable"] != "nope" {
			t.Errorf("ub %s: details.variable = %v, want nope", c.ub, hit.Details["variable"])
		}
	}
}

// A bound's dotted reference is read by its first segment (esm-spec §4.6,
// Q-150): a head that is one of the component's own subsystem keys is read
// below it only, never as the top-level system of the same name.
func TestVariableBoundFirstSegmentRule(t *testing.T) {
	file, err := LoadString(`{"esm": "2.6.0", "metadata": {"name": "scope"},
		"models": {
			"Sub": {"variables": {"cap": {"type": "parameter", "units": "1", "default": 1.0}}, "equations": []},
			"M": {"variables": {
				"x": {"type": "unknown", "units": "1", "default": 0.0, "ub": "Sub.cap"}},
			"equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": 0}],
			"subsystems": {"Sub": {"variables": {"other": {"type": "parameter", "units": "1", "default": 1.0}}, "equations": []}}}}}`)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	res := Validate(file)
	found := false
	for _, e := range res.StructuralErrors {
		if e.Code == ErrorUndefinedVariable && e.Path == "/models/M/variables/x/ub" {
			found = true
		}
	}
	if !found {
		t.Errorf("M.x's ub `Sub.cap` resolved past M's own subsystem Sub to the top-level Sub: %+v", res.StructuralErrors)
	}
}

func mustExpr(t *testing.T, s string) Expression {
	t.Helper()
	e, err := UnmarshalExpression([]byte(s))
	if err != nil {
		t.Fatal(err)
	}
	return e
}

// A reaction system's references are read as a model's are, at every depth
// (esm-spec §4.6, §4.9.5).
func TestReactionSystemReferenceScope(t *testing.T) {
	root := filepath.Join(conformanceRepoRoot(t), "tests")
	flatten := func(rel string) (*FlattenedSystem, error) {
		file, err := LoadPath(filepath.Join(root, rel))
		if err != nil {
			t.Fatalf("%s: load: %v", rel, err)
		}
		return Flatten(file)
	}
	flat, err := flatten("valid/reaction_rate_reads_subsystem.esm")
	if err != nil {
		t.Fatal(err)
	}
	if len(flat.Equations) != 4 {
		t.Errorf("got %d equations, want 4", len(flat.Equations))
	}
	for name, want := range map[string]struct{ code, name string }{
		"undefined_names_in_reaction_subsystem.esm":  {ErrorUndefinedParameter, "'Chem.Slow.k_top'"},
		"unresolved_scoped_ref_in_reaction_rate.esm": {ErrorUnresolvedScopedRef, "'Slow.k_missing'"},
	} {
		_, err := flatten("invalid/" + name)
		if err == nil || !strings.Contains(err.Error(), want.code) || !strings.Contains(err.Error(), want.name) {
			t.Errorf("%s: got %v, want %s for %s", name, err, want.code, want.name)
		}
	}
}

// A subsystem's equations are read in the subsystem's own scope at every
// depth (esm-spec §4.6): validate reports a bare name it does not declare and
// a dotted name whose head is its own subsystem key but whose path that
// subsystem does not declare, and flatten refuses both.
func TestSubsystemEquationScope(t *testing.T) {
	root := filepath.Join(conformanceRepoRoot(t), "tests", "invalid")
	for name, want := range map[string]struct{ code, variable string }{
		"undefined_variable_in_subsystem.esm":          {ErrorUndefinedVariable, "zzz"},
		"scoped_ref_local_head_no_fallback_nested.esm": {ErrorUnresolvedScopedRef, "B.k"},
	} {
		file, err := LoadPath(filepath.Join(root, name))
		if err != nil {
			t.Fatalf("%s: load: %v", name, err)
		}
		parent := file.Models["A"]
		if want.code == ErrorUndefinedVariable {
			parent.Variables[want.variable] = ModelVariable{Type: VarTypeParameter}
		}
		raw := parent.Subsystems["S"]
		typed, ok := decodeSubsystemAs[Model](raw)
		if !ok {
			t.Fatalf("%s: decode subsystem", name)
		}
		for _, child := range []any{raw, typed, &typed} {
			parent.Subsystems["S"] = child
			file.Models["A"] = parent
			found := false
			for _, e := range Validate(file).StructuralErrors {
				if e.Code == want.code && e.Path == "/models/A/subsystems/S/equations/0/rhs" && e.Details["variable"] == want.variable {
					found = true
				}
			}
			if !found {
				t.Errorf("%s (%T): validate did not report %s for %s at the subsystem equation", name, child, want.code, want.variable)
			}
			_, err := Flatten(file)
			var de DiagnosticError
			if err == nil || !errors.As(err, &de) || de.DiagnosticCode() != want.code {
				t.Errorf("%s (%T): flatten = %v, want a %s refusal", name, child, err, want.code)
			}
		}
	}
}

func TestSubsystemsShareImplicitFlattenNames(t *testing.T) {
	file, err := LoadString(`{"esm":"2.7.0","metadata":{"name":"scope"},
		"models":{"M":{"variables":{},"equations":[]}}}`)
	if err != nil {
		t.Fatal(err)
	}
	model := file.Models["M"]
	model.Subsystems = map[string]any{}
	for i := range 128 {
		model.Subsystems[fmt.Sprintf("Cell%d", i)] = Model{
			Variables: map[string]ModelVariable{"u": {Type: VarTypeUnknown}},
			Equations: []Equation{{LHS: "u", RHS: "t"}},
		}
	}
	file.Models["M"] = model
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	if len(flat.Equations) != 128 {
		t.Fatalf("flatten emitted %d equations, want 128", len(flat.Equations))
	}
}

// An unknown defined twice — `D(x) ~ k` beside `x ~ k*3` — is reported as such,
// naming the unknown and both equations, rather than by the bare count it
// causes (esm-spec §4.9.4 item 2, CONFORMANCE_SPEC §5.52).
func TestFlattenDoublyDefinedUnknown(t *testing.T) {
	file, err := LoadString(`{"esm": "2.7.0", "metadata": {"name": "both"}, "models": {"M": {
		"variables": {"x": {"type": "unknown", "units": "1", "default": 0.0},
			"k": {"type": "parameter", "units": "1/s", "default": 1.0}},
		"equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "k"},
			{"lhs": "x", "rhs": {"op": "*", "args": ["k", 3.0]}}]}}}`)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	_, err = Flatten(file)
	// Equations are quoted as Typst math (PrintMath), where `M.x` prints `M"."x`.
	wantCoverRefusal(t, err, "M.x is targeted by",
		"`(dif M\".\"x)/(dif t) ~ M\".\"k`", "and by `M\".\"x ~ M\".\"k dot 3`")
	var et *ExpressionTemplateError
	if errors.As(err, &et) {
		if got, _ := et.Details["overtargeted"].([]string); len(got) != 1 || got[0] != "M.x" {
			t.Errorf("details.overtargeted = %v, want [M.x]", et.Details["overtargeted"])
		}
	}
}
