package esm

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
)

func TestFlatten_SingleModelNamespacesVariables(t *testing.T) {
	// The role lists are DERIVED from the equations (esm-spec §6.3.1), so `T` is
	// an ODE state because an equation differentiates it — not because it is
	// declared one. A declaration alone no longer says.
	file := &ESMFile{
		Models: map[string]Model{
			"Atmos": {
				Variables: map[string]ModelVariable{
					"T": {Type: "unknown"},
					"k": {Type: "parameter"},
				},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"T"}, Wrt: strPtr("t")},
					RHS: ExprNode{Op: "-", Args: []any{"k"}},
				}},
			},
		},
	}

	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}

	if !containsVar(flat.StateVariables, "Atmos.T") {
		t.Errorf("expected Atmos.T in state variables, got %v", flat.StateVariables)
	}
	if !containsVar(flat.Parameters, "Atmos.k") {
		t.Errorf("expected Atmos.k in parameters, got %v", flat.Parameters)
	}
	if !contains(flat.Metadata.SourceSystems, "Atmos") {
		t.Errorf("expected Atmos in source systems, got %v", flat.Metadata.SourceSystems)
	}
}

func TestFlatten_ReactionSystemNamespacesSpecies(t *testing.T) {
	file := &ESMFile{
		ReactionSystems: map[string]ReactionSystem{
			"Chem": {
				Species: map[string]Species{
					"O3": {},
				},
				Parameters: map[string]Parameter{
					"k1": {},
				},
				Reactions: []Reaction{},
			},
		},
	}

	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}

	if !containsVar(flat.StateVariables, "Chem.O3") {
		t.Errorf("expected Chem.O3 in state variables, got %v", flat.StateVariables)
	}
	if !containsVar(flat.Parameters, "Chem.k1") {
		t.Errorf("expected Chem.k1 in parameters, got %v", flat.Parameters)
	}
}

func TestFlatten_ReactionSystemHonorsSpeciesDefault(t *testing.T) {
	// A species' declared scalar `default` must flow through to the flattened
	// system's initial-value vector. Absent defaults fall back to 0.0.
	file := &ESMFile{
		ReactionSystems: map[string]ReactionSystem{
			"Chem": {
				Species: map[string]Species{
					// json.Number is what the UseNumber-based parser produces.
					"O3":  {Default: json.Number("3.0")},
					"NO2": {Default: 5.0},              // float64, as built directly in code
					"NO":  {},                          // no default -> sensible fallback (0.0)
					"O":   {Default: json.Number("0")}, // explicit zero must survive
				},
				Parameters: map[string]Parameter{"k1": {}},
				Reactions:  []Reaction{},
			},
		},
	}

	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}

	cases := map[string]float64{
		"Chem.O3":  3.0,
		"Chem.NO2": 5.0,
		"Chem.NO":  0.0,
		"Chem.O":   0.0,
	}
	for name, want := range cases {
		initial := flat.InitialValues()
		got, ok := initial[name]
		if !ok {
			t.Errorf("expected initial value for %s, got none (map=%v)", name, initial)
			continue
		}
		if got != want {
			t.Errorf("initial value for %s = %v, want %v", name, got, want)
		}
	}
}

func TestFlatten_RenderingOfNegatedTermsAndCallArguments(t *testing.T) {
	neg := func(x string) ExprNode { return ExprNode{Op: "-", Args: []any{x}} }
	sum := FlattenedEquation{RHS: ExprNode{Op: "+", Args: []any{"a", neg("b"), neg("c"), neg("d")}}}
	if got := sum.RHSString(); got != "a + -b + -c + -d" {
		t.Errorf("sum: got %q", got)
	}
	call := FlattenedEquation{RHS: ExprNode{Op: "max", Args: []any{
		0, ExprNode{Op: "-", Args: []any{"x", "y"}},
	}}}
	if got := call.RHSString(); got != "max(0, x - y)" {
		t.Errorf("call: got %q", got)
	}
}

