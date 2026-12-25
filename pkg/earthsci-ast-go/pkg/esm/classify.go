package esm

import (
	"sort"
	"strings"
)

// classify.go is the esm-spec §6.3.1 classification API: the pure functions of a
// model that recover the finer categories a solver needs from the TWO declared
// variable types.
//
// esm 1.0.0 declares `unknown` and `parameter` and nothing else. Which unknowns
// are ODE states, observed, or algebraic follows from the model's EQUATIONS;
// which parameters are Brownian, discrete, sampled, or constant follows from
// their `distribution` and `update`. Every binding exposes the same functions in
// its own idiom (snake_case in Julia/Python/Rust, camelCase in TypeScript,
// exported CamelCase here), and the cross-language golden is
// tests/conformance/classification/.
//
// These functions are the ONLY sanctioned way to ask these questions. A site
// that used to branch on `variable.type == "state"` calls IsODEState; one that
// branched on `"observed"` calls ObservedUnknowns. Reading a declared type to
// answer a derived question is precisely what 1.0.0 removes.
//
// Both families are PARTITIONS — every unknown lands in exactly one of the three
// unknown sets, every parameter in exactly one of the four parameter sets — and
// classification_test.go asserts it on every fixture.

// --- unknowns ---------------------------------------------------------------

// ODEStates returns the model's unknowns that appear under a time derivative
// `D(·, t)` on some equation LHS, sorted lexicographically.
//
// The derivative LHS may be WRAPPED and still credits its base variable: a bare
// `D(u)`, an indexed `D(u[i])`, and a `faq` whose `expr` is a `D(...)`
// (the whole-array spelling of an elementwise derivative) all name `u` an ODE
// state.
func ODEStates(model *Model) []string {
	if model == nil {
		return nil
	}
	states := odeStateSet(model)
	return sortedNamesIn(states, model)
}

// IsODEState reports whether the named variable is an unknown appearing under a
// time derivative on some equation LHS. It is the membership test for ODEStates
// and the replacement for every `variable.Type == "state"` branch.
func IsODEState(model *Model, name string) bool {
	if model == nil {
		return false
	}
	if v, ok := model.Variables[name]; !ok || v.Type != VarTypeUnknown {
		return false
	}
	return odeStateSet(model)[name]
}

// ObservedUnknowns returns the model's unknowns an equation DEFINES — its LHS
// naming them, bare (`y ~ f(…)`) or indexed (`y[i] ~ f(…)`, which defines the
// whole array `y`) — eliminable, materializable — sorted lexicographically.
//
// The split from AlgebraicUnknowns is SEMANTIC, not syntactic: observed when an
// equation defines the unknown, algebraic when it is only constrained. See
// observedDefinitions for how the defining form is read.
//
// An unknown that is BOTH differentiated somewhere and given a defining
// equation elsewhere is an ODE state; the three sets partition, and ODE-ness
// wins, because the defining equation is then an extra constraint on a state
// rather than that state's definition.
func ObservedUnknowns(model *Model) []string {
	if model == nil {
		return nil
	}
	states := odeStateSet(model)
	observed := map[string]bool{}
	for name := range observedDefinitions(model) {
		if !states[name] {
			observed[name] = true
		}
	}
	return sortedNamesIn(observed, model)
}

// AlgebraicUnknowns returns the model's unknowns constrained only IMPLICITLY —
// those that are neither differentiated nor DEFINED, so the only equations
// mentioning them have an expression LHS naming no single variable
// (`H*H*SO4 ~ Ksp`) or mention them on a right-hand side. Sorted
// lexicographically.
func AlgebraicUnknowns(model *Model) []string {
	if model == nil {
		return nil
	}
	states := odeStateSet(model)
	defs := observedDefinitions(model)
	algebraic := map[string]bool{}
	for name, v := range model.Variables {
		if v.Type != VarTypeUnknown {
			continue
		}
		if states[name] {
			continue
		}
		if _, ok := defs[name]; ok {
			continue
		}
		algebraic[name] = true
	}
	return sortedNamesIn(algebraic, model)
}

// ObservedDefinition returns the defining RHS of an observed unknown — the RHS
// of the first equation whose LHS names it, bare (`y ~ f(…)`) or indexed
// (`y[i] ~ f(…)`) — and whether one exists. An observed's definition lives in
// the model's `equations` (esm-spec §6.3.1), so passes that need it (units
// propagation, array-shape checking, the cadence leaf seed) read it here.
func ObservedDefinition(model *Model, name string) (Expression, bool) {
	if model == nil {
		return nil, false
	}
	rhs, ok := observedDefinitions(model)[name]
	return rhs, ok
}