func TestFlatten_DescribesCouplingEvent(t *testing.T) {
	file, err := LoadPath(filepath.Join(repoTestsDir(t), "end_to_end", "land_atmosphere_hydrology.esm"))
	if err != nil {
		t.Fatalf("LoadPath: %v", err)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	const want = "event(soil_moisture_saturation_runoff, continuous)"
	if !slices.Contains(flat.Metadata.CouplingRules, want) {
		t.Errorf("coupling rules %v do not include %q", flat.Metadata.CouplingRules, want)
	}
}

func TestFlatten_RecordsCouplingRules(t *testing.T) {
	file := &ESMFile{
		Models: map[string]Model{
			"A": {
				Variables: map[string]ModelVariable{"x": {Type: "unknown"}},
				Equations: []Equation{{LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")}, RHS: 0.0}},
			},
			"B": {
				Variables: map[string]ModelVariable{"y": {Type: "parameter"}},
				Equations: []Equation{},
			},
		},
		Coupling: []CouplingEntry{
			VariableMapCoupling{
				Type:      "variable_map",
				From:      "A.x",
				To:        "B.y",
				Transform: "identity",
			},
		},
	}

	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}

	if len(flat.Metadata.CouplingRules) == 0 {
		t.Fatalf("expected coupling rules to be recorded")
	}
	found := false
	for _, rule := range flat.Metadata.CouplingRules {
		if strings.Contains(rule, "variable_map") || strings.Contains(rule, "VariableMap") {
			found = true
			break
		}
	}
	if !found {
		t.Errorf("expected variable_map rule, got %v", flat.Metadata.CouplingRules)
	}
}

// TestFlatten_VariableMapSubstitutionIsTokenExact pins what the old text-splice
// substitution could only approximate: a `variable_map` targeting `B.y` rewrites
// exactly that reference and never the distinct longer name `B.y2`.
//
// It used to be a unit test on a string-rewriting helper (replaceVarToken) whose
// whole job was to re-derive token boundaries out of rendered text. The
// substitution is STRUCTURAL now — it replaces a string LEAF of the AST — so a
// prefix collision is impossible by construction, and this exercises the property
// end to end instead of the machinery that used to be needed for it.
func TestFlatten_VariableMapSubstitutionIsTokenExact(t *testing.T) {
	src := `{
	  "esm":"1.0.0",
	  "metadata":{"name":"token-exact"},
	  "models":{
	    "A":{"variables":{"p":{"type":"unknown","default":0.0},"x":{"type":"parameter","default":1.0}},
	         "equations":[{"lhs":{"op":"D","args":["p"],"wrt":"t"},"rhs":"x"}]},
	    "B":{"variables":{"q":{"type":"unknown","default":0.0},
	                      "y":{"type":"parameter","default":1.0},
	                      "y2":{"type":"parameter","default":1.0}},
	         "equations":[{"lhs":{"op":"D","args":["q"],"wrt":"t"},"rhs":{"op":"+","args":["y","y2"]}}]}
	  },
	  "coupling":[{"type":"variable_map","from":"A.x","to":"B.y","transform":"param_to_var"}]}`

	file, err := LoadString(src)
	if err != nil {
		t.Fatal(err)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	for _, eq := range flat.Equations {
		names := ExpressionNames(eq.RHS)
		if !slices.Contains(names, "B.y2") {
			continue
		}
		if slices.Contains(names, "A.x2") || !slices.Contains(names, "A.x") {
			t.Errorf("variable_map rewrote the wrong tokens: %s", showJSON(eq.RHS))
		}
		return
	}
	t.Fatal("no flattened equation referenced the mapped variables")
}

// TestFlattenEquationRendering_ReadsBack pins that a flattened equation's sides
// show as Typst math under their own names (PrintMath), which ParseMath reads
// back to the same tree: (a^b)^c and a^(b^c) both keep their grouping.
func TestFlattenEquationRendering_ReadsBack(t *testing.T) {
	inner := ExprNode{Op: "^", Args: []any{"a", "b"}}
	for _, eq := range []FlattenedEquation{
		{LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")}, RHS: ExprNode{Op: "^", Args: []any{inner, "c"}}},
		{LHS: "y", RHS: ExprNode{Op: "^", Args: []any{"a", ExprNode{Op: "^", Args: []any{"b", "c"}}}}},
	} {
		for _, side := range []struct {
			text string
			want Expression
		}{{eq.LHSString(), eq.LHS}, {eq.RHSString(), eq.RHS}} {
			names := ExpressionNames(side.want)
			if side.text != PrintMath(decodedValue(side.want), names, DocumentTypst) {
				t.Errorf("%q is not PrintMath of %s", side.text, showJSON(side.want))
			}
			got, err := ParseMath(side.text, names, DocumentTypst)
			if err != nil || !sameExpression(got, side.want) {
				t.Errorf("ParseMath(%q) = %s, %v; want %s", side.text, showJSON(got), err, showJSON(side.want))
			}
		}
	}
}

// timeDerivative is the expression D(name), wrt t.
func timeDerivative(name string) map[string]any {
	return map[string]any{"op": "D", "args": []any{name}, "wrt": "t"}
}

// containsVar reports whether an ordered flattened-variable map holds `needle`.
func containsVar(haystack []FlattenedVariable, needle string) bool {
	for _, v := range haystack {
		if v.Name == needle {
			return true
		}
	}
	return false
}

func contains(haystack []string, needle string) bool {
	for _, h := range haystack {
		if h == needle {
			return true
		}
	}
	return false
}

// --- §4.7.1 `operator_compose` translate direction ---------------------------

// twoSystemComposeFile builds A = {D(x) = -kx} and B = {D(y) = -d*y}, two
// systems whose ODE states are spelled DIFFERENTLY. Nothing but a `translate`
// entry can compose them: there is no `_var` placeholder and no shared bare
// name, so a translate map consulted in the wrong direction produces two
// separate equations instead of one summed one.
func twoSystemComposeFile(translate map[string]any) *ESMFile {
	return &ESMFile{
		Models: map[string]Model{
			"A": {
				Variables: map[string]ModelVariable{"x": {Type: "unknown"}, "k": {Type: "parameter"}},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
					RHS: ExprNode{Op: "*", Args: []any{-1.0, "k", "x"}},
				}},
			},
			"B": {
				Variables: map[string]ModelVariable{"y": {Type: "unknown"}, "d": {Type: "parameter"}},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")},
					RHS: ExprNode{Op: "*", Args: []any{-1.0, "d", "y"}},
				}},
			},
		},
		Coupling: []CouplingEntry{OperatorComposeCoupling{
			Type:      "operator_compose",
			Systems:   [2]string{"A", "B"},
			Translate: translate,
		}},
	}
}

// TestFlattenOperatorCompose_TranslateIsAKeyedBValued pins esm-spec §10.2 /
// §4.7.1 step 2: for `"systems": [A, B]` the KEYS name variables of A and the
// VALUES name variables of B. The binding indexed that map by B's dependent
// variable — backwards — so a correctly spelled map matched nothing at all and
// the whole entry was a silent no-op.
func TestFlattenOperatorCompose_TranslateIsAKeyedBValued(t *testing.T) {
	flat, err := Flatten(twoSystemComposeFile(map[string]any{"A.x": "B.y"}))
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	if len(flat.Equations) != 1 {
		t.Fatalf("expected the two ODEs to MERGE into one; got %d equations: %v",
			len(flat.Equations), flat.Equations)
	}
	eq := flat.Equations[0]
	if !sameExpression(eq.LHS, timeDerivative("A.x")) {
		t.Errorf("merged LHS = %s, want D(A.x) (A's spelling survives)", showJSON(eq.LHS))
	}
	// §4.7.1 step 4: on a TRANSLATION match B's dependent variable is rewritten
	// to A's target throughout rhs_B. Leaving `B.y` there would strand it as an
	// unknown nothing defines — its own equation was just consumed by the merge.
	names := ExpressionNames(eq.RHS)
	if slices.Contains(names, "B.y") {
		t.Errorf("merged RHS = %s; B's dependent variable must be rewritten to A.x", showJSON(eq.RHS))
	}
	if !slices.Contains(names, "A.k") || !slices.Contains(names, "B.d") {
		t.Errorf("merged RHS = %s; both systems' terms must be summed", showJSON(eq.RHS))
	}
	// B's PARAMETER keeps its own name — only the dependent variable is renamed.
	if !containsVar(flat.Parameters, "B.d") {
		t.Errorf("expected B.d to survive as a parameter, got %v", flat.Parameters)
	}
}

// TestFlattenOperatorCompose_TranslateFactorScalesBsRHS pins the `{var, factor}`
// spelling of §10.2: the factor multiplies B's contribution.
func TestFlattenOperatorCompose_TranslateFactorScalesBsRHS(t *testing.T) {
	flat, err := Flatten(twoSystemComposeFile(map[string]any{
		"A.x": map[string]any{"var": "B.y", "factor": 1e-9},
	}))
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	if len(flat.Equations) != 1 {
		t.Fatalf("expected one merged equation, got %d", len(flat.Equations))
	}
	if rhs := showJSON(flat.Equations[0].RHS); !strings.Contains(rhs, "1e-9") && !strings.Contains(rhs, "1e-09") {
		t.Errorf("merged RHS = %s; the translate factor must scale B's RHS", rhs)
	}
}

// TestFlattenOperatorCompose_DirectMatchBeatsTranslate pins §4.7.1 step 3's
// precedence AND §10.2's redundancy invariant: `_var` expansion has already
// rewritten B's dependent variable to A's own name, so the expanded equation IS
// a direct match. Consulting `translate` first let an A-keyed map hit spuriously
// on that rewritten name and redirect the match to a target that does not
// exist, turning a working composition into a ConflictingDerivativeError.
// Writing the redundant entry MUST produce the same system as omitting it.
func TestFlattenOperatorCompose_DirectMatchBeatsTranslate(t *testing.T) {
	build := func(translate map[string]any) *ESMFile {
		return &ESMFile{
			Models: map[string]Model{
				"A": {
					Variables: map[string]ModelVariable{"x": {Type: "unknown"}},
					Equations: []Equation{{
						LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
						RHS: -1.0,
					}},
				},
				"B": {
					Variables: map[string]ModelVariable{"u": {Type: "parameter"}},
					Equations: []Equation{{
						LHS: ExprNode{Op: "D", Args: []any{"_var"}, Wrt: strPtr("t")},
						RHS: ExprNode{Op: "*", Args: []any{"u", "_var"}},
					}},
				},
			},
			Coupling: []CouplingEntry{OperatorComposeCoupling{
				Type:      "operator_compose",
				Systems:   [2]string{"A", "B"},
				Translate: translate,
			}},
		}
	}

	plain, err := Flatten(build(nil))
	if err != nil {
		t.Fatalf("Flatten without translate: %v", err)
	}
	redundant, err := Flatten(build(map[string]any{"A.x": "B._var"}))
	if err != nil {
		t.Fatalf("Flatten with the redundant translate entry: %v "+
			"(§10.2: writing it MUST be harmless)", err)
	}
	if len(plain.Equations) != 1 || len(redundant.Equations) != 1 {
		t.Fatalf("expected one merged equation either way, got %d and %d",
			len(plain.Equations), len(redundant.Equations))
	}
	if a, b := showJSON(redundant.Equations[0].RHS), showJSON(plain.Equations[0].RHS); a != b {
		t.Errorf("the redundant translate entry changed the result:\n  with:    %s\n  without: %s", a, b)
	}
}

// TestOperatorCompose_UnresolvedTranslateEndpointIsRefused pins esm-spec §10.2
// "Every endpoint names a variable": a key (qualified against systems[0]) or a
// value (against systems[1]) naming nothing is `unresolved_scoped_ref`, at
// validate and at flatten, naming the endpoint. A bare value and `B._var` are
// fine; a bare `_var` KEY is not exempt.
func TestOperatorCompose_UnresolvedTranslateEndpointIsRefused(t *testing.T) {
	for _, tc := range []struct {
		name      string
		translate map[string]any
		bad       string
	}{
		{"misspelled bare key", map[string]any{"xx": "y"}, "A.xx"},
		{"misspelled bare value", map[string]any{"x": "yy"}, "B.yy"},
		{"empty bare value", map[string]any{"x": ""}, ""},
		{"empty object var", map[string]any{"x": map[string]any{"var": ""}}, ""},
		{"misspelled object var", map[string]any{"A.x": map[string]any{"var": "B.nope", "factor": 2.0}}, "B.nope"},
		{"other system's placeholder", map[string]any{"A.x": "A._var"}, "A._var"},
		{"bare _var key", map[string]any{"_var": "B.y"}, "_var"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			file := twoSystemComposeFile(tc.translate)
			entry := file.Coupling[0].(OperatorComposeCoupling)
			requireMatch := false
			entry.RequireMatch = &requireMatch
			file.Coupling[0] = entry
			_, err := Flatten(file)
			var de DiagnosticError
			if !errors.As(err, &de) || de.DiagnosticCode() != ErrorUnresolvedScopedRef ||
				!strings.Contains(err.Error(), "'"+tc.bad+"'") {
				t.Fatalf("Flatten error = %v; want %s naming %q", err, ErrorUnresolvedScopedRef, tc.bad)
			}
			found := false
			for _, se := range collectStructuralErrors(file) {
				if se.Code == ErrorUnresolvedScopedRef && se.Path == "/coupling/0" && se.Details["variable"] == tc.bad {
					found = true
				}
			}
			if !found {
				t.Errorf("validate did not report %s for %q at /coupling/0", ErrorUnresolvedScopedRef, tc.bad)
			}
		})
	}
	for _, ok := range []map[string]any{
		{"x": "y"},
		{"A.x": "_var"},
		{"A.x": "B._var"},
	} {
		// The placeholder entries merge nothing here (B has no `_var`
		// equation), which is a different refusal; only the endpoint check is
		// under test.
		file := twoSystemComposeFile(ok)
		var de DiagnosticError
		if _, err := Flatten(file); errors.As(err, &de) && de.DiagnosticCode() == ErrorUnresolvedScopedRef {
			t.Errorf("translate %v: Flatten: %v", ok, err)
		}
		for _, se := range collectStructuralErrors(file) {
			if se.Code == ErrorUnresolvedScopedRef {
				t.Errorf("translate %v: validate reported %v", ok, se)
			}
		}
	}
}

// --- §10.3 / §4.7.2 `couple` transforms and their refusals ----------------

// coupleTransformFile targets `to` with one connector equation of the given
// transform. `A.x` has a tendency; `A.c` is a bare PARAMETER with none.
func coupleTransformFile(to, transform string) *ESMFile {
	return &ESMFile{
		Models: map[string]Model{
			"A": {
				Variables: map[string]ModelVariable{
					"x": {Type: "unknown"},
					"c": {Type: "parameter"},
				},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"x"}, Wrt: strPtr("t")},
					RHS: -1.0,
				}},
			},
			"B": {
				Variables: map[string]ModelVariable{"s": {Type: "unknown"}},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"s"}, Wrt: strPtr("t")},
					RHS: 1.0,
				}},
			},
		},
		Coupling: []CouplingEntry{CouplingCouple{
			Type:    "couple",
			Systems: [2]string{"A", "B"},
			Connector: Connector{Equations: []ConnectorEquation{{
				From: "B.s", To: to, Transform: transform,
				Expression: ExprNode{Op: "*", Args: []any{2.0, "B.s"}},
			}}},
		}},
	}
}