// --- parameters -------------------------------------------------------------

// BrownianParameters returns the parameters whose update is `wiener` — the SDE
// noise sources, resampled every step with √dt increment scaling. Sorted
// lexicographically.
//
// With an update ARRAY a parameter is Brownian iff ANY rule is `wiener`; the
// schema forbids `wiener` inside an array, so in practice an array always means
// discrete. Checking every rule rather than the first keeps the classification
// correct on a document that slipped past a lenient schema check.
func BrownianParameters(model *Model) []string {
	return parametersWhere(model, func(v ModelVariable) bool { return isBrownianVar(v) })
}

// DiscreteParameters returns the parameters carrying any update OTHER than
// `wiener` — piecewise-constant between refreshes. Sorted lexicographically.
func DiscreteParameters(model *Model) []string {
	return parametersWhere(model, func(v ModelVariable) bool {
		return v.HasUpdate() && !isBrownianVar(v)
	})
}

// SampledParameters returns the parameters carrying a distribution and NO
// update — drawn once at setup (uncertainty quantification, ensembles). Sorted
// lexicographically.
func SampledParameters(model *Model) []string {
	return parametersWhere(model, func(v ModelVariable) bool {
		return v.Distribution != nil && !v.HasUpdate()
	})
}

// ConstantParameters returns the parameters carrying neither a distribution nor
// an update — plain constants. Sorted lexicographically.
func ConstantParameters(model *Model) []string {
	return parametersWhere(model, func(v ModelVariable) bool {
		return v.Distribution == nil && !v.HasUpdate()
	})
}

// --- system kind ------------------------------------------------------------

// SystemKind derives what the `system_kind` field declares (esm-spec §6.3.1),
// testing three conditions IN ORDER and taking the first that holds:
//
//  1. any Brownian parameter                   => "sde"
//  2. no time-derivative equation at all       => "nonlinear"
//  3. otherwise                                => "ode"
//
// Spatial derivatives do not enter the derivation: esm 2.4.0 dropped the "pde"
// kind, so a declared "pde" is deprecated and ignored (DeclaredSystemKind).
//
// Detection is a property of the EQUATIONS, never of the `domain` block: v0.8.0
// removed Domain.spatial, so `domain` carries nothing spatial and the earlier
// "spatial domain plus differential operators" rule named a test no binding
// could perform. A vestigial `domain` parameter outlived that removal by two
// releases, unread by this body and by EffectiveSystemKind's, and is gone as of
// API_SPEC.md §8 item 11: `system_kind(model)` takes the model and nothing else
// in all five bindings.
func SystemKind(model *Model) string {
	if model == nil {
		return SystemKindODE
	}
	if len(BrownianParameters(model)) > 0 {
		return SystemKindSDE
	}
	if !hasTimeDerivative(model) {
		return SystemKindNonlinear
	}
	return SystemKindODE
}

// DeclaredSystemKind returns the model's EXPLICIT `system_kind` field, or nil
// when the document declares none.
//
// It is the third of the three distinct questions the §6.3.1 system-kind family
// answers, and the only one that can say "the document did not say"
// (API_SPEC.md §8 item 11): SystemKind always derives an answer, and
// EffectiveSystemKind always produces one. Comparing this against SystemKind is
// what detects `system_kind_mismatch`.
//
// A declared "pde" counts as ABSENT: the kind was dropped at esm 2.4.0, so the
// value is deprecated and ignored (a load warns `deprecated_system_kind`), and
// the model is treated as its derived kind.
func DeclaredSystemKind(model *Model) *string {
	if model == nil || model.SystemKind == nil || *model.SystemKind == SystemKindPDE {
		return nil
	}
	return model.SystemKind
}

// EffectiveSystemKind is what a consumer choosing a solver should branch on:
// the DECLARED `system_kind` when the model carries one, and the SystemKind
// derivation otherwise (esm-spec §6.3.1, "a binding uses the derivation when
// the field is absent") — i.e. `declared ?? derived`. The two are checked
// against each other by the structural validator, which reports
// `system_kind_mismatch` when a present field contradicts the derivation — so
// by the time a document validates, the two agree.
func EffectiveSystemKind(model *Model) string {
	if declared := DeclaredSystemKind(model); declared != nil {
		return *declared
	}
	return SystemKind(model)
}

// --- shared derivation ------------------------------------------------------