// TestFlattenCouple_MultiplicativeWithoutTendencyIsAnError pins esm-spec §10.3
// and §4.7.2: `multiplicative` is defined against the target's EXISTING ODE RHS,
// so a `to` with no `D(to)` has nothing to multiply. The binding used to drop
// the connector equation silently, which is the one outcome a coupling
// mis-specification must not have.
func TestFlattenCouple_MultiplicativeWithoutTendencyIsAnError(t *testing.T) {
	_, err := Flatten(coupleTransformFile("A.c", "multiplicative"))
	if err == nil {
		t.Fatal("expected couple_multiplicative_no_tendency; the connector equation " +
			"was silently dropped instead")
	}
	var de *CoupleMultiplicativeNoTendencyError
	if !errors.As(err, &de) {
		t.Fatalf("error = %v (%T), want *CoupleMultiplicativeNoTendencyError", err, err)
	}
	if de.Target != "A.c" {
		t.Errorf("Target = %q, want %q (the error must NAME the target)", de.Target, "A.c")
	}
	if de.DiagnosticCode() != CodeCoupleMultiplicativeNoTendency {
		t.Errorf("DiagnosticCode = %q, want %q", de.DiagnosticCode(), CodeCoupleMultiplicativeNoTendency)
	}
	if !strings.Contains(err.Error(), CodeCoupleMultiplicativeNoTendency) {
		t.Errorf("Error() = %q; the shared \"[code] message\" form must carry the code", err)
	}
}

// subsystemMapFile builds a wrapper model whose SUBSYSTEM owns the coupling
// target: `Src.T` feeds the parameter `Wrap.inner.gain`, which `Wrap.inner`'s
// own ODE reads. `toEndpoint` is spelled by the caller so a wrong path can be
// probed against the same document.
func subsystemMapFile(toEndpoint string) *ESMFile {
	inner := map[string]any{
		"variables": map[string]any{
			"gain": map[string]any{"type": "parameter", "default": 0.0},
			"x":    map[string]any{"type": "unknown"},
		},
		"equations": []any{map[string]any{
			"lhs": map[string]any{"op": "D", "args": []any{"x"}, "wrt": "t"},
			"rhs": "gain",
		}},
	}
	return &ESMFile{
		ESM:      "1.0.0",
		Metadata: Metadata{Name: "test"},
		Models: map[string]Model{
			"Src": {
				Variables: map[string]ModelVariable{"T": {Type: "unknown"}},
				Equations: []Equation{{
					LHS: ExprNode{Op: "D", Args: []any{"T"}, Wrt: strPtr("t")},
					RHS: 1.0,
				}},
			},
			"Wrap": {Subsystems: map[string]any{"inner": inner}},
		},
		Coupling: []CouplingEntry{VariableMapCoupling{
			Type: "variable_map", From: "Src.T", To: toEndpoint, Transform: "param_to_var",
		}},
	}
}

// TestFlattenVariableMap_IntoSubsystemParameter pins esm-spec §4.6: a `to`
// endpoint reaching INTO a subsystem resolves by its FULL dot path, so the
// nested parameter is promoted away and the nested equation that read it now
// reads the source. This is the shape a two-segment endpoint resolver cannot
// express (issue #198 item 1).
func TestFlattenVariableMap_IntoSubsystemParameter(t *testing.T) {
	flat, err := Flatten(subsystemMapFile("Wrap.inner.gain"))
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	for _, p := range flat.Parameters {
		if p.Name == "Wrap.inner.gain" {
			t.Fatalf("the nested target must be promoted away, found %q", p.Name)
		}
	}
	var found bool
	for _, eq := range flat.Equations {
		if !sameExpression(eq.LHS, timeDerivative("Wrap.inner.x")) {
			continue
		}
		found = true
		if !sameExpression(eq.RHS, "Src.T") {
			t.Errorf("nested ODE RHS = %s, want %q", showJSON(eq.RHS), "Src.T")
		}
	}
	if !found {
		t.Fatal("the nested ODE did not survive flatten")
	}
}

// TestFlattenVariableMap_UnresolvedEndpointIsAnError pins the refusal. The same
// edge spelled with a MISSING segment resolves to nothing; it used to flatten
// cleanly with the coupling silently dropped — the target kept its declared
// default and nothing downstream could tell "applied" from "ignored". The
// `from` half is the NaN case: the substitution runs regardless, so consumers
// end up reading a name no table binds.
func TestFlattenVariableMap_UnresolvedEndpointIsAnError(t *testing.T) {
	for _, tc := range []struct {
		name, to, from, side, endpoint string
	}{
		{"to", "Wrap.gain", "Src.T", "to", "Wrap.gain"},
		{"from", "Wrap.inner.gain", "Src.Nope.T", "from", "Src.Nope.T"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			file := subsystemMapFile(tc.to)
			file.Coupling[0] = VariableMapCoupling{
				Type: "variable_map", From: tc.from, To: tc.to, Transform: "param_to_var",
			}
			_, err := Flatten(file)
			if err == nil {
				t.Fatal("expected a refusal; the coupling was silently dropped instead")
			}
			var ue *variableMapUnresolvedEndpointError
			if !errors.As(err, &ue) {
				t.Fatalf("error = %v (%T), want *variableMapUnresolvedEndpointError", err, err)
			}
			if ue.Side != tc.side || ue.Endpoint != tc.endpoint {
				t.Errorf("Side/Endpoint = %q/%q, want %q/%q",
					ue.Side, ue.Endpoint, tc.side, tc.endpoint)
			}
		})
	}
}

// withObserved declares `A.obs` as an unknown with no equation, and, when
// defined, gives it the defining equation `obs ~ 3`.
func withObserved(file *ESMFile, defined bool) *ESMFile {
	m := file.Models["A"]
	m.Variables["obs"] = ModelVariable{Type: "unknown"}
	if defined {
		m.Equations = append(m.Equations, Equation{LHS: "obs", RHS: 3.0})
	}
	file.Models["A"] = m
	return file
}

// TestFlattenCouple_AdditiveWithoutTendencyIsAnError pins esm-spec §10.3 and
// §4.7.2: `additive` (also the default when `transform` is absent) is defined
// against the target's EXISTING tendency, exactly as `multiplicative`. A term
// against a target with none neither creates `D(to) ~ e` nor is dropped.
func TestFlattenCouple_AdditiveWithoutTendencyIsAnError(t *testing.T) {
	for _, tc := range []struct {
		name, to, transform string
		defined             bool
	}{
		{"parameter", "A.c", "additive", false},
		{"observed", "A.obs", "additive", true},
		{"unknown without an equation", "A.obs", "additive", false},
		{"undeclared name", "A.nope", "additive", false},
		{"default transform", "A.c", "", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			_, err := Flatten(withObserved(coupleTransformFile(tc.to, tc.transform), tc.defined))
			var de *CoupleAdditiveNoTendencyError
			if !errors.As(err, &de) {
				t.Fatalf("error = %v (%T), want *CoupleAdditiveNoTendencyError", err, err)
			}
			if de.Target != tc.to {
				t.Errorf("Target = %q, want %q (the error must NAME the target)", de.Target, tc.to)
			}
			if de.DiagnosticCode() != CodeCoupleAdditiveNoTendency ||
				!strings.Contains(err.Error(), CodeCoupleAdditiveNoTendency) {
				t.Errorf("code = %q, Error() = %q; want %q in both",
					de.DiagnosticCode(), err, CodeCoupleAdditiveNoTendency)
			}
		})
	}
}

func TestFlattenCouple_WrappedTendency(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(repoTestsDir(t), "coupling", "couple_wrapped_tendency.esm"))
	if err != nil {
		t.Fatal(err)
	}
	file, err := LoadString(string(raw))
	if err != nil {
		t.Fatal(err)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	if len(flat.Equations) != 1 {
		t.Fatalf("got %d equations, want one", len(flat.Equations))
	}
	contributions := flat.Equations[0].Contributions
	if len(contributions) != 2 || contributions[1].Expr != "B.source" {
		t.Fatalf("unexpected contributions: %v", contributions)
	}
	file, err = LoadString(strings.Replace(string(raw), `"additive"`, `"replacement"`, 1))
	if err != nil {
		t.Fatal(err)
	}
	var refusal *CoupleReplacementNotAlgebraicError
	if _, err := Flatten(file); !errors.As(err, &refusal) || refusal.Target != "A.u" {
		t.Fatalf("got %v, want CoupleReplacementNotAlgebraicError for A.u", err)
	}
}

// TestFlattenCouple_ReplacementNotAlgebraicIsAnError pins esm-spec §10.3 and
// §4.7.2: `replacement` replaces an algebraic value, so `to` must be an unknown
// of some component with no tendency.
func TestFlattenCouple_ReplacementNotAlgebraicIsAnError(t *testing.T) {
	for _, tc := range []struct{ name, to string }{
		{"state with a tendency", "A.x"},
		{"parameter", "A.c"},
		{"undeclared name", "A.nope"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			_, err := Flatten(coupleTransformFile(tc.to, "replacement"))
			var de *CoupleReplacementNotAlgebraicError
			if !errors.As(err, &de) {
				t.Fatalf("error = %v (%T), want *CoupleReplacementNotAlgebraicError", err, err)
			}
			if de.Target != tc.to {
				t.Errorf("Target = %q, want %q (the error must NAME the target)", de.Target, tc.to)
			}
			if de.DiagnosticCode() != CodeCoupleReplacementNotAlgebraic ||
				!strings.Contains(err.Error(), CodeCoupleReplacementNotAlgebraic) {
				t.Errorf("code = %q, Error() = %q; want %q in both",
					de.DiagnosticCode(), err, CodeCoupleReplacementNotAlgebraic)
			}
		})
	}
}

// TestFlattenCouple_ReplacementImplicitIsAnError pins esm-spec §10.3 (Q-148):
// a `replacement` target that occurs in an implicit equation (`0 ~ c - k`) is
// refused, since that equation may already determine it.
func TestFlattenCouple_ReplacementImplicitIsAnError(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(repoTestsDir(t), "coupling", "couple_replacement_implicit.esm"))
	if err != nil {
		t.Fatal(err)
	}
	file, err := LoadString(string(raw))
	if err != nil {
		t.Fatal(err)
	}
	_, err = Flatten(file)
	var de *CoupleReplacementNotAlgebraicError
	if !errors.As(err, &de) || de.Target != "Atm.c" {
		t.Fatalf("got %v, want CoupleReplacementNotAlgebraicError naming Atm.c", err)
	}
	if !strings.Contains(err.Error(), CodeCoupleReplacementNotAlgebraic) {
		t.Errorf("Error() = %q, want the %q code", err, CodeCoupleReplacementNotAlgebraic)
	}
}

// coupleOnly returns the single equation defining `lhs`, failing otherwise.
func coupleOnly(t *testing.T, flat *FlattenedSystem, lhs any) FlattenedEquation {
	t.Helper()
	var found []FlattenedEquation
	for _, eq := range flat.Equations {
		if sameExpression(eq.LHS, lhs) {
			found = append(found, eq)
		}
	}
	if len(found) != 1 {
		t.Fatalf("%d equations define %s, want 1", len(found), showJSON(lhs))
	}
	return found[0]
}

// wantCouplingOnly asserts eq carries exactly one contribution, authored by
// coupling entry 0, whose expression is the connector's `2 * B.s`.
func wantCouplingOnly(t *testing.T, eq FlattenedEquation) {
	t.Helper()
	want := ExprNode{Op: "*", Args: []any{2.0, "B.s"}}
	if !sameExpression(eq.RHS, want) {
		t.Errorf("RHS = %s, want %s", showJSON(eq.RHS), showJSON(want))
	}
	cs := eq.contributionList()
	if len(cs) != 1 || len(cs[0].Origins) != 1 || cs[0].Origins[0].Component != "" ||
		cs[0].Origins[0].Coupling == nil || *cs[0].Origins[0].Coupling != 0 {
		t.Errorf("contributions = %+v, want one authored by {coupling: 0}", cs)
	}
}

// TestFlattenCouple_ReplacementReplacesTheObservedDefinition: an observed's
// definition becomes the connector expression, with one contribution whose
// origin is the coupling entry.
func TestFlattenCouple_ReplacementReplacesTheObservedDefinition(t *testing.T) {
	flat, err := Flatten(withObserved(coupleTransformFile("A.obs", "replacement"), true))
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	wantCouplingOnly(t, coupleOnly(t, flat, "A.obs"))
}

func TestFlattenCouple_ReplacementPromotesMultipleUnknownsInOrder(t *testing.T) {
	file := withObserved(coupleTransformFile("A.z", "replacement"), false)
	file.Models["A"].Variables["z"] = ModelVariable{Type: "unknown"}
	entry := file.Coupling[0].(CouplingCouple)
	second := entry.Connector.Equations[0]
	second.To = "A.obs"
	entry.Connector.Equations = append(entry.Connector.Equations, second)
	file.Coupling[0] = entry

	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	if got := goVarNames(flat.StateVariables); !slices.Equal(got, []string{"A.x", "B.s"}) {
		t.Errorf("remaining states = %v", got)
	}
	if got := goVarNames(flat.ObservedVariables); !slices.Equal(got, []string{"A.obs", "A.z"}) {
		t.Errorf("observed order = %v", got)
	}
}

// TestFlattenCouple_ReplacementDefinesAnUndefinedUnknown: an unknown with no
// equation takes `to ~ expression`, appended to its component, and becomes an
// observed rather than a state.
func TestFlattenCouple_ReplacementDefinesAnUndefinedUnknown(t *testing.T) {
	flat, err := Flatten(withObserved(coupleTransformFile("A.obs", "replacement"), false))
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	eq := coupleOnly(t, flat, "A.obs")
	wantCouplingOnly(t, eq)
	if eq.SourceSystem != "A" {
		t.Errorf("SourceSystem = %q, want %q", eq.SourceSystem, "A")
	}
	named := func(vs []FlattenedVariable) bool {
		return slices.ContainsFunc(vs, func(v FlattenedVariable) bool { return v.Name == "A.obs" })
	}
	if named(flat.StateVariables) {
		t.Error("a scalar unknown the connector defines must leave the state vector")
	}
	if !named(flat.ObservedVariables) {
		t.Error("a scalar unknown the connector defines must become an observed")
	}
}