// odeStateSet is the raw membership set behind ODEStates / IsODEState.
func odeStateSet(model *Model) map[string]bool {
	states := map[string]bool{}
	for _, eq := range model.Equations {
		for name := range derivativeTargets(eq.LHS) {
			if v, ok := model.Variables[name]; ok && v.Type == VarTypeUnknown {
				states[name] = true
			}
		}
	}
	return states
}

// observedDefinitions maps each unknown an equation DEFINES to that equation's
// RHS, as inLeftHandFrame gives it. The first such equation wins, so the map is stable under a (malformed)
// duplicate definition.
//
// An equation defines the unknown its LHS names, read through the LHS's BASE
// NAME: a bare `y ~ f(…)` and an indexed `y[i] ~ f(…)` both define `y`. Only a
// genuine expression LHS, one that names no single variable (`H*H*SO4 ~ Ksp`),
// is an implicit constraint and leaves its unknown algebraic (esm-spec §6.3.1).
// This used to be a bare-string test, which read the spec's old scalar-era
// wording literally and classed every arrayed definition algebraic — pushing
// its build-time work onto the per-timestep hot path, since `AlgebraicUnknowns`
// seeds the cadence partition CONTINUOUS.
func observedDefinitions(model *Model) map[string]Expression {
	defs := make(map[string]Expression)
	for _, eq := range model.Equations {
		name := definedVariableName(eq.LHS)
		if name == "" {
			continue
		}
		if v, ok := model.Variables[name]; !ok || v.Type != VarTypeUnknown {
			continue
		}
		if _, seen := defs[name]; !seen {
			defs[name] = inLeftHandFrame(eq.LHS, eq.RHS)
		}
	}
	return defs
}

// definedVariableName is the variable an equation LHS DEFINES: a bare name is
// itself, `index(u, …)` is `u`, and an `aggregate` whose `expr` is an `index` —
// the arrayed definition `y[i] ~ f(…)` as documents actually spell it — is that
// index's base. Anything else — a derivative, an `ic`, an arithmetic expression
// — names no defined variable and returns "".
//
// The aggregate unwrap mirrors collectDerivativeTargets', which already sees
// through the same shell for a `D` body. esm-spec §6.3.1 reads BOTH defining
// spellings through the LHS's BASE NAME — "an arrayed definition is observed
// exactly as its scalar counterpart is" — and neither spelling is restricted by
// rank. Without it, an array-shaped observed written
// `aggregate{k}(index(w, k)) ~ …` was credited to nobody, so ObservedUnknowns
// did not know it was an observed at all and AlgebraicUnknowns claimed it by
// elimination. §6.3.1 calls that misclassification out as load-bearing beyond
// bookkeeping: AlgebraicUnknowns seeds the CONTINUOUS cadence partition
// (CONFORMANCE_SPEC §5.7.2), whereas an observed's cadence resolves through its
// defining RHS, so the arrayed definition's build-time work lands on the
// per-timestep hot path instead.
//
// Only an `index` body unwraps, which is what keeps this NARROWER than
// graph.go's extractVariableFromLHS: that one also credits a `D`, and an
// `aggregate` whose body is a derivative (`aggregate{k}(D(u[k]))`) is the
// whole-array spelling of a TENDENCY. It makes an ODE state, not an observed,
// and crediting it here would make ObservedDefinition hand a state's derivative
// RHS to the units and cadence passes as if it were a definition.
func definedVariableName(lhs Expression) string {
	if s, ok := lhs.(string); ok {
		return s
	}
	node, ok := asExprNode(lhs)
	if !ok {
		return ""
	}
	if node.Op == "index" && len(node.Args) > 0 {
		return definedVariableName(node.Args[0])
	}
	if node.Op == "faq" && node.Expr != nil {
		if inner, ok := asExprNode(node.Expr); ok && inner.Op == "index" {
			return definedVariableName(node.Expr)
		}
	}
	return ""
}

// derivativeTargets collects the base variables one equation LHS credits as
// ODE states: the LHS is a time derivative `D(·, t)` (esm-spec §4.2's literal
// `t`) or an `faq` whose `expr` is one (the whole-array spelling of an
// elementwise derivative), and the derivative's operand names a single
// variable — bare `u`, an `index(u, i…)` gather, or an `faq` over an `index` —
// read by definedVariableName. A time derivative of an EXPRESSION
// (`D(a + b) ~ 3`) credits no variable: it is an implicit equation spelled as
// a derivative, not a derivative of any one unknown (CONFORMANCE_SPEC, the
// unsupported_construct category). Mirrors Python
// classification._derivative_targets.
func derivativeTargets(expr Expression) map[string]bool {
	out := map[string]bool{}
	collectDerivativeTargets(expr, out)
	return out
}