// TestFlattenCouple_ReplacementSeesAnEarlierConnectorDefinition: the definition
// one connector equation creates is the target of the next, which replaces it
// rather than adding a second `to ~ e`.
func TestFlattenCouple_ReplacementSeesAnEarlierConnectorDefinition(t *testing.T) {
	file := withObserved(coupleTransformFile("A.obs", "replacement"), false)
	cp := file.Coupling[0].(CouplingCouple)
	first := cp.Connector.Equations[0]
	first.Expression = "B.s"
	cp.Connector.Equations = append([]ConnectorEquation{first}, cp.Connector.Equations...)
	file.Coupling[0] = cp

	flat, err := Flatten(file)
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	wantCouplingOnly(t, coupleOnly(t, flat, "A.obs"))
}

// TestFlattenCouple_MultiplicativeWithTendencyScalesIt is the positive control:
// with a real `D(to)` present the transform applies as before.
func TestFlattenCouple_MultiplicativeWithTendencyScalesIt(t *testing.T) {
	flat, err := Flatten(coupleTransformFile("A.x", "multiplicative"))
	if err != nil {
		t.Fatalf("Flatten: %v", err)
	}
	for _, eq := range flat.Equations {
		if !sameExpression(eq.LHS, timeDerivative("A.x")) {
			continue
		}
		if !slices.Contains(ExpressionNames(eq.RHS), "B.s") {
			t.Errorf("D(A.x) RHS = %s; the multiplicative term must be applied", showJSON(eq.RHS))
		}
		return
	}
	t.Fatal("no D(A.x) equation in the flattened system")
}

// TestFlattenCouple_MultiplicativeOntoAnObservedIsAnError pins the "an observed"
// arm of §10.3's list: a name with SOME defining equation but no TENDENCY still
// has nothing to multiply.
func TestFlattenCouple_MultiplicativeOntoAnObservedIsAnError(t *testing.T) {
	file := coupleTransformFile("A.obs", "multiplicative")
	m := file.Models["A"]
	m.Variables["obs"] = ModelVariable{Type: "unknown"}
	m.Equations = append(m.Equations, Equation{LHS: "obs", RHS: 3.0})
	file.Models["A"] = m

	_, err := Flatten(file)
	var de *CoupleMultiplicativeNoTendencyError
	if !errors.As(err, &de) {
		t.Fatalf("error = %v (%T), want *CoupleMultiplicativeNoTendencyError: an "+
			"observed carries a defining equation but no D(to) to multiply", err, err)
	}
}

// Both transforms act on the last D(to), even when a bare to ~ g follows it.
// The full flatten refuses the duplicate definition under esm-spec §4.9.4,
// so check the transformed equations at the coupling step.
func TestFlattenCouple_UsesTendencyBeforeBareDefinition(t *testing.T) {
	for _, transform := range []string{"additive", "multiplicative"} {
		t.Run(transform, func(t *testing.T) {
			file := coupleTransformFile("A.x", transform)
			m := file.Models["A"]
			m.Equations = append(m.Equations, Equation{LHS: "x", RHS: 3.0})
			file.Models["A"] = m

			_, err := Flatten(file)
			var coded DiagnosticError
			if !errors.As(err, &coded) || coded.DiagnosticCode() != ErrorEquationCountMismatch {
				t.Fatalf("Flatten error = %v, want equation_count_mismatch for the doubly defined A.x", err)
			}

			coupling, err := expandCouplingImports(file, CouplingImportOptions{})
			if err != nil {
				t.Fatal(err)
			}
			components, order, err := collectComponents(file)
			if err != nil {
				t.Fatal(err)
			}
			if err := applyCouplings(file, components, order, &FlattenMetadata{}, coupling); err != nil {
				t.Fatalf("applyCouplings: %v", err)
			}
			var sawTendency, sawAlgebraic bool
			for _, eq := range components["A"].equations {
				switch {
				case sameExpression(eq.LHS, timeDerivative("A.x")):
					sawTendency = true
					if !slices.Contains(ExpressionNames(eq.RHS), "B.s") {
						t.Errorf("D(A.x) RHS = %s; the connector must modify the tendency", showJSON(eq.RHS))
					}
				case sameExpression(eq.LHS, "A.x"):
					sawAlgebraic = true
					if slices.Contains(ExpressionNames(eq.RHS), "B.s") {
						t.Errorf("A.x RHS = %s; the algebraic equation must stay unchanged", showJSON(eq.RHS))
					}
				}
			}
			if !sawTendency || !sawAlgebraic {
				t.Fatalf("expected both D(A.x) and A.x equations, tendency=%v algebraic=%v",
					sawTendency, sawAlgebraic)
			}
		})
	}
}

func TestFlatten_ModelWithReactionSubsystem(t *testing.T) {
	file := &ESMFile{Models: map[string]Model{
		"Host": {
			Variables: map[string]ModelVariable{"y": {Type: VarTypeUnknown}},
			Equations: []Equation{
				{LHS: ExprNode{Op: "D", Args: []any{"y"}, Wrt: strPtr("t")}, RHS: "Chem.X"},
			},
			Subsystems: map[string]any{"Chem": map[string]any{
				"species":   map[string]any{"X": map[string]any{"constant": true, "default": 1.0}},
				"reactions": []any{},
			}},
		},
	}}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	if !slices.ContainsFunc(flat.Parameters, func(v FlattenedVariable) bool { return v.Name == "Host.Chem.X" }) {
		t.Fatal("flattened system is missing Host.Chem.X")
	}
	if rhs := flat.Equations[0].RHS; rhs != "Host.Chem.X" {
		t.Fatalf("equation RHS = %v, want Host.Chem.X", rhs)
	}

	file.Models["Host"].Equations[0].RHS = "Chem.missing"
	_, err = Flatten(file)
	var refusal *ExpressionTemplateError
	if !errors.As(err, &refusal) || refusal.Code != ErrorUnresolvedScopedRef || refusal.Path != "/models/Host/equations/0/rhs" {
		t.Fatalf("flatten error = %v, want unresolved_scoped_ref at the equation RHS", err)
	}
}

type countedDefault struct{ calls *int }

func (value countedDefault) MarshalJSON() ([]byte, error) {
	(*value.calls)++
	return []byte("1"), nil
}

// A subsystem variable's `update` expression is read in the subsystem
// (esm-spec §4.6, Q-150), so its parent's `vmax` resolves nowhere there:
// validate and flatten both refuse it as `undefined_variable` at the same
// pointer, rather than flatten emitting a dangling `M.Sub.vmax`.
func TestFlatten_SubsystemUpdateReadsParentNameIsRefused(t *testing.T) {
	const doc = `{
  "esm": "2.7.0",
  "metadata": {"name": "SubsystemUpdateParentName"},
  "models": {"M": {
    "variables": {"vmax": {"type": "parameter", "units": "1", "default": 9.0}},
    "equations": [],
    "subsystems": {"Sub": {
      "variables": {
        "v": {"type": "unknown", "units": "1", "default": 1.0},
        "k": {"type": "parameter", "units": "1", "default": 0.0,
              "update": {"kind": "crossing", "when": {"op": "-", "args": ["v", 0.5]},
                         "direction": "up", "expression": "vmax"}}
      },
      "equations": [{"lhs": {"op": "D", "args": ["v"], "wrt": "t"},
                     "rhs": {"op": "*", "args": [-1, "k", "v"]}}]
    }}
  }}
}`
	const pointer = "/models/M/subsystems/Sub/variables/k/update/expression"
	file, err := LoadString(doc)
	if err != nil {
		t.Fatal(err)
	}
	found := false
	for _, e := range ValidateStructuralWithCodes(file).StructuralErrors {
		found = found || (e.Code == ErrorUndefinedVariable && e.Path == pointer)
	}
	if !found {
		t.Errorf("validate did not report undefined_variable at %s", pointer)
	}
	_, err = Flatten(file)
	var refusal *ExpressionTemplateError
	if !errors.As(err, &refusal) || refusal.Code != ErrorUndefinedVariable || refusal.Path != pointer {
		t.Fatalf("flatten error = %v, want undefined_variable at %s", err, pointer)
	}
}

func TestFlatten_TypedSubsystemSerializationDoesNotGrowWithReferences(t *testing.T) {
	calls := 0
	host := Model{
		Variables: map[string]ModelVariable{"x": {Type: VarTypeUnknown}},
		Equations: []Equation{{LHS: timeDerivative("x"), RHS: "Child.k"}},
		Subsystems: map[string]any{"Child": Model{Variables: map[string]ModelVariable{
			"k": {Type: VarTypeParameter, Default: countedDefault{calls: &calls}},
			"m": {Type: VarTypeParameter, Default: 2.0},
		}}},
	}
	file := &ESMFile{Models: map[string]Model{"Host": host}}
	if _, err := Flatten(file); err != nil {
		t.Fatal(err)
	}
	first := calls

	host.Variables["y"] = ModelVariable{Type: VarTypeUnknown}
	host.Equations = append(host.Equations, Equation{LHS: timeDerivative("y"), RHS: "Child.m"})
	file.Models["Host"] = host
	calls = 0
	if _, err := Flatten(file); err != nil {
		t.Fatal(err)
	}
	if calls != first {
		t.Errorf("typed child serialized %d times with one reference and %d with two", first, calls)
	}
}

func TestFlatten_ReactionSubsystemReferencesItsOwnChild(t *testing.T) {
	keyShape := []string{"Cells"}
	n := 2
	file := &ESMFile{Models: map[string]Model{
		"Host": {Subsystems: map[string]any{"Chem": ReactionSystem{
			Species: map[string]Species{"X": {}, "Y": {}},
			Reactions: []Reaction{{
				ID: "source", Products: []SubstrateProduct{{Species: "X", Stoichiometry: 1}},
				Rate: "Rates.k",
			}},
			ConstraintEquations: []Equation{{LHS: "Y", RHS: "Rates.k"}},
			Parameters: map[string]Parameter{"p": {Update: ParameterUpdate{
				Kind: "condition", When: ExprNode{Op: ">", Args: []any{"Rates.k", 0.0}},
				Expression: ExprNode{
					Op: "faq", Reduce: strPtr("sum"), OutputIdx: []any{},
					Expr: ExprNode{Op: "index", Args: []any{"Rates.key", "i"}},
					Ranges: map[string]any{
						"i": map[string]any{"from": "Cells"},
						"j": map[string]any{"from": "Rates.cells"},
					},
					Join: []any{map[string]any{
						"on":   []any{[]any{"Rates.key", "Rates.cells"}},
						"syms": []any{"i", "j"},
					}},
				},
			}}},
			Subsystems: map[string]any{"Rates": ReactionSystem{
				Parameters: map[string]Parameter{
					"k":   {Default: 2.0},
					"key": {Shape: &keyShape},
				},
			}},
		}}},
		"Rates": {Variables: map[string]ModelVariable{
			"k":   {Type: VarTypeParameter, Default: 9.0},
			"key": {Type: VarTypeParameter, Shape: &keyShape},
		}},
	}, IndexSets: map[string]IndexSet{
		"Cells":       {Kind: "interval", Size: &n},
		"Rates.cells": {Kind: "interval", Size: &n},
	}}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	const local = "Host.Chem.Rates.k"
	for _, lhs := range []Expression{timeDerivative("Host.Chem.X"), "Host.Chem.Y"} {
		i := slices.IndexFunc(flat.Equations, func(eq FlattenedEquation) bool { return sameExpression(eq.LHS, lhs) })
		if i < 0 {
			t.Fatalf("missing equation for %v", lhs)
		}
		if rhs := flat.Equations[i].RHS; rhs != local {
			t.Errorf("equation RHS for %v = %v, want %s", lhs, rhs, local)
		}
	}
	i := slices.IndexFunc(flat.Parameters, func(v FlattenedVariable) bool { return v.Name == "Host.Chem.p" })
	if i < 0 {
		t.Fatal("missing Host.Chem.p")
	}
	rules := flat.Parameters[i].UpdateRules()
	if len(rules) != 1 ||
		!sameExpression(rules[0].When, ExprNode{Op: ">", Args: []any{local, 0.0}}) {
		t.Fatalf("update rules = %+v, want a trigger using %s", rules, local)
	}
	const localKey = "Host.Chem.Rates.key"
	faq, ok := asExprNode(rules[0].Expression)
	if !ok || faq.Op != "faq" || !sameExpression(faq.Expr, ExprNode{Op: "index", Args: []any{localKey, "i"}}) {
		t.Fatalf("update expression = %s, want a faq body using %s", showJSON(rules[0].Expression), localKey)
	}
	on := faq.Join[0].(map[string]any)["on"]
	if got, want := showJSON(on), showJSON([]any{[]any{localKey, "Rates.cells"}}); got != want {
		t.Errorf("join columns = %s, want %s", got, want)
	}
}