func collectDerivativeTargets(expr Expression, out map[string]bool) {
	node, ok := asExprNode(expr)
	if !ok {
		return
	}
	if derivativeIsTemporal(node) {
		for _, a := range node.Args {
			if name := definedVariableName(a); name != "" {
				out[name] = true
			}
		}
		return
	}
	if node.Op == "faq" && node.Expr != nil {
		collectDerivativeTargets(node.Expr, out)
	}
}

// dottedTargets holds the unknowns a document's models target by a dotted name,
// each by its full scoped name (esm-spec §4.6): `M.c` for `M.c ~ …` inside `M`,
// and `P.S.c` for `S.c ~ …` inside its parent `P`. The per-model classification
// reads a model's own names, so it does not see these.
type dottedTargets struct {
	bare           map[string]bool // named by a bare left-hand side, so inlined
	defined        map[string]bool // defined by a left-hand side of either form
	differentiated map[string]bool // under a time derivative
}

func dottedTargetsOf(models map[string]Model) dottedTargets {
	t := dottedTargets{map[string]bool{}, map[string]bool{}, map[string]bool{}}
	for name, model := range models {
		t.visit(name, &model)
	}
	return t
}

func (t dottedTargets) visit(path string, model *Model) {
	add := func(set map[string]bool, name string) {
		head, _, dotted := strings.Cut(name, ".")
		if !dotted {
			return
		}
		// A subsystem's name is read here, any other from the top level.
		if _, own := model.Subsystems[head]; own {
			name = path + "." + name
		}
		set[name] = true
	}
	for _, eq := range model.Equations {
		for name := range derivativeTargets(eq.LHS) {
			add(t.differentiated, name)
		}
		name := definedVariableName(eq.LHS)
		add(t.defined, name)
		if _, bare := eq.LHS.(string); bare {
			add(t.bare, name)
		}
	}
	for name, raw := range model.Subsystems {
		if sub, ok := decodeSubsystemAs[Model](raw); ok {
			t.visit(path+"."+name, &sub)
		}
	}
}

// derivativeIsTemporal reports whether a `D` node is the STRUCTURAL time
// derivative: `wrt` absent (esm-spec §4.2's default, which MEANS the literal
// `t`) or `wrt` naming the literal `t`. An explicit `wrt` naming anything else
// is a SPATIAL rewrite target, not a time derivative, and must NOT make its
// operand an ODE state.
//
// The axis is read through isRewriteTargetDerivative — the one accessor that
// applies the §4.2 default — so that the three layers that ask this question
// (classification here, the DAE contract in dae.go, the equation-balance check
// in validate.go) cannot answer it differently. They did: this function has
// always compared against the literal `t`, because every caller passes
// DefaultIndepVar, while dae.go and validate.go resolved the axis against
// `domain.independent_variable`. On a document declaring
// `independent_variable: "s"` that made SystemKind report `ode` for a model
// ApplyDAEContract simultaneously refused with E_NONTRIVIAL_DAE
// (EarthSciAST#407).
func derivativeIsTemporal(node ExprNode) bool {
	return node.Op == OpDerivative && !isRewriteTargetDerivative(node)
}

// hasTimeDerivative reports whether ANY equation LHS carries a time derivative,
// whether or not its operand resolves to a declared unknown. "No time-derivative
// equation at all" is what makes a system `nonlinear`.
func hasTimeDerivative(model *Model) bool {
	for _, eq := range model.Equations {
		if len(derivativeTargets(eq.LHS)) > 0 {
			return true
		}
	}
	return false
}

// isBrownianVar reports whether any of a variable's update rules is `wiener`.
func isBrownianVar(v ModelVariable) bool {
	for _, rule := range v.UpdateRules() {
		if rule.IsBrownian() {
			return true
		}
	}
	return false
}

func parametersWhere(model *Model, pred func(ModelVariable) bool) []string {
	if model == nil {
		return nil
	}
	var out []string
	for name, v := range model.Variables {
		if v.Type == VarTypeParameter && pred(v) {
			out = append(out, name)
		}
	}
	sort.Strings(out)
	return out
}

// sortedNamesIn filters a membership set down to the model's declared variables
// and returns the survivors sorted.
func sortedNamesIn(set map[string]bool, model *Model) []string {
	var out []string
	for name := range set {
		if _, ok := model.Variables[name]; ok {
			out = append(out, name)
		}
	}
	sort.Strings(out)
	return out
}