func TestFlatten_ReactionSystemWithMountedModel(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, "rates.esm"), json.RawMessage(`{
		"esm": "1.0.0",
		"metadata": {"name": "Rates"},
		"models": {"Rates": {
			"variables": {
				"k": {"type": "parameter", "default": 2},
				"T": {"type": "parameter", "shape": ["rec"],
					"update": {"kind": "data", "source": "Met", "from": {"file_variable": "t2m"}}}
			},
			"equations": []
		}}
	}`))
	n := 2
	file := &ESMFile{ReactionSystems: map[string]ReactionSystem{
		"Chem": {
			Species: map[string]Species{"X": {}},
			Reactions: []Reaction{{
				ID: "source", Products: []SubstrateProduct{{Species: "X", Stoichiometry: 1}},
				Rate: "Rates.k",
			}},
			Subsystems: map[string]any{"Rates": map[string]any{"ref": "rates.esm"}},
		},
	}, IndexSets: map[string]IndexSet{"rec": {Kind: "interval", Size: &n, Records: boolPtr(true)}},
		DataSources: map[string]DataSource{"Met": {
			Kind:     "grid",
			Temporal: &DataSourceTemporal{Start: strPtr("2024-05-01T00:00:00Z")},
		}},
	}
	if err := ResolveSubsystemRefs(file, dir); err != nil {
		t.Fatal(err)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	const rate = "Chem.Rates.k"
	if !slices.ContainsFunc(flat.Parameters, func(v FlattenedVariable) bool { return v.Name == rate }) {
		t.Errorf("flattened system is missing mounted parameter %s", rate)
	}
	if len(flat.LoaderFields) != 1 || flat.LoaderFields[0].Name != "Chem.Rates.T" ||
		flat.LoaderFields[0].RecordsPerSample != 2 {
		t.Errorf("loader fields = %+v, want Chem.Rates.T with two records per sample", flat.LoaderFields)
	}
	if len(flat.Equations) != 1 || !sameExpression(flat.Equations[0].LHS, timeDerivative("Chem.X")) ||
		!sameExpression(flat.Equations[0].RHS, rate) {
		t.Errorf("equations = %+v, want D(Chem.X) with rate %s", flat.Equations, rate)
	}
}

func TestFlatten_InheritsRecordShapeFromMountedModel(t *testing.T) {
	dir := t.TempDir()
	writeJSON(t, filepath.Join(dir, "forcing.esm"), json.RawMessage(`{
		"esm": "1.0.0",
		"metadata": {"name": "Forcing"},
		"models": {"Forcing": {
			"variables": {"T": {"type": "parameter", "shape": ["rec"]}},
			"equations": []
		}}
	}`))
	n := 2
	file := &ESMFile{
		Models: map[string]Model{"Met": {Variables: map[string]ModelVariable{
			"T": {Type: VarTypeParameter, Update: ParameterUpdate{
				Kind: "data", Source: "weather", From: &DataSourceBinding{FileVariable: "t2m"},
			}},
		}}},
		ReactionSystems: map[string]ReactionSystem{
			"Chem": {Subsystems: map[string]any{"Forcing": map[string]any{"ref": "forcing.esm"}}},
		},
		Coupling: []CouplingEntry{VariableMapCoupling{
			Type: "variable_map", From: "Met.T", To: "Chem.Forcing.T", Transform: "param_to_var",
		}},
		IndexSets: map[string]IndexSet{"rec": {Kind: "interval", Size: &n, Records: boolPtr(true)}},
		DataSources: map[string]DataSource{"weather": {
			Kind:     "grid",
			Temporal: &DataSourceTemporal{Start: strPtr("2024-05-01T00:00:00Z")},
		}},
	}
	if err := ResolveSubsystemRefs(file, dir); err != nil {
		t.Fatal(err)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	if len(flat.Parameters) != 1 || flat.Parameters[0].Name != "Met.T" ||
		!slices.Equal(flat.Parameters[0].Shape, []string{"rec"}) {
		t.Errorf("parameters = %+v, want Met.T with shape [rec]", flat.Parameters)
	}
	if len(flat.LoaderFields) != 1 || flat.LoaderFields[0].Name != "Met.T" ||
		flat.LoaderFields[0].RecordsPerSample != 2 {
		t.Errorf("loader fields = %+v, want Met.T with two records per sample", flat.LoaderFields)
	}
}

type countedTranslateSubsystem struct {
	model   Model
	encodes *int
}

func (sub countedTranslateSubsystem) MarshalJSON() ([]byte, error) {
	*sub.encodes++
	return json.Marshal(sub.model)
}

func TestOperatorCompose_TranslateIndexesInlineSubsystemOnce(t *testing.T) {
	file := twoSystemComposeFile(map[string]any{"x": "B.Column.y", "k": "B.Column.d"})
	file.ReactionSystems = map[string]ReactionSystem{"Chem": {
		Subsystems: map[string]any{"Child": ReactionSystem{Species: map[string]Species{"O": {}}}},
	}}
	b := file.Models["B"]
	encodes := 0
	b.Subsystems = map[string]any{"Column": countedTranslateSubsystem{model: b, encodes: &encodes}}
	b.Variables, b.Equations = nil, nil
	file.Models["B"] = b

	scan := structuralScan{file: file}
	scan.validateTranslateEndpoints(file.Coupling[0].(OperatorComposeCoupling), "/coupling/0", 0)
	scan.validateTranslateEndpoints(OperatorComposeCoupling{
		Systems: [2]string{"A", "Chem"}, Translate: map[string]any{"k": "Chem.Child.O"},
	}, "/coupling/1", 1)
	if len(scan.errors) != 0 || encodes != 1 {
		t.Fatalf("expected one subsystem decode and no errors, got %d decodes and %+v", encodes, scan.errors)
	}
}

// Each region takes the equation that writes the same elements (§4.7.1 step 3).
func TestDefinitionsInRegionsComposeRegionByRegion(t *testing.T) {
	file, err := LoadPath(filepath.Join(repoTestsDir(t), "coupling", "compose_definitions_regions.esm"))
	if err != nil {
		t.Fatal(err)
	}
	flat, err := Flatten(file)
	if err != nil {
		t.Fatal(err)
	}
	if len(flat.Equations) != 2 {
		t.Fatalf("got %d equations, want 2", len(flat.Equations))
	}
	element := flat.Equations[1]
	for _, c := range []struct {
		got  any
		want string
	}{
		{element.LHS, `{"op":"index","args":["A.w",3]}`},
		{element.RHS, `{"op":"+","args":[6,30]}`},
	} {
		if got := canonExpr(c.got); !reflect.DeepEqual(got, canonExpr(decodeFixture(t, c.want))) {
			t.Errorf("got %v, want %s", got, c.want)
		}
	}
}
