package esm

import (
	"encoding/json"
	"fmt"
	"maps"
	"math"
	"os"
	"slices"
	"strconv"
	"strings"
)

// flatten.go implements esm-libraries-spec §4.7.5 — coupled-system flattening —
// and the CANONICAL `FlattenedSystem` field set step 4 fixes normatively.
//
// Two properties of that field set are load-bearing and easy to lose:
//
//   - DOCUMENT ORDER. Every ordered map and list below is in the order the file
//     declares it: components in file order, variables in declaration order
//     within a component, coupling-merged entries keeping their first-occurrence
//     position. Ordering is OBSERVABLE — a parameter vector is positional — so
//     sorting, or Go's randomized map iteration, is non-conforming. Go maps lose
//     declaration order at decode, which is why ESMFile carries `keyOrders` (the
//     authored JSON key order, recorded by LoadString) and why every iteration
//     here goes through orderedKeys.
//   - FULL METADATA, NOT NAMES. Each name → variable map carries the complete
//     declared variable (units, `default`, `shape`, `update`, `distribution`), so
//     a consumer can build a solver problem from the flattened form alone.
//
// The subsets do not partition the struct, they partition their parent map:
// `brownian_parameters` and `discrete_parameters` are SUBSETS of `parameters`
// (esm-spec §6.3.1 says the four parameter sets "partition the parameters", so
// removing a wiener-updated entry from `parameters` would make the parameter
// vector's LENGTH depend on whether the model is stochastic), and
// `algebraic_variables` is a SUBSET of `state_variables` (a DAE solves for its
// algebraic unknowns; a bucket disjoint from `state_variables` emits a `u`
// vector that silently omits them).
//
// The cross-language contract is tests/conformance/flatten/cases.json, generated
// from the Python oracle; flatten_conformance_test.go drives it.

// ============================================================================
// Errors (esm-libraries-spec §4.7.6.10)
// ============================================================================

// ConflictingDerivativeError reports that two source systems define
// non-additive equations for the same dependent variable (esm-libraries-spec
// §4.7.5 step 4's over-determination check). Such a system is over-determined:
// one contribution to d[X]/dt would silently shadow the other.
type ConflictingDerivativeError struct{ Message string }

func (e *ConflictingDerivativeError) Error() string { return e.Message }

// DiagnosticCode returns the code flatten and validate share for the conflict.
func (e *ConflictingDerivativeError) DiagnosticCode() string { return ErrorConflictingDerivative }

// conflictingDerivativeSpecies returns the species, sorted by qualified name,
// that an explicit `D(X)` equation of a model and a reaction both determine
// (esm-libraries-spec §4.7.5, "Conflict detection"). A species is exempt when
// one `operator_compose` entry of coupling names both the top-level component
// that holds the equation and the species' top-level reaction system: that
// entry sums the two right-hand sides.
func conflictingDerivativeSpecies(file *ESMFile, coupling []CouplingEntry) []string {
	type explicit struct{ species, holder string }
	var derivatives []explicit
	reacting := map[string]bool{}
	var walkModel func(model *Model, path, holder string)
	var walkReactions func(rs *ReactionSystem, path string)
	walkSubsystems := func(subsystems map[string]any, path, holder string) {
		for key, raw := range subsystems {
			if isReactionSystemMap(subsystemObject(raw)) {
				if rs, ok := decodeSubsystemAs[ReactionSystem](raw); ok {
					walkReactions(&rs, path+"."+key)
				}
			} else if model, ok := decodeSubsystemAs[Model](raw); ok {
				walkModel(&model, path+"."+key, holder)
			}
		}
	}
	walkModel = func(model *Model, path, holder string) {
		for _, eq := range model.Equations {
			node, ok := asExprNode(eq.LHS)
			if !ok || node.Op != "D" || len(node.Args) == 0 {
				continue
			}
			name, ok := node.Args[0].(string)
			if !ok {
				continue
			}
			if !strings.Contains(name, ".") {
				name = path + "." + name
			}
			derivatives = append(derivatives, explicit{name, holder})
		}
		walkSubsystems(model.Subsystems, path, holder)
	}
	walkReactions = func(rs *ReactionSystem, path string) {
		for _, reaction := range rs.Reactions {
			for _, side := range [][]SubstrateProduct{reaction.Substrates, reaction.Products} {
				for _, entry := range side {
					reacting[path+"."+entry.Species] = true
				}
			}
		}
		walkSubsystems(rs.Subsystems, path, path)
	}
	for name, model := range file.Models {
		walkModel(&model, name, name)
	}
	for name, rs := range file.ReactionSystems {
		walkReactions(&rs, name)
	}

	conflicting := map[string]bool{}
	for _, d := range derivatives {
		if !reacting[d.species] {
			continue
		}
		system, _, _ := strings.Cut(d.species, ".")
		composed := slices.ContainsFunc(coupling, func(entry CouplingEntry) bool {
			compose, ok := entry.(OperatorComposeCoupling)
			return ok && slices.Contains(compose.Systems[:], d.holder) && slices.Contains(compose.Systems[:], system)
		})
		if !composed {
			conflicting[d.species] = true
		}
	}
	return sortedKeys(conflicting)
}

// CoupleMultiplicativeNoTendencyError reports that a `couple` connector equation
// applies the `multiplicative` transform to a target with no `D(to)` equation in
// the flattened system (esm-spec §10.3, esm-libraries-spec §4.7.2).
//
// Both sections define `multiplicative` against the target's EXISTING ODE
// right-hand side. When `to` names a parameter, an observed, an algebraic
// unknown, or a name nothing defines, there is no tendency to multiply and the
// operation has no meaning — so the entry is rejected rather than dropped.
//
// `additive` is refused in the same situation, with
// CoupleAdditiveNoTendencyError.
type CoupleMultiplicativeNoTendencyError struct {
	// Target is the connector equation's `to` scoped reference.
	Target  string
	Message string
}

func (e *CoupleMultiplicativeNoTendencyError) Error() string {
	return fmt.Sprintf("[%s] %s", CodeCoupleMultiplicativeNoTendency, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *CoupleMultiplicativeNoTendencyError) DiagnosticCode() string {
	return CodeCoupleMultiplicativeNoTendency
}

// CoupleAdditiveNoTendencyError reports that a `couple` connector equation
// applies the `additive` transform (the default) to a target with no `D(to)`
// equation in the flattened system (esm-spec §10.3, esm-libraries-spec §4.7.2).
//
// Both sections define `additive`, exactly as `multiplicative`, against the
// target's EXISTING ODE right-hand side: a parameter, an observed, an algebraic
// unknown or an undeclared name has no `D(to)` to add to, and the term neither
// creates one nor is dropped.
type CoupleAdditiveNoTendencyError struct {
	// Target is the connector equation's `to` scoped reference.
	Target  string
	Message string
}

func (e *CoupleAdditiveNoTendencyError) Error() string {
	return fmt.Sprintf("[%s] %s", CodeCoupleAdditiveNoTendency, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *CoupleAdditiveNoTendencyError) DiagnosticCode() string {
	return CodeCoupleAdditiveNoTendency
}

// CoupleReplacementNotAlgebraicError reports that a `couple` connector equation
// applies the `replacement` transform to a target that is not algebraic
// (esm-spec §10.3, esm-libraries-spec §4.7.2).
//
// `replacement` replaces the algebraic value of `to`, so `to` must be an
// unknown (a state or an observed) of some component with no `D(to)` equation.
// A target with a tendency, a parameter, or an undeclared name has no algebraic
// value to replace; a target that occurs in an implicit equation (`0 ~ f(to)`)
// may already be determined by it, so it is refused too.
type CoupleReplacementNotAlgebraicError struct {
	// Target is the connector equation's `to` scoped reference.
	Target  string
	Message string
}

func (e *CoupleReplacementNotAlgebraicError) Error() string {
	return fmt.Sprintf("[%s] %s", CodeCoupleReplacementNotAlgebraic, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *CoupleReplacementNotAlgebraicError) DiagnosticCode() string {
	return CodeCoupleReplacementNotAlgebraic
}

// OperatorComposeNoMergeError reports that an `operator_compose` entry merged
// NOTHING (esm-libraries-spec §4.7.1 step 5).
//
// Such an entry is indistinguishable from one that is not there: the operator
// integrates a private, decoupled system from its own defaults, the other system
// receives no contribution at all, and the only evidence is a state count one
// too high. That is the one outcome a coupling mis-specification must not have,
// so it is refused rather than reported.
//
// An operator that genuinely contributes only states of its own — a transport
// operator whose single equation defines its own wind field, say — says so with
// `require_match: false`, and is then permitted.
type OperatorComposeNoMergeError struct {
	// A and B are the entry's two systems, Systems[0] and Systems[1].
	A, B string
	// Unmatched names the dependent variables that found no counterpart, in
	// document order.
	Unmatched []string
	Message   string
}

func (e *OperatorComposeNoMergeError) Error() string {
	return fmt.Sprintf("[%s] %s", CodeOperatorComposeNoMerge, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *OperatorComposeNoMergeError) DiagnosticCode() string {
	return CodeOperatorComposeNoMerge
}

// OperatorComposeAmbiguousBareNameError reports that the bare-name fallback
// would unify two STATE variables and the document has not said which spelling
// survives (esm-libraries-spec §4.7.1 step 3).
//
// The fallback binds `A.x` to `B.x` on the strength of a shared local name
// alone. When both are states, each carries its own INITIAL CONDITION, and the
// merge has to delete one of them — so the choice decides which IC the flattened
// system integrates from. Nothing in the document expresses that choice, and
// picking one silently is how flipping the entry's `systems` order came to
// change the answer.
//
// A match where only ONE side is a state is NOT ambiguous: the other carries no
// initial condition, so the state is the owner and the merge renames onto it.
type OperatorComposeAmbiguousBareNameError struct {
	// A and B are the entry's two systems, Systems[0] and Systems[1].
	A, B string
	// BDep and TargetDep are the two spellings the fallback tried to unify.
	BDep, TargetDep string
	Message         string
}

func (e *OperatorComposeAmbiguousBareNameError) Error() string {
	return fmt.Sprintf("[%s] %s", CodeOperatorComposeAmbiguousBareName, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *OperatorComposeAmbiguousBareNameError) DiagnosticCode() string {
	return CodeOperatorComposeAmbiguousBareName
}

// OperatorComposeRequireMatchError reports that an `operator_compose` entry
// declared `require_match: true` and one of Systems[1]'s equations found no
// equation of Systems[0] to land on (esm-libraries-spec §4.7.1 step 5).
//
// Step 5 otherwise preserves an unmatched equation unchanged, and a PARTIAL
// shortfall is only a warning by default; `require_match` is the author's opt-in
// to make it fatal. A PARTIAL match fails here — there is no "some is enough"
// reading an author could rely on.
type OperatorComposeRequireMatchError struct {
	// A and B are the entry's two systems, Systems[0] and Systems[1].
	A, B string
	// Unmatched names the dependent variables that found no counterpart, in
	// document order.
	Unmatched []string
	Message   string
}

func (e *OperatorComposeRequireMatchError) Error() string {
	return fmt.Sprintf("[%s] %s", CodeOperatorComposeRequireMatchUnmatched, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *OperatorComposeRequireMatchError) DiagnosticCode() string {
	return CodeOperatorComposeRequireMatchUnmatched
}

// variableMapUnresolvedEndpointError reports that a `variable_map` endpoint
// names nothing the flattened system carries (esm-spec §4.6, §10.4).
//
// Both halves of the entry are load-bearing and both used to fail SILENTLY. A
// `to` that resolves to no parameter is simply never promoted: the document
// declares a coupling, the target keeps its declared default, and nothing
// downstream can tell "applied" from "ignored". A `from` that resolves to
// nothing is worse — the substitution still runs, so every consumer of `to` is
// rewritten to a name no table binds and the run yields NaN rather than a
// diagnostic.
//
// Same reasoning as CoupleMultiplicativeNoTendencyError: a coupling
// mis-specification must not have the one outcome that looks like success.
//
// Deliberately UNEXPORTED and carrying no stable diagnostic code.
// `api-surface.json` is the cross-binding record of what every binding exports
// ("a symbol absent from this manifest MUST NOT be exported"), and adding a
// name there — or a code to the API_SPEC §8 registry — is a five-binding
// contract change. Callers see the message; the refusal itself is what the
// shared flatten corpus pins.
type variableMapUnresolvedEndpointError struct {
	// From and To are the entry's two endpoints as authored.
	From string
	To   string
	// Side is "from" or "to" — which endpoint failed to resolve.
	Side     string
	Endpoint string
}

func (e *variableMapUnresolvedEndpointError) Error() string {
	return fmt.Sprintf(
		"flatten: variable_map(%s -> %s): the %q endpoint %q resolves to no variable, parameter "+
			"or observed in the flattened system (esm-spec §4.6, §10.4). A scoped reference walks "+
			"EVERY dot-separated segment, so a subsystem endpoint is spelled "+
			"'<Model>.<Subsystem>.<name>'.",
		e.From, e.To, e.Side, e.Endpoint)
}

// variableMapTransformError reports that an expression a coupling entry authors
// — a `variable_map` Expression transform (esm-spec §10.4) or a `couple`
// connector equation's `expression` (§10.3) — breaks a reference rule: a
// transform that does not reference the entry's `from`
// (CodeVariableMapTransformMissingFrom), or a bare name that is neither a loop
// symbol the expression binds nor the independent variable, where every other
// name MUST be fully scoped (ErrorUndefinedVariable). Pointer is the
// expression's: `/coupling/<i>/transform` or
// `/coupling/<i>/connector/equations/<j>/expression`. An `operator_compose`
// `translate` endpoint that names no variable (§10.2) is reported the same way,
// as ErrorUnresolvedScopedRef at `/coupling/<i>/translate`. Unexported for the same
// reason as variableMapUnresolvedEndpointError; callers read the code through
// DiagnosticError.
type variableMapTransformError struct {
	Code, Pointer, Message string
}

func (e *variableMapTransformError) Error() string {
	return fmt.Sprintf("[%s] %s: %s", e.Code, e.Pointer, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *variableMapTransformError) DiagnosticCode() string { return e.Code }

// operatorComposeUnresolvedTranslateError is an `operator_compose` `translate`
// endpoint that names no declared variable (esm-spec §10.2), code
// `unresolved_scoped_ref`.
type operatorComposeUnresolvedTranslateError struct{ variableMapTransformError }

// checkExpressionTransform applies the esm-spec §10.4 reference rules to a
// `variable_map` expression transform, on the authored node.
func checkExpressionTransform(entry VariableMapCoupling, index int, independent string) error {
	pointer := fmt.Sprintf("/coupling/%d/transform", index)
	if !exprReferencesVar(entry.Transform, entry.From) {
		return &variableMapTransformError{
			Code:    CodeVariableMapTransformMissingFrom,
			Pointer: pointer,
			Message: fmt.Sprintf(
				"variable_map expression transform mapping '%s' -> '%s' does not reference its source variable '%s' (esm-spec §10.4)",
				entry.From, entry.To, entry.From),
		}
	}
	return checkCouplingExpressionNames(entry.Transform, pointer, independent,
		fmt.Sprintf("variable_map expression transform mapping '%s' -> '%s'", entry.From, entry.To), "§10.4")
}

// checkCouplingExpressionNames applies the one name rule every expression a
// coupling entry authors follows (esm-spec §10.4, and §10.3 for a `couple`
// connector expression): a name is fully scoped (`System.var`), a loop symbol
// the expression itself binds, or the independent variable. The first other
// bare name is `undefined_variable` at pointer; what names it is said by what,
// and section is the spec section that states the rule for that site.
func checkCouplingExpressionNames(expr Expression, pointer, independent, what, section string) error {
	names := map[string]bool{}
	collectUnboundNames(expr, nil, names)
	for _, name := range sortedKeys(names) {
		if strings.Contains(name, ".") || name == independent {
			continue
		}
		return &variableMapTransformError{
			Code:    ErrorUndefinedVariable,
			Pointer: pointer,
			Message: fmt.Sprintf(
				"%s reads '%s', which is not fully scoped (`System.var`), not a loop symbol the expression binds, and not the independent variable '%s' (esm-spec %s)",
				what, name, independent, section),
		}
	}
	return nil
}

// collectUnboundNames adds to out every variable reference in expr that no
// enclosing node binds as a loop symbol (expressionBoundNames).
func collectUnboundNames(expr Expression, bound map[string]bool, out map[string]bool) {
	if s, ok := expr.(string); ok {
		if !bound[s] {
			out[s] = true
		}
		return
	}
	node, ok := asExprNode(expr)
	if !ok {
		return
	}
	inner := expressionBoundNames(node, bound)
	for _, child := range exprRefChildren(node) {
		collectUnboundNames(child.Child, inner, out)
	}
}

// variableMapShapeConflictError reports that a data-fed `variable_map` source's
// declared shape differs from the shape of the shaped target it replaces
// (esm-libraries-spec §4.7.3).
//
// The parameter that survives a `param_to_var` or `conversion_factor` edge is
// the SOURCE's own declaration. When the removed target is shaped, the
// rewritten equations index the source the way the target was declared, so a
// source that declares a `shape` (`[]`, a scalar buffer, included) must declare
// the target's, and a source that declares none takes it — which requires every
// target it replaces to declare the same one. Taking either shape silently
// would leave equations indexing a parameter of the wrong rank, or — with one
// source feeding two targets — make the result depend on coupling order.
//
// Unexported and without a stable diagnostic code, for the same reason as
// variableMapUnresolvedEndpointError.
type variableMapShapeConflictError struct {
	From, To    string
	SourceShape []string
	TargetShape []string
	// Shapeless is true when the source declares no `shape` and SourceShape is
	// the one it took from an earlier `param_to_var` target.
	Shapeless bool
}

func (e *variableMapShapeConflictError) Error() string {
	var why string
	if e.Shapeless {
		why = fmt.Sprintf(
			"declares no shape and took %s from an earlier param_to_var target, but this target "+
				"declares %s. A shapeless data-fed source takes its shape from the targets it "+
				"replaces, so they must all declare the same one",
			shapeString(e.SourceShape), shapeString(e.TargetShape))
	} else {
		why = fmt.Sprintf(
			"declares shape %s, but the target it replaces declares %s. The source survives with "+
				"its own declaration and the rewritten equations index it the way the target was "+
				"declared, so the two must be equal; declare %q with shape %s, or with no shape to "+
				"take the target's",
			shapeString(e.SourceShape), shapeString(e.TargetShape), e.From, shapeString(e.TargetShape))
	}
	return fmt.Sprintf("flatten: variable_map(%s -> %s): the data-fed source %q %s (esm-libraries-spec §4.7.3).",
		e.From, e.To, e.From, why)
}

func shapeString(shape []string) string {
	quoted := make([]string, len(shape))
	for i, s := range shape {
		quoted[i] = strconv.Quote(s)
	}
	return "[" + strings.Join(quoted, ", ") + "]"
}

// DimensionPromotionError reports that a variable or equation cannot be
// promoted onto the target grid (esm-libraries-spec §4.7.6): here, that the
// pointwise spatial lift (esm-spec §10.5) could not read the spatial loop
// variables off a species' operator makearray.
type DimensionPromotionError struct{ Message string }

func (e *DimensionPromotionError) Error() string { return e.Message }

// ============================================================================
// The canonical FlattenedSystem field set (esm-libraries-spec §4.7.5 step 4)
// ============================================================================

// FlattenedVariable is one variable of the flattened system, carrying the FULL
// declared metadata step 4 requires ("Full metadata, not names"): a consumer
// must be able to build a solver problem from the flattened form alone, without
// re-reading the source document.
type FlattenedVariable struct {
	// Name is the dot-namespaced name ("OU.theta").
	Name string
	// Role is the DERIVED role (esm-spec §6.3.1), never a declared type:
	// "state" (an unknown the solver advances or solves for), "observed" (an
	// unknown a bare-variable-LHS equation defines, eliminable by inlining),
	// "parameter", or "species" (a reaction-system state).
	Role string
	// SourceSystem is the component the variable came from.
	SourceSystem string
	Units        *string
	Default      any
	Description  *string
	// Shape lists the index-set names an arrayed variable is shaped over; nil
	// for a scalar.
	Shape []string
	// Update carries the declared cadence machinery verbatim (one
	// ParameterUpdate or an ordered []ParameterUpdate); read it through
	// UpdateRules.
	Update       any
	Distribution *Distribution
	// LB and UB are the variable's bounds (esm-spec §6.3.2): nil when absent,
	// a float64 for a number, and otherwise the reference as an Expression
	// carried through the flatten renaming (esm-libraries-spec §4.7.5) — a
	// namespaced name, or the replacement a scaled `variable_map` substitutes.
	LB Expression
	UB Expression
}

// UpdateRules returns the variable's update rules in declaration order,
// flattening both spellings of the ParameterUpdateSpec union (esm-spec §5.4).
func (fv FlattenedVariable) UpdateRules() []ParameterUpdate {
	return ModelVariable{Update: fv.Update}.UpdateRules()
}

// DeclaredType is the two-type esm 1.0.0 declaration ("unknown" / "parameter")
// the variable's derived Role was computed from. FlattenedSystem.DeclaredTypes
// collects it for every variable.
func (fv FlattenedVariable) DeclaredType() string {
	if fv.Role == "parameter" {
		return VarTypeParameter
	}
	return VarTypeUnknown
}

// LoaderField is a data-fed PARAMETER lowered to a flattened array input
// (esm-spec §8.5). From 1.0.0 a data source is not a component: a model
// consumes a source by declaring a parameter whose `update` is
// `{kind: "data", source: <key>, from: {file_variable}}` — the parameter IS the
// loaded field. Flatten records this descriptor per such parameter so a
// simulator can execute the source at its cadence and bind the resulting array
// into the RHS as a read-only input, keyed by the parameter's namespaced name.
type LoaderField struct {
	// Name is the namespaced parameter symbol ("Advection.u_wind").
	Name string
	// Owner is the owning component's namespaced prefix ("Advection").
	Owner string
	// Source is the `data_sources` key the parameter's update names.
	Source string
	// FileVariable is the source-file variable the binding names.
	FileVariable string
	// Cadence follows the SOURCE, not the parameter (CONFORMANCE_SPEC §5.7.2):
	// a source WITH a `temporal` block is time-varying → "discrete"; one
	// without is read once → "const".
	Cadence string
	// DataSource is the resolved `data_sources` entry.
	DataSource DataSource
	// UnitConversion is the binding's declared `unit_conversion` (§8.5), or nil.
	UnitConversion Expression
	// RecordsPerSample is the number of records the parameter receives per
	// query time, 1 or 2 (esm-spec §8.5.1), said by its record shape: 2 when
	// it begins with a record axis (an interval index set with
	// `"records": true`), else 1. With 2 the field holds the record at or
	// before the query time and its successor, stacked along the parameter's
	// first dimension. The deprecated written `records_per_sample` must agree
	// and is not read here.
	RecordsPerSample int
}

// FieldIC is one deferred `ic` equation (esm-spec §11.4.1) as a
// (state, expression) pair. An initial condition is a DATUM, not an equation of
// motion, so these are classified OUT of FlattenedSystem.Equations and reported
// only here (esm-libraries-spec §4.7.5 step 4).
type FieldIC struct {
	State string
	Expr  Expression

	// applied is load provenance: set when Expr is a bare name an application
	// expanded to. See template_origin.go.
	applied *templateOrigin
}

// FlattenedIndexSet is one entry of the flattened system's document-scoped
// index-set registry, in document order.
type FlattenedIndexSet struct {
	Name string
	Set  IndexSet
}

// FlattenedTemplate is one entry of the MERGED expression-template registry
// (esm-spec §9.6.4 rule 7, §10.7). Declaration is the raw template declaration
// (`params` + `body`, and any sidecar the document carried).
type FlattenedTemplate struct {
	Name        string
	Declaration any
}

// LiftedShape is the concrete integer grid shape the pointwise spatial lift
// (esm-spec §10.5) assigned to one lifted state variable. The state's Shape
// names the index sets of these extents, each in IndexSets
// (esm-libraries-spec §4.7.5, "Pointwise lift: index sets").
type LiftedShape struct {
	Name  string
	Shape []int
}

// FlattenedEquation is a single equation of the flattened system, with
// dot-namespaced Expression TREES on both sides.
//
// LHSString and RHSString show a side as Typst math (PrintMath).
//
// SourceSystem is the equation's SLOT OWNER: the component whose equation list
// it sits in, which decides what a later operator_compose entry can see
// (esm-libraries-spec §4.7.1 step 4). It is not provenance — a composed
// equation has one slot owner and several authors; Contributions records those.
//
// Contributions is the equation's per-term provenance (esm-libraries-spec
// §4.7.5): the ordered summands of the right-hand side, each with the component
// or coupling entry that authored it. Body() — RHS, or the `faq` body when
// Lifted — is the LEFT fold of their expressions.
//
// Lifted is true when the pointwise lift (esm-spec §10.5) wrapped the equation
// in an `faq` over the grid.
type FlattenedEquation struct {
	LHS           Expression
	RHS           Expression
	SourceSystem  string
	Contributions []Contribution
	Lifted        bool

	// applied is load provenance, as Equation's is.
	applied appliedNames
}

// LHSString shows the equation's left-hand side as Typst math under its own
// names (PrintMath, ExpressionNames).
func (e FlattenedEquation) LHSString() string { return mathText(e.LHS) }

// RHSString shows the equation's right-hand side as Typst math under its own
// names (PrintMath, ExpressionNames).
func (e FlattenedEquation) RHSString() string { return mathText(e.RHS) }

// FlattenMetadata records provenance information about the flattening operation.
type FlattenMetadata struct {
	SourceSystems []string // names of systems that were flattened
	CouplingRules []string // descriptions of coupling rules applied
	// OperatorApplies are the `operator_apply` coupling entries, recorded as
	// opaque runtime references (§4.7.5 step 3).
	OperatorApplies []string
	// Callbacks are the `callback` coupling entries, likewise.
	Callbacks []string
	// MergedVariableRenames maps every state spelling an `operator_compose`
	// renaming match DELETED onto the survivor it was folded into (issue #230).
	//
	// The flattener's own retarget reaches equation ASTs; this is the map a
	// CONSUMER that addresses a state by name needs — a parameter_overrides /
	// initial_conditions key, an output selection — to resolve a spelling the
	// merge moved out from under it. Nil for a document with no renaming merge,
	// which is the overwhelming majority.
	MergedVariableRenames map[string]string
	// PlaceholderInstances lists each intermediate of an operator model that
	// depends on `_var`, with its instances (esm-spec §6.4). One with a single
	// instance is also in MergedVariableRenames: there the authored name names
	// the instance. Nil for a document without one.
	PlaceholderInstances []PlaceholderInstances
}

// FlattenedSystem is a coupled system flattened into a single system — the
// canonical intermediate form between an ESMFile and any downstream consumer,
// and the API boundary all of graph construction, validation and simulation
// export operate on.
//
// Field-by-field this is esm-libraries-spec §4.7.5 step 4's normative table,
// transliterated per API_SPEC.md §2. Each `name → variable` ordered map is
// spelled as a SLICE of FlattenedVariable: a Go map has no order, and order is
// part of the contract, so the slice IS the ordered map and Lookup gives the
// by-name access. See the file header for the ordering and subset rules.
type FlattenedSystem struct {
	// IndependentVariables is ["t"] for a discretized system; an undiscretized
	// spatial differential adds the axes it names.
	IndependentVariables []string
	// StateVariables is the SOLVED-FOR VECTOR: every unknown the solver
	// advances or solves for — differential unknowns (including every reaction
	// species, which gets a derived D equation), PLUS AlgebraicVariables, PLUS
	// any arrayed observed that materializes into a buffer. NOT the same set as
	// esm-spec §6.3.1's ode_states.
	StateVariables []FlattenedVariable
	// Parameters is ALL parameters of every cadence, minus any promoted to
	// variables by `variable_map`.
	Parameters []FlattenedVariable
	// ObservedVariables are the unknowns an equation DEFINES, at either LHS
	// spelling (esm-spec §6.3.1). A SCALAR observed is eliminated by
	// substitution into its consumers and is NOT in StateVariables; an ARRAYED
	// one materializes into a buffer and IS, so the two lists are not a
	// partition (esm-libraries-spec §4.7.5 step 4).
	ObservedVariables []FlattenedVariable
	// AlgebraicVariables are the unknowns constrained only by an expression-LHS
	// equation. A SUBSET of StateVariables.
	AlgebraicVariables []FlattenedVariable
	// BrownianParameters are the parameters whose `update.kind` is "wiener" —
	// the SDE noise sources. A SUBSET of Parameters, not a sibling bucket:
	// SystemKind tests this bucket FIRST, so dropping it forfeits "sde".
	BrownianParameters []FlattenedVariable
	// DiscreteParameters are the parameters carrying any other `update`. A
	// SUBSET of Parameters.
	DiscreteParameters []FlattenedVariable
	// Equations are the governing equations — dynamics and constraints — with
	// coupling applied and variables dot-namespaced. Entries classified out into
	// FieldICs or InitializationEquations are REMOVED from this list.
	Equations []FlattenedEquation
	// ContinuousEvents / DiscreteEvents are the components' events,
	// dot-namespaced. They were one untyped `Events []any` bucket, which no
	// other binding has and which no consumer could dispatch on without a type
	// switch.
	ContinuousEvents []ContinuousEvent
	DiscreteEvents   []DiscreteEvent
	// Domain is the file's `domain` section, unchanged.
	Domain *Domain
	// Metadata records which components were flattened and which coupling rules
	// applied.
	Metadata FlattenMetadata
	// IndexSets is the document-scoped index-set registry, required to interpret
	// arrayed equations, plus any `_liftdim<d>_<extent>` interval the pointwise
	// lift adds.
	IndexSets []FlattenedIndexSet
	// TemplateRegistry is the merged expression-template registry (esm-spec
	// §9.6.4 rule 7, §10.7).
	TemplateRegistry []FlattenedTemplate
	// FieldICs are the explicit initial conditions (esm-spec §11.4.1,
	// §11.4.3): ic(u) ~ e or e ~ ic(u), e mentioning no `ic`, as (state, e); at
	// most one per state. Removed from Equations.
	FieldICs []FieldIC
	// InitializationEquations are every other initialization equation (esm
	// 2.5.0, esm-spec §11.4.3: one that mentions `ic`), in document order,
	// namespaced and rewritten as Equations are (esm-libraries-spec §4.7.5 step
	// 4): the equations of the initialization system. Removed from Equations.
	InitializationEquations []FlattenedEquation
	// LoaderFields are the provider-served loaded fields the system consumes.
	LoaderFields []LoaderField
	// LiftedShapes are the post-lift grid shapes for arrayed states.
	LiftedShapes []LiftedShape
}

// Lookup returns the flattened variable with the given namespaced name,
// searching the state, parameter and observed maps in that order. It is the
// by-name half of the ordered maps the slices above spell.
func (f *FlattenedSystem) Lookup(name string) (FlattenedVariable, bool) {
	if f == nil {
		return FlattenedVariable{}, false
	}
	for _, table := range [][]FlattenedVariable{f.StateVariables, f.Parameters, f.ObservedVariables} {
		for _, v := range table {
			if v.Name == name {
				return v, true
			}
		}
	}
	return FlattenedVariable{}, false
}

// DeclaredTypes maps every flattened variable's namespaced name to its DECLARED
// esm 1.0.0 type ("unknown" / "parameter").
//
// It is a derived VIEW, not a field, because the canonical field set has no
// room for a second, unordered, less informative copy of the three variable
// lists; a caller that wants the derived role or the metadata reads those.
func (f *FlattenedSystem) DeclaredTypes() map[string]string {
	out := map[string]string{}
	if f == nil {
		return out
	}
	for _, table := range [][]FlattenedVariable{f.StateVariables, f.Parameters, f.ObservedVariables} {
		for _, v := range table {
			if _, seen := out[v.Name]; !seen {
				out[v.Name] = v.DeclaredType()
			}
		}
	}
	return out
}

// InitialValues maps each state variable to its initial value: the declared
// scalar `default`, or 0.0 when it declares none.
//
// Every state variable carries its own `default` (of any type) in
// StateVariables; this method is the numeric projection of those defaults.
func (f *FlattenedSystem) InitialValues() map[string]float64 {
	out := map[string]float64{}
	if f == nil {
		return out
	}
	for _, v := range f.StateVariables {
		out[v.Name] = numericDefault(v.Default)
	}
	return out
}

// SystemKind is the flattened system's derived MTK system kind (esm-spec
// §6.3.1): "sde" / "nonlinear" / "ode", tested in that order.
//
// It is available on the flattened form precisely because BrownianParameters
// survives flattening — the derivation's first row is "any parameter in
// brownian_parameters", so a FlattenedSystem that dropped the bucket could not
// report "sde" and a consumer would integrate a stochastic system as a
// deterministic one.
func (f *FlattenedSystem) SystemKind() string {
	if f == nil {
		return SystemKindODE
	}
	model := f.classificationView()
	return SystemKind(&model)
}

// numericDefault coerces a declared `default` to a float64 initial value, or
// 0.0 when it is absent or not numeric. The parser decodes JSON numbers with
// UseNumber inside Expression slots, so json.Number is handled alongside the
// float64/int forms produced when structs are built directly in code.
func numericDefault(v any) float64 {
	switch d := v.(type) {
	case nil:
		return 0.0
	case float64:
		return d
	case float32:
		return float64(d)
	case int:
		return float64(d)
	case int64:
		return float64(d)
	case json.Number:
		if f, err := d.Float64(); err == nil {
			return f
		}
	case string:
		if f, err := strconv.ParseFloat(d, 64); err == nil {
			return f
		}
	}
	return 0.0
}

// ============================================================================
// Internal ordered variable table
// ============================================================================

// varTable is an insertion-ordered name → FlattenedVariable map. Go has no
// ordered map and document order is normative (see the file header), so every
// per-component and whole-system variable bag is one of these.
type varTable struct {
	keys []string
	m    map[string]FlattenedVariable
}

func newVarTable() *varTable {
	return &varTable{m: map[string]FlattenedVariable{}}
}

// set inserts or REPLACES v under its name, keeping an existing name's
// position (last-writer-wins on the value, first-occurrence on the position).
func (t *varTable) set(v FlattenedVariable) {
	if _, ok := t.m[v.Name]; !ok {
		t.keys = append(t.keys, v.Name)
	}
	t.m[v.Name] = v
}

func (t *varTable) has(name string) bool { _, ok := t.m[name]; return ok }

// remove deletes a name, closing the gap in the order.
func (t *varTable) remove(name string) (FlattenedVariable, bool) {
	v, ok := t.m[name]
	if !ok {
		return FlattenedVariable{}, false
	}
	delete(t.m, name)
	for i, k := range t.keys {
		if k == name {
			t.keys = append(t.keys[:i], t.keys[i+1:]...)
			break
		}
	}
	return v, true
}

// update folds other into t with varTable.set's semantics.
func (t *varTable) update(other *varTable) {
	for _, k := range other.keys {
		t.set(other.m[k])
	}
}

// slice materializes the table as the ordered slice a FlattenedSystem field is.
func (t *varTable) slice() []FlattenedVariable {
	out := make([]FlattenedVariable, 0, len(t.keys))
	for _, k := range t.keys {
		out = append(out, t.m[k])
	}
	return out
}

// selectOrdered picks `names` out of the given tables, keeping each table's
// order. The §6.3.1 accessors return SORTED name lists (a set-valued answer
// spelled as a list); membership comes from them and POSITION comes from the
// already-document-ordered table being filtered. Sorting here instead would be
// observable — a parameter vector is positional.
func selectOrdered(names map[string]bool, tables ...[]FlattenedVariable) []FlattenedVariable {
	out := []FlattenedVariable{}
	seen := map[string]bool{}
	for _, table := range tables {
		for _, v := range table {
			if names[v.Name] && !seen[v.Name] {
				seen[v.Name] = true
				out = append(out, v)
			}
		}
	}
	return out
}

// ============================================================================
// Expression helpers
// ============================================================================

// mapExprRefChildren rebuilds node with f applied to every REFERENCE-BEARING
// child (the exprRefChildren set: args, lower, upper, expr, filter, key, values,
// axes, bindings), leaving the slots exprRefNonRefSlots names — attrs, output,
// ranges, join, regions — exactly as authored.
//
// A namespacing or substitution walk must not descend into those: `attrs` holds
// a scheme NAME, `ranges`/`regions` load-time index bounds, and a `join` clause is an untyped map whose plain
// strings are handled by the dedicated, declared-local-gated namespaceJoinNames.
// Prefixing any of them rewrites a name that resolves in a different namespace.
func mapExprRefChildren(node ExprNode, f func(Expression) (Expression, error)) (ExprNode, error) {
	out, err := mapExprChildren(node, f)
	if err != nil {
		return out, err
	}
	out.Attrs = node.Attrs
	out.Ranges = node.Ranges
	out.Join = node.Join
	out.Regions = node.Regions
	return out, nil
}

// walkExprNodes calls f on every operator node reachable from expr, pre-order,
// over the reference-bearing child set.
func walkExprNodes(expr Expression, f func(ExprNode)) {
	node, ok := asExprNode(expr)
	if !ok {
		return
	}
	f(node)
	for _, child := range exprRefChildren(node) {
		walkExprNodes(child.Child, f)
	}
}

// exprHasVarPlaceholder reports whether expr mentions the `_var` operator-model
// placeholder (esm-spec §6.4) anywhere.
func exprHasVarPlaceholder(expr Expression) bool {
	if s, ok := expr.(string); ok {
		return s == operatorPlaceholderVar
	}
	node, ok := asExprNode(expr)
	if !ok {
		return false
	}
	for _, child := range exprRefChildren(node) {
		if exprHasVarPlaceholder(child.Child) {
			return true
		}
	}
	return false
}

// namespaceExprTree returns expr with every variable reference prefixed by
// `prefix.` — the port of the reference implementations' `_namespace_expr`.
//
// A bare reference (no dot) is prefixed. A dotted reference is left alone
// (already fully namespaced), EXCEPT when its head segment names one of
// `subsystemKeys` — a subsystem mounted on the component being namespaced — in
// which case the reference is subsystem-LOCAL (`raw.fuel_model`) and must be
// qualified with the owner (`LANDFIRE.raw.fuel_model`) to match the lowered
// subsystem variable name. `leaveAlone` holds the names that are not variable
// references at all: the independent variable `t` and the `_var` placeholder.
//
// `locals` is the component's own declared names, and gates ONLY the plain-string
// references a `join` clause carries (CONFORMANCE_SPEC §5.5.6) — see
// namespaceJoinNames — and the index sets and loop symbols left as written.
// The lift's loop goes around the whole expression, so a stencil's loop symbol
// is one outside the stencil too.
func namespaceExprTree(expr Expression, prefix string, leaveAlone, subsystemKeys, locals map[string]bool) Expression {
	var bound map[string]bool
	if locals != nil {
		bound = withNames(nil, stencilLoops(expr, locals))
	}
	return namespaceExprBound(expr, prefix, leaveAlone, subsystemKeys, locals, bound)
}

// namespaceExprBound is namespaceExprTree with `bound`, the loop symbols the
// enclosing nodes bind (esm-spec §4.3, "Shadowing"). A bare bound name is the
// loop index and is left alone; a dotted name is never a loop index, so its
// head is still checked against `subsystemKeys`.
func namespaceExprBound(expr Expression, prefix string, leaveAlone, subsystemKeys, locals, bound map[string]bool) Expression {
	if s, ok := expr.(string); ok {
		if leaveAlone[s] || bound[s] {
			return s
		}
		if head, _, found := strings.Cut(s, "."); found {
			if !leaveAlone[head] && subsystemKeys[head] {
				return prefix + "." + s // subsystem-local reference -> qualify
			}
			return s // already fully namespaced -> leave alone
		}
		return prefix + "." + s
	}
	node, ok := asExprNode(expr)
	if !ok {
		return expr
	}

	childBound := expressionBoundNames(node, bound)
	if locals != nil && node.Op == "faq" {
		// The index sets it lists in `args` (esm-libraries-spec §4.7.5 step 2).
		childBound = withNames(childBound, undeclaredNames(node.Args, locals))
	}

	out, _ := mapExprRefChildren(node, func(child Expression) (Expression, error) {
		return namespaceExprBound(child, prefix, leaveAlone, subsystemKeys, locals, childBound), nil
	})
	if len(out.Join) > 0 && (len(locals) > 0 || len(subsystemKeys) > 0) {
		// Join keys use this node's own loop symbols and range sources.
		// childBound also includes enclosing nodes' loop symbols.
		binders := make(map[string]bool, len(out.OutputIdx)+len(out.Ranges))
		for _, s := range out.OutputIdx {
			if name, ok := s.(string); ok {
				binders[name] = true
			}
		}
		var rangeSets map[string]bool
		for name, spec := range out.Ranges {
			binders[name] = true
			if set := rangeFromName(spec); set != "" {
				if rangeSets == nil {
					rangeSets = make(map[string]bool, len(out.Ranges))
				}
				rangeSets[set] = true
			}
		}
		out.Join = namespaceJoinNames(out.Join, binders, rangeSets, prefix, subsystemKeys, locals)
	}
	return out
}

// stencilLoops returns the loop symbols of the operator `makearray` nodes in
// expr: the names their values read in a subscript, which the pointwise lift
// binds later (esm-libraries-spec §4.7.5 step 2). A name in locals is a
// variable, so it is never one of these.
func stencilLoops(expr Expression, locals map[string]bool) []string {
	var names []string
	walkExprNodes(expr, func(node ExprNode) {
		if node.Op != "makearray" || len(node.OutputIdx) > 0 {
			return
		}
		walkExprNodes(node, func(gather ExprNode) {
			if gather.Op != "index" || len(gather.Args) == 0 {
				return
			}
			names = append(names, undeclaredNames(gather.Args[1:], locals)...)
			for _, subscript := range gather.Args[1:] {
				walkExprNodes(subscript, func(n ExprNode) {
					for _, child := range exprRefChildren(n) {
						names = append(names, undeclaredNames([]any{child.Child}, locals)...)
					}
				})
			}
		})
	})
	return names
}

// undeclaredNames returns the bare names among exprs that are not in locals.
func undeclaredNames(exprs []any, locals map[string]bool) []string {
	var names []string
	for _, e := range exprs {
		if s, ok := e.(string); ok && !locals[s] && !strings.Contains(s, ".") {
			names = append(names, s)
		}
	}
	return names
}

// withNames returns set extended by names, leaving set itself unchanged.
func withNames(set map[string]bool, names []string) map[string]bool {
	if len(names) == 0 {
		return set
	}
	out := make(map[string]bool, len(set)+len(names))
	maps.Copy(out, set)
	for _, name := range names {
		out[name] = true
	}
	return out
}

// namespaceLHS namespaces an equation's left-hand side. In a bare-index
// definition `index(V, k…) ~ faq{k…}(…)` the right-hand side's `output_idx`
// binds the subscripts (esm-spec §6.3.1), so they are loop symbols and stay as
// written; `V` is a variable whatever its name.
func namespaceLHS(lhs, rhs Expression, prefix string, leaveAlone, subsystemKeys, locals map[string]bool) Expression {
	node, ok := asExprNode(lhs)
	if !ok || node.Op != "index" || len(node.Args) == 0 {
		return namespaceExprTree(lhs, prefix, leaveAlone, subsystemKeys, locals)
	}
	var symbols []string
	if body, ok := asExprNode(rhs); ok && body.Op == "faq" {
		for _, s := range body.OutputIdx {
			if name, ok := s.(string); ok {
				symbols = append(symbols, name)
			}
		}
	}
	bound := withNames(nil, symbols)
	args := make([]any, len(node.Args))
	args[0] = namespaceLHS(node.Args[0], rhs, prefix, leaveAlone, subsystemKeys, locals)
	for i, subscript := range node.Args[1:] {
		args[i+1] = namespaceExprBound(subscript, prefix, leaveAlone, subsystemKeys, locals, bound)
	}
	node.Args = args
	return node
}

func expressionBoundNames(node ExprNode, bound map[string]bool) map[string]bool {
	// A node's loop symbols — its `output_idx` entries, `ranges` keys and an
	// `integral`'s `var`, whatever its `op` — are local to its children and
	// must not be namespaced. They are binder NAMES, not child expressions, so
	// the only handling needed is adding them to `bound` for the children.
	childBound := bound
	if len(node.OutputIdx) > 0 || len(node.Ranges) > 0 || node.Var != nil {
		childBound = make(map[string]bool, len(bound))
		for k, v := range bound {
			childBound[k] = v
		}
		for _, s := range node.OutputIdx {
			if name, ok := s.(string); ok {
				childBound[name] = true
			}
		}
		for name := range node.Ranges {
			childBound[name] = true
		}
		if node.Var != nil {
			childBound[*node.Var] = true
		}
	}

	return childBound
}

// namespaceVariableUpdate namespaces the expression-bearing slots of a
// variable's `update` rules (§4.7.5 step 2).
//
// A rule's `when` and `expression` are ordinary expressions in the declaring
// component's scope, exactly like an equation side — but they are carried on the
// VARIABLE rather than in `equations`, so no equation walk reaches them. Mirrors
// Julia `namespacing.jl::_namespace_variable_update`.
func namespaceVariableUpdate(update any, prefix string, leaveAlone, subsystemKeys, locals map[string]bool) any {
	return rewriteUpdateExprs(update, func(expr Expression, fileVariable string) Expression {
		keep := leaveAlone
		if fileVariable != "" {
			keep = withNames(leaveAlone, []string{fileVariable})
		}
		return namespaceExprTree(expr, prefix, keep, subsystemKeys, locals)
	})
}

// namespaceJoinNames dot-prefixes the plain-string variable references a `join`
// clause carries: an `on` key column, and an `overlap` clause's `src_env` /
// `tgt_env` envelope factors (CONFORMANCE_SPEC §5.5.6).
//
// The variable references are encoded as strings rather than as child
// expressions. Bare variable names qualify only if declared in `locals`.
// Dotted variable names qualify only if their head is in `subsystemKeys`.
//
// `binders` — the loop symbols the node binds (`output_idx` entries, `ranges`
// keys) — shadow variable names (esm-spec §4.3.1). An `on` key can also
// name an index set drawn by one of this node's ranges. Those `rangeSets`
// take precedence over data columns (CONFORMANCE_SPEC §5.5.8).
func namespaceJoinNames(join []any, binders, rangeSets map[string]bool, prefix string, subsystemKeys, locals map[string]bool) []any {
	ns := func(v any, indexSets map[string]bool) any {
		s, ok := v.(string)
		if !ok {
			return v
		}
		if binders[s] || indexSets[s] {
			return s
		}
		if head, _, found := strings.Cut(s, "."); found {
			if subsystemKeys[head] {
				return prefix + "." + s
			}
			return s
		}
		if locals[s] {
			return prefix + "." + s
		}
		return s
	}
	nsList := func(v any, indexSets map[string]bool) any {
		items, ok := v.([]any)
		if !ok {
			return v
		}
		out := make([]any, len(items))
		for i, it := range items {
			out[i] = ns(it, indexSets)
		}
		return out
	}

	out := make([]any, len(join))
	for i, raw := range join {
		clause, ok := raw.(map[string]any)
		if !ok {
			out[i] = raw
			continue
		}
		next := make(map[string]any, len(clause))
		for k, v := range clause {
			next[k] = v
		}
		if pairs, ok := clause["on"].([]any); ok {
			renamed := make([]any, len(pairs))
			for j, pair := range pairs {
				renamed[j] = nsList(pair, rangeSets)
			}
			next["on"] = renamed
		}
		if overlap, ok := clause["overlap"].(map[string]any); ok {
			nextOverlap := make(map[string]any, len(overlap))
			for k, v := range overlap {
				nextOverlap[k] = v
			}
			for _, side := range []string{"src_env", "tgt_env"} {
				if _, present := overlap[side]; present {
					nextOverlap[side] = nsList(overlap[side], nil)
				}
			}
			next["overlap"] = nextOverlap
		}
		out[i] = next
	}
	return out
}

// lhsDependentVar is the variable an equation's left-hand side defines or
// differentiates: x for `x` and `D(x, t)`, an element `x[k]` or `D(x[k], t)` of
// either, and either written per element, `faq{k}(…)`. It is "" for any other
// form, such as an algebraic constraint.
func lhsDependentVar(lhs Expression) string {
	if s, ok := lhs.(string); ok {
		return s
	}
	node, ok := asExprNode(lhs)
	switch {
	case ok && node.Op == "faq":
		return lhsDependentVar(node.Expr)
	case ok && (node.Op == OpDerivative || node.Op == "index") && len(node.Args) > 0:
		return lhsDependentVar(node.Args[0])
	}
	return ""
}

// derivativeNode is the `D` of a derivative equation's left-hand side `D(x)`, or
// of its per-cell form `faq{k}(D(x[k]))`; ok is false for any other left-hand side.
func derivativeNode(lhs Expression) (ExprNode, bool) {
	node, ok := asExprNode(lhs)
	if ok && node.Op == "faq" {
		return derivativeNode(node.Expr)
	}
	return node, ok && node.Op == OpDerivative
}

// exprHasArrayOp reports whether expr contains any array op node.
func exprHasArrayOp(expr Expression) bool {
	found := false
	walkExprNodes(expr, func(n ExprNode) {
		if _, ok := arrayOps[n.Op]; ok {
			found = true
		}
	})
	return found
}

// arrayOps is the canonical array-op set: the `array` category of the esm-spec
// §4.2 op registry, the same membership the other bindings spell
// as ARRAY_OPS. An equation carrying one of these may legitimately define a
// different index subset of a state variable another equation also defines, so
// assembleSystem exempts it from the scalar duplicate-LHS check.
var arrayOps = map[string]struct{}{
	"faq": {}, "broadcast": {}, "concat": {}, "index": {}, "makearray": {},
	"reshape": {}, "transpose": {},
}

// multiplyExprs multiplies two expressions, normalizing the trivial 0/1 cases.
func multiplyExprs(left, right Expression) Expression {
	if isNumericOne(left) {
		return right
	}
	if isNumericOne(right) {
		return left
	}
	if isNumericZero(left) || isNumericZero(right) {
		return 0
	}
	return ExprNode{Op: "*", Args: []any{left, right}}
}

func exprNumber(e Expression) (float64, bool) {
	switch v := e.(type) {
	case int:
		return float64(v), true
	case int32:
		return float64(v), true
	case int64:
		return float64(v), true
	case float32:
		return float64(v), true
	case float64:
		return v, true
	case json.Number:
		f, err := v.Float64()
		return f, err == nil
	}
	return 0, false
}

func isNumericZero(e Expression) bool { v, ok := exprNumber(e); return ok && v == 0 }
func isNumericOne(e Expression) bool  { v, ok := exprNumber(e); return ok && v == 1 }

// substituteExpr is Substitute with the error dropped: single-pass substitution
// over a decoded expression has no failure mode of its own.
func substituteExpr(expr Expression, bindings map[string]Expression) Expression {
	out, err := Substitute(expr, bindings)
	if err != nil {
		return expr
	}
	return out
}

// ============================================================================
// Coupling-rule descriptions
// ============================================================================

// describeCoupling is the metadata line one coupling entry contributes. The
// spellings are the cross-binding ones the flatten corpus pins.
func describeCoupling(entry CouplingEntry, file *ESMFile, index int) string {
	switch c := entry.(type) {
	case OperatorComposeCoupling:
		rule := fmt.Sprintf("operator_compose(%s)", strings.Join(c.Systems[:], " + "))
		if len(c.Translate) > 0 {
			parts := make([]string, 0, len(c.Translate))
			for _, k := range orderedKeys(c.Translate, file.declarationOrder(fmt.Sprintf("/coupling/%d/translate", index))) {
				parts = append(parts, fmt.Sprintf("%s->%s", k, describeTranslateTarget(c.Translate[k])))
			}
			rule += " [translate: " + strings.Join(parts, ", ") + "]"
		}
		return rule
	case CouplingCouple:
		return fmt.Sprintf("couple(%s)", strings.Join(c.Systems[:], " <-> "))
	case VariableMapCoupling:
		transform := c.TransformKind()
		if c.TransformIsExpression() {
			transform = "expression"
		}
		rule := fmt.Sprintf("variable_map(%s -> %s, transform=%s)", c.From, c.To, transform)
		if c.Factor != nil {
			rule += fmt.Sprintf(" [factor=%s]", formatFactor(*c.Factor))
		}
		return rule
	case OperatorApplyCoupling:
		return fmt.Sprintf("operator_apply(%s)", c.Operator)
	case CallbackCoupling:
		return fmt.Sprintf("callback(%s)", c.CallbackID)
	case EventCoupling:
		name := c.Name
		if name == "" {
			name = "unnamed"
		}
		return fmt.Sprintf("event(%s, %s)", name, c.EventType)
	default:
		return fmt.Sprintf("unknown(%T)", entry)
	}
}

// describeTranslateTarget renders one `translate` VALUE for the metadata line.
// An object-valued entry renders as `target` or `target*factor`; a string-valued
// one renders as itself. Without this an object entry leaked its decoded
// representation (Go's `map[factor:1 var:ozone_conc]`, Python's dict repr) into
// what is a cross-binding surface. The AUTHORED spellings are rendered, not the
// namespace-qualified ones the matcher uses: this line reports the document.
func describeTranslateTarget(v any) string {
	m, ok := v.(map[string]any)
	if !ok {
		return fmt.Sprintf("%v", v)
	}
	target := "?"
	for _, key := range []string{"to", "target", "var"} {
		if s, ok := m[key].(string); ok && s != "" {
			target = s
			break
		}
	}
	f, ok := exprNumber(m["factor"])
	if !ok {
		return target
	}
	return target + "*" + formatFactor(f)
}

// formatFactor renders a coupling `factor` for the metadata line. An
// integer-valued factor keeps a trailing ".0": the factor is declared as a
// NUMBER, and the metadata strings are a cross-binding surface, so 2.0 must not
// read as 2 in one binding and 2.0 in another.
func formatFactor(v float64) string {
	s := strconv.FormatFloat(v, 'g', -1, 64)
	if !strings.ContainsAny(s, ".eEn") { // "n" catches NaN / Inf spellings
		s += ".0"
	}
	return s
}

// ============================================================================
// Per-component collection
// ============================================================================

// componentSystem is one system's bag of variables and already-namespaced
// equations, before merging.
type componentSystem struct {
	name       string
	stateVars  *varTable
	parameters *varTable
	observed   *varTable
	// declaredUnknowns names every unknown, whichever table holds it, in
	// declaration order.
	declaredUnknowns []string
	equations        []FlattenedEquation
	loaderFields     []LoaderField
}

func newComponentSystem(name string) *componentSystem {
	return &componentSystem{
		name:       name,
		stateVars:  newVarTable(),
		parameters: newVarTable(),
		observed:   newVarTable(),
	}
}

// merge folds other's tables into c (last-writer-wins for the variable tables,
// order-preserving append for equations and loader fields). The single place
// the five per-component tables are combined — used to pull a subsystem into
// its parent and, in assembleSystem, to fold every component into one bag.
func (c *componentSystem) merge(other *componentSystem) {
	c.stateVars.update(other.stateVars)
	c.parameters.update(other.parameters)
	c.observed.update(other.observed)
	c.declaredUnknowns = append(c.declaredUnknowns, other.declaredUnknowns...)
	c.equations = append(c.equations, other.equations...)
	c.loaderFields = append(c.loaderFields, other.loaderFields...)
}

// namespaceEquations namespaces both sides of each equation and appends it to
// the component. A coordinate stays as written (esm-spec §4.9.1): a name of
// coordinates, or in an initialization equation a conventional one, that the
// component does not declare.
func (c *componentSystem) namespaceEquations(equations []Equation, prefix string, coordinates map[string]bool, subsystemKeys, locals map[string]bool) {
	undeclared := func(name string) bool { return !locals[name] && !subsystemKeys[name] }
	ordinary := placeholderLeaveAlone()
	for name := range coordinates {
		if undeclared(name) {
			ordinary[name] = true
		}
	}
	initialization := maps.Clone(ordinary)
	for _, name := range conventionalCoordinateNames {
		if undeclared(name) {
			initialization[name] = true
		}
	}
	for _, eq := range equations {
		leaveAlone := ordinary
		if isInitializationEquation(eq.LHS, eq.RHS) {
			leaveAlone = initialization
		}
		// A right-hand side that reads the loops of an indexed left-hand side
		// `faq{k}(y[k])` is written out in them (esm-libraries-spec §4.7.5 step
		// 2), so that a later step may move it to another equation.
		lhs := namespaceLHS(eq.LHS, eq.RHS, prefix, leaveAlone, subsystemKeys, locals)
		bound := withNames(leftHandLoopSymbols(eq.LHS), stencilLoops(eq.RHS, locals))
		rhs := inLeftHandFrame(lhs, namespaceExprBound(eq.RHS, prefix, leaveAlone, subsystemKeys, locals, bound))
		applied := eq.applied
		if _, bare := rhs.(string); !bare {
			applied = appliedSides(applied["lhs"], nil)
		}
		c.equations = append(c.equations, FlattenedEquation{
			LHS:          lhs,
			RHS:          rhs,
			SourceSystem: prefix,
			// §4.7.5 steps 1-2: one contribution, authored by this component (a
			// reaction system's derived ODEs included). prefix is the full dotted
			// path, so it is both the slot owner and the origin.
			Contributions: []Contribution{{
				Expr: rhs, Origins: []TermOrigin{componentOrigin(prefix)}, applied: applied["rhs"],
			}},
			applied: applied,
		})
	}
}

// placeholderLeaveAlone is the set of names that are never variable references:
// the independent variable and the operator-model placeholder.
func placeholderLeaveAlone() map[string]bool {
	return map[string]bool{DefaultIndepVar: true, operatorPlaceholderVar: true}
}

// dataSourceFields returns every data-fed parameter of one component as a
// LoaderField (esm-spec §8.5), in the order of names. rulesOf returns a name's
// update rules, or nil when the name is not a parameter; a model's parameter
// variables and a reaction system's parameters both count (esm-libraries-spec
// §4.7.5 step 4). A parameter whose `update` is `kind: "data"`
// reads one `file_variable` of the named document-scoped source; its cadence
// follows the SOURCE, not its own declaration (CONFORMANCE_SPEC §5.7.2). An
// unresolvable source is skipped — `data_source_undefined` is the validator's
// finding, not flatten's.
func dataSourceFields(fullPrefix string, names []string, rulesOf func(string) []ParameterUpdate, sources map[string]DataSource) []LoaderField {
	var out []LoaderField
	for _, varName := range names {
		for _, rule := range rulesOf(varName) {
			if rule.Kind != UpdateKindData || rule.From == nil {
				continue
			}
			source, ok := sources[rule.Source]
			if !ok {
				continue
			}
			cadence := CadenceConst
			if source.IsTimeVarying() {
				cadence = CadenceDiscrete
			}
			out = append(out, LoaderField{
				Name:             fullPrefix + "." + varName,
				Owner:            fullPrefix,
				Source:           rule.Source,
				FileVariable:     rule.From.FileVariable,
				Cadence:          cadence.String(),
				DataSource:       source,
				UnitConversion:   rule.From.UnitConversion,
				RecordsPerSample: 1, // the record shape's count lands in FlattenWithOptions
			})
		}
	}
	return out
}

// collectModel collects a Model (recursively, including subsystems) into a
// componentSystem.
//
// A variable's role comes from the §6.3.1 classification, NOT from a declared
// type, and the two tables it fills are NOT a partition (esm-libraries-spec
// §4.7.5 step 4). ObservedVariables is the classification — every unknown an
// equation DEFINES, at either LHS spelling — while StateVariables is the
// solved-for vector. An ODE state and an algebraic unknown are solved for and no
// equation defines them by name, so they land in the state table alone; an
// INLINEABLE observed (the strict bare-variable LHS) is eliminated by
// substitution and contributes no buffer, so it lands in the observed table
// alone; and an ARRAYED definition (`y[i] ~ f(i)`) lands in BOTH — §6.3.1 makes
// it observed, and it materializes into a buffer its consumers index rather than
// being inlined, so the solver must allocate it.
func collectModel(file *ESMFile, model *Model, fullPrefix, docPath string, sources map[string]DataSource, coordinates map[string]bool, dotted dottedTargets) (*componentSystem, error) {
	component := newComponentSystem(fullPrefix)
	inlined := inlinedUnknownSet(model)
	observed := map[string]bool{}
	for _, name := range ObservedUnknowns(model) {
		observed[name] = true
	}
	states := odeStateSet(model)
	for name := range model.Variables {
		switch full := fullPrefix + "." + name; {
		case dotted.differentiated[full]:
			delete(observed, name)
		case dotted.defined[full] && !states[name]:
			observed[name] = true
			if dotted.bare[full] {
				inlined[name] = true
			}
		}
	}

	varOrder := orderedKeys(model.Variables, file.declarationOrder(docPath+"/variables"))

	// Subsystem keys mounted on this model: references rooted at one of these
	// are subsystem-LOCAL and must be qualified with the model prefix.
	subKeys := map[string]bool{}
	for k := range model.Subsystems {
		subKeys[k] = true
	}
	// The component's own declared names — the gate for namespacing the
	// plain-string references a `join` clause carries (§5.5.6).
	locals := map[string]bool{}
	for k := range model.Variables {
		locals[k] = true
	}
	// Computed BEFORE the variable loop, which needs them: a parameter's
	// `update` expressions are references in this component's scope and
	// namespace exactly like an equation side.
	leaveAlone := placeholderLeaveAlone()

	for _, varName := range varOrder {
		v := model.Variables[varName]
		namespaced := fullPrefix + "." + varName
		var role string
		switch {
		case v.Type == VarTypeParameter:
			role = "parameter"
		case v.Type != VarTypeUnknown:
			// Fail closed on a retired 0.x type rather than silently filing it
			// with the unknowns: `state` / `observed` / `brownian` / `discrete`
			// are gone (esm-spec §6.3), and a document still carrying one is a
			// document this binding must not pretend to understand.
			return nil, fmt.Errorf(
				"flatten: variable '%s' declares type '%s', which esm 1.0.0 removed; the declared types are 'unknown' and 'parameter' (esm-spec §6.3)",
				namespaced, v.Type)
		case observed[varName]:
			role = "observed"
		default:
			role = "state"
		}
		flatVar := FlattenedVariable{
			Name:         namespaced,
			Role:         role,
			SourceSystem: fullPrefix,
			Units:        v.Units,
			Default:      v.Default,
			Description:  v.Description,
			Shape:        slices.Clone(v.Dims()),
			// A parameter's `update` rules carry EXPRESSIONS — the `when`
			// trigger and the value `expression` — whose free names are
			// ordinary references in this component's scope, so they namespace
			// exactly like an equation side (§4.7.5 step 2). Passing them
			// through bare left them out of step with the reference bindings,
			// and beyond the reach of every later rewrite that keys on the
			// namespaced form (CONFORMANCE_SPEC §5.35).
			Update:       namespaceVariableUpdate(v.Update, fullPrefix, leaveAlone, subKeys, locals),
			Distribution: v.Distribution,
			LB:           namespaceBound(v.LB, fullPrefix, leaveAlone, subKeys, locals),
			UB:           namespaceBound(v.UB, fullPrefix, leaveAlone, subKeys, locals),
		}
		if role != "parameter" {
			component.declaredUnknowns = append(component.declaredUnknowns, namespaced)
		}
		switch role {
		case "parameter":
			component.parameters.set(flatVar)
		case "observed":
			// Dual membership for the arrayed case: the buffer the solver
			// allocates AND the equation-defined unknown (§4.7.5 step 4).
			if !inlined[varName] {
				component.stateVars.set(flatVar)
			}
			component.observed.set(flatVar)
		default:
			component.stateVars.set(flatVar)
		}
	}

	component.namespaceEquations(model.Equations, fullPrefix, coordinates, subKeys, locals)
	component.loaderFields = append(component.loaderFields,
		dataSourceFields(fullPrefix, varOrder, func(name string) []ParameterUpdate {
			if v := model.Variables[name]; v.Type == VarTypeParameter {
				return v.UpdateRules()
			}
			return nil
		}, sources)...)

	checkedSubKeys := map[string]bool{}
	if err := component.collectSubsystems(file, model.Subsystems, docPath, sources, coordinates, dotted, checkedSubKeys); err != nil {
		return nil, err
	}
	if len(checkedSubKeys) > 0 {
		if err := checkLocalSubsystemRefs(model, fullPrefix, docPath, component, checkedSubKeys); err != nil {
			return nil, err
		}
	}

	return component, nil
}

// collectSubsystems collects either kind of child under either kind of parent.
// A model parent supplies checkedSubKeys to record children for equation reference checks.
func (c *componentSystem) collectSubsystems(file *ESMFile, subsystems map[string]any, docPath string, sources map[string]DataSource, coordinates map[string]bool, dotted dottedTargets, checkedSubKeys map[string]bool) error {
	for _, subName := range orderedKeys(subsystems, file.declarationOrder(docPath+"/subsystems")) {
		raw := subsystems[subName]
		isReaction := false
		switch raw.(type) {
		case ReactionSystem, *ReactionSystem:
			isReaction = true
		}
		if !isReaction || checkedSubKeys != nil {
			object := subsystemObject(raw)
			if checkedSubKeys != nil && object != nil && object["ref"] == nil {
				checkedSubKeys[subName] = true
			}
			// For partial Go subsystem maps, default to the parent's kind.
			_, hasVariables := object["variables"]
			isReaction = isReactionSystemMap(object) || (checkedSubKeys == nil && !hasVariables)
		}
		prefix, path := c.name+"."+subName, docPath+"/subsystems/"+subName
		var subComponent *componentSystem
		var err error
		if isReaction {
			sub, ok := decodeSubsystemAs[ReactionSystem](raw)
			if !ok {
				continue
			}
			subComponent, err = collectReactionSystem(file, &sub, prefix, path, sources, coordinates)
		} else {
			sub, ok := decodeSubsystemAs[Model](raw)
			if !ok {
				continue
			}
			subComponent, err = collectModel(file, &sub, prefix, path, sources, coordinates, dotted)
		}
		if err != nil {
			return err
		}
		c.merge(subComponent)
	}
	return nil
}

// checkLocalSubsystemRefs refuses a reference in one of model's equations
// whose first segment is a key of its own `subsystems` map but whose path the
// subsystem does not declare (esm-spec §4.6, "References inside a component"):
// such a name is read below the model only, so namespacing qualifies it to
// `<model>.<ref>`, and with nothing declared there it would dangle in the
// flattened system. component holds the model's flattened declarations, its
// subsystems' merged in. A reference into an unresolved mount is deferred.
//
// It covers what unresolvedReferenceError leaves to composition: the
// subsystems of a model a coupling entry names. A bare name that resolves
// nowhere was refused there already.
func checkLocalSubsystemRefs(model *Model, fullPrefix, docPath string, component *componentSystem, checkedSubKeys map[string]bool) error {
	for i, eq := range model.Equations {
		for _, side := range []struct {
			name string
			expr Expression
		}{{"lhs", eq.LHS}, {"rhs", eq.RHS}} {
			names := map[string]bool{}
			collectUnboundNames(side.expr, nil, names)
			for _, name := range sortedKeys(names) {
				head, _, dotted := strings.Cut(name, ".")
				if !dotted || !checkedSubKeys[head] {
					continue
				}
				flat := fullPrefix + "." + name
				if component.stateVars.has(flat) || component.parameters.has(flat) || component.observed.has(flat) {
					continue
				}
				return withETPath(newETErr(ErrorUnresolvedScopedRef, fmt.Sprintf(
					"flatten: scoped reference '%s' in '%s' cannot be resolved: '%s' is a subsystem of '%s', "+
						"so the reference is read below it only and names the undeclared '%s' (esm-spec §4.6)",
					name, fullPrefix, head, fullPrefix, flat)),
					fmt.Sprintf("%s/equations/%d/%s", docPath, i, side.name))
			}
		}
	}
	return nil
}

// collectReactionSystem collects a ReactionSystem (lowered through mass-action
// ODE generation) into a componentSystem. Species become state variables,
// reaction parameters become parameters, rate laws become dN_i/dt equations, and
// constraint equations pass through.
//
// EXCEPT a reservoir species (`constant: true`, §7.4), which becomes a
// PARAMETER: the spec holds its concentration fixed and emits no ODE for it, so
// it is not a state. Its `default` carries over as the parameter's fixed value,
// so it still reads as a concentration in every rate law.
func collectReactionSystem(file *ESMFile, rs *ReactionSystem, fullPrefix, docPath string, sources map[string]DataSource, coordinates map[string]bool) (*componentSystem, error) {
	component := newComponentSystem(fullPrefix)
	leaveAlone := placeholderLeaveAlone()
	subKeys := map[string]bool{}
	for name := range rs.Subsystems {
		subKeys[name] = true
	}

	speciesOrder := orderedKeys(rs.Species, file.declarationOrder(docPath+"/species"))
	for _, name := range speciesOrder {
		sp := rs.Species[name]
		namespaced := fullPrefix + "." + name
		if sp.Constant != nil && *sp.Constant {
			component.parameters.set(FlattenedVariable{
				Name: namespaced, Role: "parameter", SourceSystem: fullPrefix,
				Units: sp.Units, Default: sp.Default, Description: sp.Description,
			})
			continue
		}
		component.stateVars.set(FlattenedVariable{
			Name: namespaced, Role: "species", SourceSystem: fullPrefix,
			Units: sp.Units, Default: sp.Default, Description: sp.Description,
		})
		component.declaredUnknowns = append(component.declaredUnknowns, namespaced)
	}

	paramOrder := orderedKeys(rs.Parameters, file.declarationOrder(docPath+"/parameters"))

	// Declared local names for the §5.5.6 `join` gate — computed BEFORE the
	// parameter loop, which needs them to namespace an `update` expression.
	locals := map[string]bool{}
	for _, n := range speciesOrder {
		locals[n] = true
	}
	for _, n := range paramOrder {
		locals[n] = true
	}

	for _, name := range paramOrder {
		p := rs.Parameters[name]
		var defaultValue any
		if _, isNum := exprNumber(p.Default); isNum {
			defaultValue = p.Default
		}
		// The §6.3 value model travels with the parameter, exactly as it does out
		// of collectModel. Update above all: it is the only channel binding a
		// parameter to a data source (esm-spec §5.4), so dropping it here would
		// flatten a data-driven parameter into a constant — and it is the SOLE
		// seed of the DISCRETE cadence class (CONFORMANCE_SPEC §5.7.2).
		component.parameters.set(FlattenedVariable{
			Name: fullPrefix + "." + name, Role: "parameter", SourceSystem: fullPrefix,
			Units: p.Units, Default: defaultValue, Description: p.Description,
			Shape: slices.Clone(p.Dims()),
			// The `when` / `expression` slots are references in this system's
			// scope; see collectModel.
			Update:       namespaceVariableUpdate(p.Update, fullPrefix, leaveAlone, subKeys, locals),
			Distribution: p.Distribution,
		})
	}

	// Data-fed parameters (esm-spec §8.5), in declaration order.
	component.loaderFields = append(component.loaderFields,
		dataSourceFields(fullPrefix, paramOrder, func(name string) []ParameterUpdate {
			return rs.Parameters[name].UpdateRules()
		}, sources)...)

	derived, err := lowerReactionsToEquations(rs, speciesOrder)
	if err != nil {
		return nil, err
	}
	component.namespaceEquations(derived, fullPrefix, coordinates, subKeys, locals)
	component.namespaceEquations(rs.ConstraintEquations, fullPrefix, coordinates, subKeys, locals)

	if err := component.collectSubsystems(file, rs.Subsystems, docPath, sources, coordinates, dottedTargets{}, nil); err != nil {
		return nil, err
	}

	return component, nil
}

// lowerReactionsToEquations lowers a reaction network into ODE equations by
// mass-action kinetics: `d[species]/dt = Σ_r net_stoich(species, r) · rate(r)`,
// where the rate law is `k · ∏ Sᵢ^nᵢ` (esm-spec §7.4 — `rate` is the rate
// COEFFICIENT, so the substrate product is always applied).
//
// The tree is the canonical form of esm-libraries-spec §4.6.2, which every
// binding emits byte for byte (tests/conformance/reactions/lowering_form.json):
// the rate law is `k` alone for a source reaction and otherwise ONE n-ary `*`
// with `k` first and a factor per substrate in listed order; a species' term is
// the rate law for a net coefficient of exactly 1 and `coefficient * rate`
// otherwise, the coefficient an integer literal when integral; the right-hand
// side is the only term or ONE n-ary `+` over the terms in reaction order.
// Nothing is simplified — a literal `1` or `0` rate stays in the tree.
//
// Species are visited in DECLARATION order, so the derived equations are in
// declaration order too; a species with no term gets no equation, and a
// reservoir species (`constant: true`) gets none either.
func lowerReactionsToEquations(rs *ReactionSystem, speciesOrder []string) ([]Equation, error) {
	if len(rs.Reactions) == 0 {
		return nil, nil
	}
	terms := make(map[string][]any, len(speciesOrder))
	for _, name := range speciesOrder {
		terms[name] = nil
	}

	for _, reaction := range rs.Reactions {
		if reaction.Rate == nil {
			return nil, fmt.Errorf("flatten: reaction %q must have a rate constant", reaction.ID)
		}
		reactants := map[string]float64{}
		products := map[string]float64{}
		for _, s := range reaction.Substrates {
			if _, ok := terms[s.Species]; !ok {
				return nil, fmt.Errorf("flatten: reactant %s not found in species list", s.Species)
			}
			reactants[s.Species] += s.Stoichiometry
		}
		for _, p := range reaction.Products {
			if _, ok := terms[p.Species]; !ok {
				return nil, fmt.Errorf("flatten: product %s not found in species list", p.Species)
			}
			products[p.Species] += p.Stoichiometry
		}

		rateExpr := reaction.Rate
		if len(reaction.Substrates) > 0 {
			factors := []any{reaction.Rate}
			for _, s := range reaction.Substrates {
				if s.Stoichiometry == 1 {
					factors = append(factors, s.Species)
					continue
				}
				factors = append(factors,
					ExprNode{Op: "^", Args: []any{s.Species, stoichLiteral(s.Stoichiometry)}})
			}
			rateExpr = ExprNode{Op: "*", Args: factors}
		}

		for _, name := range speciesOrder {
			net := products[name] - reactants[name]
			if net == 0 {
				continue
			}
			if net == 1 {
				terms[name] = append(terms[name], rateExpr)
				continue
			}
			terms[name] = append(terms[name], ExprNode{Op: "*", Args: []any{stoichLiteral(net), rateExpr}})
		}
	}

	var out []Equation
	for _, name := range speciesOrder {
		sp := rs.Species[name]
		if sp.Constant != nil && *sp.Constant {
			continue
		}
		speciesTerms := terms[name]
		if len(speciesTerms) == 0 {
			continue
		}
		var rhs Expression = speciesTerms[0]
		if len(speciesTerms) > 1 {
			rhs = ExprNode{Op: "+", Args: speciesTerms}
		}
		wrt := DefaultIndepVar
		out = append(out, Equation{
			LHS: ExprNode{Op: OpDerivative, Args: []any{name}, Wrt: &wrt},
			RHS: rhs,
		})
	}
	return out, nil
}

// stoichLiteral renders a stoichiometric coefficient or exponent as the numeric
// literal the expression tree carries: an integral value representable in int64
// as an int (so it renders and round-trips as `2`, not `2.0`), anything else as
// a float (CONFORMANCE_SPEC §5.5.3.1 rule 3, esm-libraries-spec §4.6.2 rule 5).
// Every integral float64 in [-2^63, 2^63) converts to int64 exactly, so the
// bound is int64's range, not intExactCutoff, matching the other bindings.
func stoichLiteral(v float64) any {
	if v == math.Trunc(v) && v >= -(1<<63) && v < 1<<63 {
		return int64(v)
	}
	return v
}

// inlinedUnknownSet is the model's unknowns whose defining LHS is a BARE
// VARIABLE — the strict `y ~ f(…)` form of esm-spec §6.3.1, the one that is
// eliminable by INLINING.
//
// Narrower than ObservedUnknowns on purpose: an arrayed definition
// (`y[i] ~ f(i)`) is observed too — its cadence resolves through its RHS — but
// it materializes into a buffer its consumers index rather than being inlined,
// so it belongs in the solved-for vector. Mirrors Python's `inlined_unknowns`.
func inlinedUnknownSet(model *Model) map[string]bool {
	out := map[string]bool{}
	if model == nil {
		return out
	}
	states := odeStateSet(model)
	for _, eq := range model.Equations {
		name, ok := eq.LHS.(string)
		if !ok {
			continue
		}
		if v, declared := model.Variables[name]; !declared || v.Type != VarTypeUnknown {
			continue
		}
		if states[name] {
			continue
		}
		out[name] = true
	}
	return out
}

// ============================================================================
// Coupling resolution
// ============================================================================

// translateEntry is one normalized `operator_compose` translate rule: the
// system-A variable a system-B variable translates TO, plus an optional
// conversion factor.
type translateEntry struct {
	target string
	factor float64
}

// buildTranslateMap normalizes the `operator_compose` translate map, INVERTED
// for matching.
//
// The authored direction is normative and is not symmetric (esm-spec §10.2,
// esm-libraries-spec §4.7.1 step 2): for `"systems": [A, B]` every KEY names a
// variable of A (`systems[0]`) and every VALUE names a variable of B
// (`systems[1]`).
//
// applyOperatorCompose walks B's equations, so it needs the map the other way
// round; this returns the INVERSE, `{b_name: (a_name, factor)}`. Indexing the
// authored (A-keyed) map by B's dependent variable — what this binding did
// before — is the bug this function exists to prevent: a correctly spelled
// `translate` map then matches nothing at all and the whole entry is a silent
// no-op.
func buildTranslateMap(entry OperatorComposeCoupling) map[string]translateEntry {
	out := map[string]translateEntry{}
	aSys, bSys := entry.Systems[0], entry.Systems[1]
	for aName, v := range entry.Translate {
		bName, factor, present := translateValue(v)
		if present {
			out[qualifyTranslateEndpoint(bName, bSys)] = translateEntry{
				target: qualifyTranslateEndpoint(aName, aSys), factor: factor}
		}
	}
	return out
}

// translateValue reads one `translate` VALUE: the system-B name it names (a
// string, or the `var` of an object), its conversion factor (1 by default),
// and whether the entry supplies a string name, which may be empty.
func translateValue(v any) (string, float64, bool) {
	switch t := v.(type) {
	case string:
		return t, 1.0, true
	case map[string]any:
		bName := ""
		present := false
		for _, key := range []string{"to", "target", "var"} {
			if s, ok := t[key].(string); ok {
				present = true
				bName = s
				if s != "" {
					break
				}
			}
		}
		factor := 1.0
		if f, ok := exprNumber(t["factor"]); ok {
			factor = f
		}
		return bName, factor, present
	}
	return "", 1.0, false
}

// unresolvedTranslateEndpoints returns, in authored key order, every qualified
// `translate` endpoint of an `operator_compose` entry that names no variable
// (esm-spec §10.2 "Every endpoint names a variable"). Each key and value is
// qualified as qualifyTranslateEndpoint does; a VALUE that is the `_var`
// placeholder (`_var` or `B._var`) is exempt. resolves reports whether a
// qualified, dotted endpoint names a declared variable; a dotless one (only
// a bare `_var` key can stay dotless) names nothing.
func unresolvedTranslateEndpoints(entry OperatorComposeCoupling, keyOrder []string, resolves func(string) bool) []string {
	aSys, bSys := entry.Systems[0], entry.Systems[1]
	names := func(n string) bool { return strings.Contains(n, ".") && resolves(n) }
	var out []string
	for _, aName := range orderedKeys(entry.Translate, keyOrder) {
		if a := qualifyTranslateEndpoint(aName, aSys); !names(a) {
			out = append(out, a)
		}
		bName, _, present := translateValue(entry.Translate[aName])
		if !present {
			continue
		}
		b := qualifyTranslateEndpoint(bName, bSys)
		if b == operatorPlaceholderVar || b == bSys+"."+operatorPlaceholderVar {
			continue
		}
		if !names(b) {
			out = append(out, b)
		}
	}
	return out
}

// qualifyTranslateEndpoint puts one `translate` endpoint into the NAMESPACED
// form the matcher uses (esm-spec §10.2, esm-libraries-spec §4.7.1 step 2).
//
// An endpoint may be authored either bare ("O3") or fully scoped
// ("ChemistrySystem.O3"), but matching runs against the namespaced dependent
// variable of a flattened equation, so a bare endpoint left as written can
// never match. That was the second half of the direction defect and it fails
// the same silent way: the lookup misses, the bare-name fallback then searches
// A for B's short name and misses too, and the whole entry no-ops.
//
// A bare endpoint is qualified with the system it belongs to under the
// direction rule — a KEY against systems[0], a VALUE against systems[1]. An
// endpoint that already carries a dot is left ALONE: it is either already
// namespaced or names a subsystem path, and re-prefixing it would break it.
//
// The bare `_var` is exempt in either position. It is a GLOBAL sentinel
// (esm-spec §6.4), never namespaced. The placeholder spellings of a translate
// VALUE are exactly `_var` and `B._var`, where B is systems[1] (§10.2 calls
// both redundant). `B._var` already carries a dot, so it is returned unchanged
// like any scoped name, and it stays harmless because placeholder expansion
// runs first (esm-libraries-spec §4.7.1): the expanded equation is a DIRECT
// match, which takes precedence over this map. Any other `X._var` is an
// ordinary scoped name; since `_var` is reserved it names nothing, so it
// matches nothing.
func qualifyTranslateEndpoint(name, system string) string {
	if name == "" || name == operatorPlaceholderVar {
		return name
	}
	if system == "" || strings.Contains(name, ".") {
		return name
	}
	return system + "." + name
}

// placeholderTargets is the states of a that `_var` stands for: its ODE states
// (esm-spec §6.3.1, §6.4), and the species that nothing determines, in document
// order. An equation of another component may be the one that differentiates a
// state, or that determines a species: as its left-hand side, or as an algebraic
// constraint that reads it.
func placeholderTargets(components map[string]*componentSystem, a *componentSystem) []string {
	differentiated := map[string]bool{}
	determined := map[string]bool{}
	for _, comp := range components {
		for _, eq := range comp.equations {
			name := lhsDependentVar(eq.LHS)
			if _, ok := derivativeNode(eq.LHS); ok {
				differentiated[name] = true
			} else if name != "" {
				determined[name] = true
			} else if !isInitializationEquation(eq.LHS, eq.RHS) {
				maps.Copy(determined, namesRead(eq.LHS, eq.RHS))
			}
		}
	}
	var out []string
	for _, name := range a.stateVars.keys {
		if differentiated[name] || (a.stateVars.m[name].Role == "species" && !determined[name]) {
			out = append(out, name)
		}
	}
	return out
}

// applyOperatorCompose merges B's equations into A by matching dependent
// variables (esm-spec §4.7.1): for each B equation with LHS `D(x, t)`, find A's
// equation with the same dependent variable (translation-aware) and SUM the two
// right-hand sides. Unmatched B equations survive unchanged -- and are REPORTED:
// an entry that merges nothing at all, or only some of what B authored, emits
// operator_compose_no_merge / operator_compose_partial_merge, and fails outright
// when the entry declares RequireMatch. Preserving an unmatched equation quietly
// is what made "merged everything" and "merged nothing" the same observable
// outcome.
//
// The bare-name fallback resolves its surviving spelling by OWNERSHIP rather
// than by Systems[0]: whichever of the two names is the state variable owns the
// quantity, and where BOTH are states the entry is refused rather than decided.
// See bareNameOwner.

// composeRenames folds a merge's fresh rename map into the running
// document-wide one.
//
// Renames CHAIN: if an earlier `operator_compose` merged `B.x` onto `A.x` and a
// later one merges `A.x` onto `C.x`, a document that still names `B.x` must land
// on `C.x` — so the accumulated map's VALUES are retargeted through the new map
// before the new pairs are added.
func composeRenames(acc, next map[string]string) {
	for gone, survivor := range acc {
		if further, ok := next[survivor]; ok {
			acc[gone] = further
		}
	}
	for gone, survivor := range next {
		acc[gone] = survivor
	}
}

// retargetTranslateMap rewrites a built `translate` map off names an earlier
// merge deleted. Both endpoints are rewritten: an earlier entry may have
// consumed either the A-side or the B-side spelling this entry names (#230).
func retargetTranslateMap(translate map[string]translateEntry, renames map[string]string) map[string]translateEntry {
	if len(renames) == 0 || len(translate) == 0 {
		return translate
	}
	out := make(map[string]translateEntry, len(translate))
	for bName, te := range translate {
		if survivor, ok := renames[te.target]; ok {
			te.target = survivor
		}
		if survivor, ok := renames[bName]; ok {
			bName = survivor
		}
		out[bName] = te
	}
	return out
}

// retargetPendingCouple rewrites a not-yet-applied `couple` entry's connector
// endpoints off names an earlier merge deleted (issue #230).
//
// `operator_compose` runs before `couple` and `variable_map` (§4.7.5 step 3
// ordering) and a renaming merge DELETES the spelling it consumed. The
// document-wide retarget (retargetMergedNames) reaches equation ASTs only — a
// connector's From/To is a plain scoped-reference STRING carried on the entry,
// so an entry that has not run yet can still name a state that has moved, and
// the connector then matches nothing and is dropped in SILENCE. The entry is
// COPIED (the connector's equation slice included), so the source document keeps
// what its author wrote.
func retargetPendingCouple(entry CouplingCouple, renames map[string]string) CouplingCouple {
	if len(renames) == 0 || len(entry.Connector.Equations) == 0 {
		return entry
	}
	walk := newNameRenamer(renames)
	eqs := make([]ConnectorEquation, len(entry.Connector.Equations))
	for i, ceq := range entry.Connector.Equations {
		if survivor, ok := renames[ceq.From]; ok {
			ceq.From = survivor
		}
		if survivor, ok := renames[ceq.To]; ok {
			ceq.To = survivor
		}
		if ceq.Expression != nil {
			ceq.Expression = walk.apply(ceq.Expression)
		}
		eqs[i] = ceq
	}
	entry.Connector = Connector{Equations: eqs}
	return entry
}

// retargetPendingVariableMap is retargetPendingCouple's `variable_map`
// counterpart: From/To are the same kind of plain scoped-reference string, and a
// From naming a merged-away state would substitute a DEAD name into every
// equation referencing the mapped parameter.
func retargetPendingVariableMap(entry VariableMapCoupling, renames map[string]string) VariableMapCoupling {
	if len(renames) == 0 {
		return entry
	}
	if survivor, ok := renames[entry.From]; ok {
		entry.From = survivor
	}
	if survivor, ok := renames[entry.To]; ok {
		entry.To = survivor
	}
	if entry.TransformIsExpression() {
		entry.Transform = newNameRenamer(renames).apply(entry.Transform)
	}
	return entry
}

// renameBindings lifts a name -> name map into the name -> Expression form
// substituteExpr takes.
func renameBindings(renames map[string]string) map[string]Expression {
	bindings := make(map[string]Expression, len(renames))
	for from, to := range renames {
		bindings[from] = to
	}
	return bindings
}

// sidesWritingTheSameCells picks the one of A's equations at positions, all for
// the variable of bLHS, that B's equation is added to (esm-libraries-spec §4.7.1
// step 3): the last that writes the same elements in the same loops. It returns
// its position and the two left-hand sides, each with its own loops.
func sidesWritingTheSameCells(aEquations []FlattenedEquation, positions []int, bLHS Expression,
	shape []string, sizes map[string]int64) (i int, aSide, bSide Expression, ok bool) {
	bSide = bLHS
	if bSide == nil {
		return 0, nil, nil, false
	}
	for _, i := range slices.Backward(positions) {
		aSide, ok := withOwnLoops(aEquations[i].LHS, aEquations[i].RHS)
		if ok && sameCells(aSide, bSide, shape, sizes) {
			return i, aSide, bSide, true
		}
	}
	return 0, nil, nil, false
}

// mergedLHS is the left-hand side of two merged equations for target
// (esm-libraries-spec §4.7.1 step 4): the derivative one if there is one, A's when
// both or neither are. When one of them is for a whole variable that declares a
// shape, so is the merged one, `D(target)` or `target`: the other covers the same
// elements.
func mergedLHS(aLHS, bLHS Expression, target string, shape []string) Expression {
	lhs := aLHS
	derivative, ok := derivativeNode(aLHS)
	if !ok {
		if derivative, ok = derivativeNode(bLHS); ok {
			lhs = bLHS
		}
	}
	if len(shape) == 0 || (!writesWholeVariable(aLHS) && !writesWholeVariable(bLHS)) {
		return lhs
	}
	if !ok {
		return target
	}
	derivative.Args = []any{target}
	return derivative
}

// declaredShape is the shape the component that declares name gives it, or nil.
func declaredShape(components map[string]*componentSystem, name string) []string {
	for _, c := range components {
		for _, table := range []*varTable{c.stateVars, c.observed, c.parameters} {
			if v, ok := table.m[name]; ok {
				return v.Shape
			}
		}
	}
	return nil
}

// applyOperatorCompose merges B's equations into A, returning every state
// spelling the merge DELETED mapped onto the survivor it was folded into, for
// the caller's running document-wide rename (issue #230). sizes holds the
// document's interval index sets of known size; unmatched the names of operator
// models' intermediates and of their instances, which take no part in the
// matching (esm-spec §6.4, point 6).
func applyOperatorCompose(components map[string]*componentSystem, entry OperatorComposeCoupling,
	renames map[string]string, sizes map[string]int64, intermediates map[string]bool) (map[string]string, error) {
	a, aok := components[entry.Systems[0]]
	b, bok := components[entry.Systems[1]]
	if !aok || !bok {
		return nil, nil
	}
	translate := retargetTranslateMap(buildTranslateMap(entry), renames)

	// Index A's equations by namespaced dependent variable, keeping insertion
	// order so the fallback scan below is deterministic. A variable written
	// region by region has several.
	aIndex := map[string][]int{}
	var aOrder []string
	for i, eq := range a.equations {
		dep := lhsDependentVar(eq.LHS)
		if dep == "" || intermediates[dep] {
			continue
		}
		if _, seen := aIndex[dep]; !seen {
			aOrder = append(aOrder, dep)
		}
		aIndex[dep] = append(aIndex[dep], i)
	}
	// Narrow by bounds only for known boxes. sameCells still checks loops and steps.
	byBounds := make(map[string]map[string][]int)
	for dep, positions := range aIndex {
		if len(positions) < 2 {
			continue
		}
		buckets := make(map[string][]int)
		for _, i := range positions {
			eq := a.equations[i]
			side, _ := withOwnLoops(eq.LHS, eq.RHS)
			box, ok := lhsRegion(side, sizes)
			if !ok || box.whole {
				buckets = nil
				break
			}
			key := fmt.Sprint(box.lo, box.hi)
			buckets[key] = append(buckets[key], i)
		}
		byBounds[dep] = buckets
	}

	var surviving []FlattenedEquation
	// bDep -> targetDep for every match that RENAMED the dependent variable.
	mergedAway := map[string]string{}
	var mergedAwayOrder []string
	// Positions in A's equation slice this entry merged INTO, for the
	// reattribution below. Collected rather than acted on in place because
	// aIndex indexes that slice POSITIONALLY and stays live until the last B
	// equation has been matched -- relocating an equation mid-loop would
	// invalidate it.
	mergedPositions := map[int]bool{}
	// The subset of mergedAway the BARE-NAME fallback produced. Its surviving
	// spelling is settled by ownership below, not by which side was Systems[0].
	bareMatches := map[string]string{}
	var bareMatchOrder []string
	// §4.7.1 step 5's merge tally: how many equations the operator side authored
	// that COULD match (one with no extractable dependent variable is not a
	// contribution and is exempt by construction), and which of them did not.
	authored := 0
	var unmatched []string
	for _, bEq := range b.equations {
		bDep := lhsDependentVar(bEq.LHS)
		if bDep == "" || intermediates[bDep] {
			surviving = append(surviving, bEq)
			continue
		}
		authored++
		// esm-libraries-spec §4.7.1 step 3 lists the match kinds in precedence
		// order: DIRECT first, then TRANSLATION, then the bare-name fallback.
		// Direct-first is load-bearing, not cosmetic: placeholder expansion has
		// already rewritten `_var` to A's own variable name, so an expanded
		// equation IS a direct match. Consulting `translate` first would let a
		// map keyed by A's names hit spuriously on that rewritten name and
		// redirect the match to a target that does not exist — turning a working
		// composition into an over-determination error (the
		// `translate: {"A.x": "B._var"}` redundancy invariant, esm-spec §10.2).
		targetDep := bDep
		factor := 1.0
		isBareMatch := false
		_, direct := aIndex[bDep]
		t, hasTranslation := translate[bDep]
		switch {
		case direct:
			// Direct match; `targetDep` is already right.
		case hasTranslation:
			targetDep, factor = t.target, t.factor
		default:
			// Map a bare name from B back to A's equivalent.
			short := bDep
			if _, rest, found := strings.Cut(bDep, "."); found {
				short = rest
			}
			for _, ad := range aOrder {
				if strings.HasSuffix(ad, "."+short) {
					targetDep = ad
					isBareMatch = true
					break
				}
			}
		}
		positions, ok := aIndex[targetDep]
		if !ok {
			unmatched = append(unmatched, bDep)
			surviving = append(surviving, bEq)
			continue
		}
		rename := map[string]Expression{bDep: targetDep}
		shape := declaredShape(components, targetDep)
		bLHS, _ := withOwnLoops(substituteExpr(bEq.LHS, rename), bEq.RHS)
		if buckets := byBounds[targetDep]; buckets != nil {
			if box, known := lhsRegion(bLHS, sizes); known && !box.whole {
				positions = buckets[fmt.Sprint(box.lo, box.hi)]
			}
		}
		i, aSide, bSide, ok := sidesWritingTheSameCells(a.equations, positions, bLHS, shape, sizes)
		if !ok {
			return nil, &ConflictingDerivativeError{Message: fmt.Sprintf(
				"operator_compose(%s + %s): the equations of %s and %s for '%s' are over different index ranges, "+
					"so their right-hand sides cannot be added cell by cell (esm-libraries-spec §4.7.1). "+
					"Write both over the same ranges, in the same axis order.",
				a.name, b.name, a.name, b.name, targetDep)}
		}
		aEq := a.equations[i]
		// §4.7.1 step 4: on a TRANSLATION match, B's dependent variable is
		// rewritten to A's target throughout `rhs_B` before summing — a
		// `translate` pair names two spellings of the SAME quantity (§10.2), and
		// leaving `rhs_B` in B's spelling strands that variable as an unknown
		// nothing defines, since its own defining equation was just consumed by
		// this merge. The same argument applies to the bare-name fallback above.
		// On a DIRECT match, and on a PLACEHOLDER match (where expansion already
		// substituted), the two names are equal and this rewrite is the identity.
		// Only the dependent variable is rewritten; B's parameters and observeds
		// keep their names.
		//
		// B's contributions are APPENDED to A's, in order, origins unchanged
		// (§4.7.5 provenance table). A translate factor scales B's one
		// contribution; when B already carries several, they collapse into ONE
		// `factor * (b1 + b2 + ...)` whose origins are the union: indivisible,
		// because distributing the factor would change the arithmetic.
		bIn := bEq.contributionList()
		bContribs := make([]Contribution, len(bIn))
		for k, c := range bIn {
			c.Expr = substituteExpr(c.Expr, rename)
			bContribs[k] = c
		}
		if factor != 1.0 {
			bContribs = []Contribution{scaleContributions(factor, bContribs)}
		}
		merged := append(append([]Contribution(nil), aEq.contributionList()...), bContribs...)
		a.equations[i] = equationFrom(aEq, merged, mergedLHS(aSide, bSide, targetDep, shape))
		mergedPositions[i] = true
		if targetDep != bDep {
			if _, seen := mergedAway[bDep]; !seen {
				mergedAwayOrder = append(mergedAwayOrder, bDep)
			}
			mergedAway[bDep] = targetDep
			if isBareMatch {
				if _, seen := bareMatches[bDep]; !seen {
					bareMatchOrder = append(bareMatchOrder, bDep)
				}
				bareMatches[bDep] = targetDep
			}
		}
	}
	b.equations = surviving

	if err := reportOperatorComposeMerge(entry, authored, unmatched); err != nil {
		return nil, err
	}

	// §4.7.1 step 3, the bare-name fallback's OWNERSHIP rule. A bare-name match
	// asserts that A's `x` and B's `x` are one state under two spellings; the
	// surviving spelling is the OWNER's, not Systems[0]'s, so that flipping the
	// entry's argument order cannot change which state name -- and therefore
	// which INITIAL CONDITION -- comes out the far side.
	inverted := map[string]string{}
	var invertedOrder []string
	for _, bDep := range bareMatchOrder {
		targetDep := bareMatches[bDep]
		owner, err := bareNameOwner(components, entry, bDep, targetDep)
		if err != nil {
			return nil, err
		}
		if owner == bDep {
			inverted[targetDep] = bDep
			invertedOrder = append(invertedOrder, targetDep)
			delete(mergedAway, bDep)
			mergedAwayOrder = removeString(mergedAwayOrder, bDep)
		}
	}
	if len(inverted) > 0 {
		// Retarget BEFORE the reattribution: the reattribution reads each merged
		// equation's dependent variable to decide whose bag it belongs in, and
		// after this rewrite that variable is the owner's spelling. Running it
		// first would file the merged tendency under the name that just went away.
		retargetMergedNames(components, inverted)
		for _, gone := range invertedOrder {
			owner := gone
			if head, _, found := strings.Cut(gone, "."); found {
				owner = head
			}
			if oc, ok := components[owner]; ok {
				oc.stateVars.remove(gone)
				oc.observed.remove(gone)
			}
		}
	}

	// `a == b` is a self-compose (`"systems": ["X", "X"]`), which nothing rejects
	// and which has just rebound the one shared slice out from under
	// mergedPositions. The reattribution would be the identity there anyway -- A
	// and the variable owner are the same component -- so skip it rather than
	// index a slice the positions no longer describe.
	if a != b {
		reattributeMergedEquations(components, entry.Systems[0], mergedPositions)
	}

	// §4.7.1 step 4, "the merged-away name does not survive": a RENAMING match
	// (a translation match, or the bare-name fallback, which is a name-based
	// translation) has just consumed B's defining equation, so B's declaration
	// of that name is left constraining nothing — an unknown with no equation,
	// which classifies as ALGEBRAIC (§6.3.1) and makes the flattened system
	// structurally singular. §10.2 says the pair names ONE quantity, so only A's
	// spelling survives: every remaining reference is retargeted at it and the
	// stranded declaration is dropped.
	//
	// The retarget runs FIRST and is DOCUMENT-WIDE, not B-local: a third system
	// may reference `B.x` by its scoped name, and pruning the declaration while
	// leaving that reference dangling would trade one broken system for another.
	if len(mergedAway) > 0 {
		retargetMergedNames(components, mergedAway)
		for _, gone := range mergedAwayOrder {
			b.stateVars.remove(gone)
			b.observed.remove(gone)
		}
	}

	// Everything this entry deleted, in one map, for the caller's running
	// document-wide rename (issue #230). `inverted` rides along because it is
	// the same operation pointed the other way -- the loser of an ownership
	// decision is merged away exactly like the loser of a translation match.
	made := make(map[string]string, len(mergedAway)+len(inverted))
	for gone, survivor := range mergedAway {
		made[gone] = survivor
	}
	for gone, survivor := range inverted {
		made[gone] = survivor
	}
	return made, nil
}

// removeString returns xs without the first occurrence of s, preserving order.
func removeString(xs []string, s string) []string {
	for i, x := range xs {
		if x == s {
			return append(xs[:i:i], xs[i+1:]...)
		}
	}
	return xs
}

// isStateVar reports whether dep is a STATE variable of the (partly flattened)
// component tables. A state is the thing that carries an initial condition,
// which is the whole of what a bare-name match decides between; an observed
// carries none.
func isStateVar(components map[string]*componentSystem, dep string) bool {
	root := dep
	if head, _, found := strings.Cut(dep, "."); found {
		root = head
	}
	comp, ok := components[root]
	if !ok {
		return false
	}
	return comp.stateVars.has(dep) && !comp.observed.has(dep)
}

// bareNameOwner returns which spelling owns the quantity a bare-name match
// unified (esm-libraries-spec §4.7.1 step 3).
//
// A DIRECT match needs no decision (the two names are equal) and a `translate`
// match is the author naming the surviving spelling explicitly. The BARE-NAME
// fallback is the one that has to choose, and choosing Systems[0] -- what this
// binding did before -- makes an operator_compose entry mean different things in
// its two argument orders: flipping `systems` silently swapped which state name,
// and which INITIAL CONDITION, came out the far side.
//
// Ownership follows the variable's own namespace, the direction step 4's
// merged-equation reattribution already reaches in. The merge deletes one of the
// two names, so the question is which of them the flattened system keeps:
//
//   - BOTH ARE STATES -- each carries its own initial condition, and nothing in
//     the document says which one the merged tendency should integrate from.
//     Refused, because deciding it here is exactly the silent choice issue #195
//     is about. The author says what they mean with `translate`, which names the
//     surviving spelling outright, or with `require_match`.
//   - EXACTLY ONE IS A STATE -- the other carries no initial condition, so there
//     is nothing to lose by renaming onto the state. That one is the owner, in
//     either argument order.
//   - NEITHER IS -- no initial condition is at stake either way; the incumbent
//     (Systems[0]'s spelling) stands, as before.
func bareNameOwner(components map[string]*componentSystem, entry OperatorComposeCoupling,
	bDep, targetDep string) (string, error) {
	bState := isStateVar(components, bDep)
	aState := isStateVar(components, targetDep)
	if bState && aState {
		a, b := entry.Systems[0], entry.Systems[1]
		return "", &OperatorComposeAmbiguousBareNameError{
			A: a, B: b, BDep: bDep, TargetDep: targetDep,
			Message: fmt.Sprintf("operator_compose(%s + %s) matched %q to %q on their "+
				"shared local name alone, but BOTH are state variables and the merge keeps "+
				"only one. Each carries its own initial condition, so the choice decides "+
				"which the flattened system integrates from, and the document does not "+
				"express it. Name the surviving spelling with a `translate` entry "+
				"({%q: %q}), or rename one of them.", a, b, bDep, targetDep, targetDep, bDep),
		}
	}
	if bState {
		return bDep, nil
	}
	return targetDep, nil
}

// reportOperatorComposeMerge reports an operator_compose entry that merged
// nothing, or only some of what the operator side authored (esm-libraries-spec
// §4.7.1 step 5).
//
// Preserving an unmatched equation is correct -- an operator system may
// legitimately contribute states of its own -- but preserving it SILENTLY leaves
// "merged everything" and "merged nothing" indistinguishable, and both wrong
// outcomes reachable from a document that is spec-valid and loads clean.
//
// RequireMatch is TRI-STATE, and the three states are three different things an
// author can mean:
//
//	require_match | zero merged                                | some but not all
//	--------------+--------------------------------------------+----------------------
//	nil           | CodeOperatorComposeNoMerge (ERROR)         | partial-merge warning
//	true          | CodeOperatorComposeRequireMatchUnmatched (ERROR), both cases
//	false         | permitted, silently                        | permitted, silently
//
// ZERO merged is an error by default because such an entry is indistinguishable
// from an entry that is not there: the operator integrates a private decoupled
// system from its own defaults and the mechanism gets nothing. PARTIAL stays a
// warning because an operator may legitimately contribute states of its own
// alongside the ones it does merge, and the format cannot tell the two apart.
//
// `require_match: false` is the explicit opt-out -- the author declaring a
// standalone-contributing operator. It is a DECLARATION, not a default: an
// absent flag means "I have not said", which is why it is the case that errors.
//
// The warning goes through couplingWarnf, a package-level hook so a test can
// observe what a caller would see on stderr.
func reportOperatorComposeMerge(entry OperatorComposeCoupling, authored int, unmatched []string) error {
	if authored == 0 || len(unmatched) == 0 {
		return nil
	}
	// The author has declared a standalone-contributing operator. Nothing to
	// report: an unmatched equation is what they said to expect.
	if entry.RequireMatch != nil && !*entry.RequireMatch {
		return nil
	}
	a, b := entry.Systems[0], entry.Systems[1]
	merged := authored - len(unmatched)
	names := strings.Join(unmatched, ", ")
	if entry.RequireMatch != nil && *entry.RequireMatch {
		return &OperatorComposeRequireMatchError{
			A: a, B: b, Unmatched: unmatched,
			Message: fmt.Sprintf("operator_compose(%s + %s) declares `require_match` and "+
				"merged %d of %d equations %q authored; no equation of %q matches: %s",
				a, b, merged, authored, b, a, names),
		}
	}
	if merged == 0 {
		return &OperatorComposeNoMergeError{
			A: a, B: b, Unmatched: unmatched,
			Message: fmt.Sprintf("operator_compose(%s + %s) merged NONE of the %d equations "+
				"%q authored; no equation of %q matches: %s. The entry is indistinguishable "+
				"from one that is not there -- %q would integrate decoupled from its own "+
				"defaults and %q would receive no contribution. If %q really does contribute "+
				"only states of its own, declare it with `require_match: false` on this entry.",
				a, b, authored, b, a, names, b, a, b),
		}
	}
	couplingWarnf("%s: operator_compose(%s + %s) merged %d of %d equations %q authored; "+
		"unmatched dependent variable(s): %s. The unmatched equations are preserved unchanged "+
		"(esm-libraries-spec §4.7.1 step 5), so they integrate DECOUPLED from %q. Set "+
		"`require_match: true` if they were meant to be contributions, or `require_match: "+
		"false` if they were not.",
		CodeOperatorComposePartialMerge, a, b, merged, authored, b, names, a)
	return nil
}

// couplingWarnf is the warning channel for the WARNING-level coupling
// diagnostics of esm-libraries-spec §4.7.1 step 5. This package has no logger
// and Flatten's signature carries no diagnostic slot, so the finding goes to
// stderr -- and through a package-level variable rather than a direct
// fmt.Fprintf, so a test can observe what a caller would see. A diagnostic
// nothing can assert on is a diagnostic that rots.
var couplingWarnf = func(format string, args ...any) {
	fmt.Fprintf(os.Stderr, "warning: "+format+"\n", args...)
}

// reattributeMergedEquations moves each freshly merged equation into its
// dependent variable's component.
//
// A composed tendency is no longer any single author's contribution, so
// esm-libraries-spec §4.7.1 step 4 attributes it to the system that OWNS its
// dependent variable rather than to the `systems[0]` that happened to carry the
// surviving equation. Where A already IS that system -- the ordinary
// `["Chemistry", "Advection"]` spelling, and every fixture in the shared tree
// before this one -- the move is the identity and nothing changes.
//
// Where it is NOT the identity is a document that CHAINS compose entries over
// one state with the OPERATOR as A:
//
//	{"type": "operator_compose", "systems": ["Sink", "Chem"]}
//	{"type": "operator_compose", "systems": ["Src",  "Chem"]}
//	{"type": "operator_compose", "systems": ["Chem", "Adv"], "lifting": "pointwise"}
//
// with Sink and Src authoring `D(Chem.X, t) = ...` directly. §4.7.1 permits it
// and reseact.esm is built on it (deposition, then emission, then the transport
// lift). Entry 1 consumes Chem's own equation and leaves the sum in the Sink
// component; entry 2 then walks Src and Chem and cannot see it. Both the
// composed tendency and Src's un-merged contribution reach assembleSystem, which
// reports two systems defining Chem.O3 -- loud rather than corrupt, but the
// document is spec-valid and must flatten. Relocating the merge to Chem is what
// puts it back where the next entry looks for it, in either role.
//
// The component bag is this binding's analogue of the reference
// implementation's per-equation owner (Julia coupling_apply.jl, the
// `new_owners[j] = _component_root(dep)` line): which component's equation slice
// an equation sits in is the only record of who authored it, and after
// namespacing an operator's equation for a chemistry species is textually
// indistinguishable from the chemistry component's own.
//
// POSITION. §4.7.5 step 4 makes document order normative, and a relocated
// equation is APPENDED to the owner's slice rather than inserted at the slot of
// the B equation it consumed. Appending is what reproduces the reference order:
// each merge trails the ones before it, so a species whose chain ends at a later
// entry ends up after one whose chain ended earlier -- Chem.NO (last merged by
// entry 1) ahead of Chem.O3 (last merged by entry 2) in the document above.
// Inserting at the consumed equation's slot instead would freeze both at Chem's
// original declaration order and disagree with every other binding.
//
// An equation whose dependent variable names no component of this document stays
// where it is; there is no bag to move it to.
func reattributeMergedEquations(components map[string]*componentSystem, aName string, mergedPositions map[int]bool) {
	if len(mergedPositions) == 0 {
		return
	}
	a := components[aName]
	var kept []FlattenedEquation
	type relocation struct {
		owner string
		eq    FlattenedEquation
	}
	var moved []relocation
	for i, eq := range a.equations {
		owner := ""
		if mergedPositions[i] {
			if dep := lhsDependentVar(eq.LHS); dep != "" {
				owner = dep
				if root, _, found := strings.Cut(dep, "."); found {
					owner = root
				}
				if _, isDerivative := derivativeNode(eq.LHS); isDerivative && components[owner] != nil {
					components[owner].makeState(dep)
				}
			}
		}
		if _, ok := components[owner]; owner == "" || owner == aName || !ok {
			kept = append(kept, eq)
			continue
		}
		moved = append(moved, relocation{owner: owner, eq: eq})
	}
	if len(moved) == 0 {
		return
	}
	a.equations = kept
	for _, m := range moved {
		components[m.owner].equations = append(components[m.owner].equations, m.eq)
	}
}

// makeState files an observed as a state, at its declared place
// (esm-libraries-spec §4.7.5 step 4): a merge gave its definition a derivative.
func (c *componentSystem) makeState(name string) {
	v, ok := c.observed.remove(name)
	if !ok {
		return
	}
	v.Role = "state"
	isNew := !c.stateVars.has(name)
	c.stateVars.set(v)
	if isNew {
		c.stateVars.keys = orderedKeys(c.stateVars.m, c.declaredUnknowns)
	}
}

// retargetMergedNames rewrites every reference to a merged-away dependent
// variable, everywhere in the document.
//
// Applied after an `operator_compose` renaming match folds `B.x` into `A.y`:
// the two spellings named one quantity, only `A.y` still exists, so every
// equation side in every component is rewritten off the dead name. An observed
// variable's defining expression is one of those equations (it is not carried
// on FlattenedVariable), so this covers it too.
//
// A variable's `update` rules are NOT equations and ARE carried on the variable,
// so they are rewritten here beside them: a parameter that refreshes from `B.x`
// otherwise reads a state the flattened system no longer declares
// (CONFORMANCE_SPEC §5.35). A variable's bounds are carried on it too, and a
// reference among them is retargeted the same way (esm-libraries-spec §4.7.5).
func retargetMergedNames(components map[string]*componentSystem, renames map[string]string) {
	if len(renames) == 0 {
		return
	}
	walk := newNameRenamer(renames)
	for _, comp := range components {
		for i, eq := range comp.equations {
			comp.equations[i] = mapContributions(eq, walk.apply, walk.apply(eq.LHS))
		}
		for _, table := range []*varTable{comp.stateVars, comp.parameters, comp.observed} {
			for _, name := range table.keys {
				v := table.m[name]
				if v.Update == nil {
					continue
				}
				v.Update = rewriteUpdateExprs(v.Update, func(expr Expression, _ string) Expression {
					return walk.apply(expr)
				})
				table.m[name] = v
			}
		}
	}
	rewriteBounds(components, walk.apply)
}

// rewriteUpdateExprs applies `rewrite` to the expression-bearing slots of a
// variable's `update` rules, preserving declaration order.
//
// These are `when` (the `condition` / `crossing` trigger), `expression` (the
// value form) and the `unit_conversion` of a `from` binding. `rewrite` is given
// the binding's file variable with the last, where that name is the incoming
// data, and "" with the others. `source`, `hook` and `handler` name a data
// source, a remesh hook or a registered function — different namespaces, left
// alone. Returns the spec unchanged when no rule carries an expression at all,
// so the common path allocates nothing.
func rewriteUpdateExprs(update any, rewrite func(expr Expression, fileVariable string) Expression) any {
	rules := updateSpecRules(update)
	if len(rules) == 0 {
		return update
	}
	out := make([]ParameterUpdate, len(rules))
	touched := false
	for i, rule := range rules {
		if rule.When != nil {
			rule.When = rewrite(rule.When, "")
			touched = true
		}
		if rule.Expression != nil {
			rule.Expression = rewrite(rule.Expression, "")
			touched = true
		}
		if rule.From != nil && rule.From.UnitConversion != nil {
			from := *rule.From
			from.UnitConversion = rewrite(from.UnitConversion, from.FileVariable)
			rule.From = &from
			touched = true
		}
		out[i] = rule
	}
	if !touched {
		return update
	}
	return updateSpecFromRules(out)
}

// applyCouple resolves a `couple` connector by injecting source/sink terms: each
// connector equation appends its expression to (or multiplies it with) the
// target's tendency, or replaces the target's algebraic definition.
//
// index is the entry's position in the expanded coupling sequence: the
// expression a connector writes is authored by the entry, so its contribution
// carries {"coupling": index} (§4.7.5 provenance table). `additive` appends that
// contribution; `multiplicative` collapses the existing list and the factor into
// one contribution whose origins are the union; `replacement` replaces the list.
//
// `additive` (the default) and `multiplicative` act on the LAST `D(to)`
// equation, even when a bare `to ~ g` comes later, and fail with
// *CoupleAdditiveNoTendencyError / *CoupleMultiplicativeNoTendencyError when
// there is none. `replacement` turns the LAST equation that defines `to`, bare
// or indexed (§6.3.1), into `to ~ expression`, or adds
// `to ~ expression` to the component that declares an unknown with no defining
// equation, and fails with *CoupleReplacementNotAlgebraicError when `to` has a
// `D(to)` equation, is a parameter, names nothing, or occurs in an implicit
// equation (esm-spec §10.3, esm-libraries-spec §4.7.2).
func applyCouple(components map[string]*componentSystem, order []string, entry CouplingCouple, index int, independent string) error {
	if len(entry.Connector.Equations) == 0 {
		return nil
	}
	// esm-spec §10.3: a connector expression follows the §10.4 transform name
	// rule, so a bare name (`k` meaning `A.k`) is refused here rather than
	// emitted into the flattened equation, where it would name nothing.
	for j, ceq := range entry.Connector.Equations {
		if ceq.Expression == nil {
			continue
		}
		pointer := fmt.Sprintf("/coupling/%d/connector/equations/%d/expression", index, j)
		if err := checkCouplingExpressionNames(ceq.Expression, pointer, independent,
			fmt.Sprintf("couple connector expression for '%s'", ceq.To), "§10.3"); err != nil {
			return err
		}
	}
	type eqRef struct {
		system string
		index  int
	}
	// The last TENDENCY (`D(x)`) of each target and its last definition
	// (`x ~ g`, or the indexed `x[i] ~ g`). `additive` and
	// `multiplicative` are defined against the ODE RHS (§10.3, §4.7.2), so they
	// read the first map even when a bare `x ~ g` comes
	// later; `replacement` reads the second.
	tendencies := map[string]eqRef{}
	definitions := map[string]eqRef{}
	replacements := false
	// Components a replacement gave a new observed.
	promoted := map[*componentSystem]bool{}
	for _, ceq := range entry.Connector.Equations {
		if ceq.Transform == "replacement" {
			replacements = true
			break
		}
	}
	owners := map[string]string{}
	implicitReads := map[string]bool{}
	for _, sysName := range order {
		comp := components[sysName]
		if replacements {
			for _, names := range [][]string{comp.stateVars.keys, comp.observed.keys} {
				for _, name := range names {
					if _, exists := owners[name]; !exists {
						owners[name] = sysName
					}
				}
			}
		}
		for i, eq := range comp.equations {
			if name := definedVariableName(eq.LHS); name != "" {
				definitions[name] = eqRef{system: sysName, index: i}
			} else {
				for name := range derivativeTargets(eq.LHS) {
					tendencies[name] = eqRef{system: sysName, index: i}
				}
				if replacements && isImplicitLHS(eq.LHS) {
					indexExprReferences(eq.LHS, implicitReads)
					indexExprReferences(eq.RHS, implicitReads)
				}
			}
		}
	}

	for _, ceq := range entry.Connector.Equations {
		if ceq.To == "" {
			continue
		}
		transform := ceq.Transform
		if transform == "" {
			transform = "additive"
		}
		expression := ceq.Expression
		if expression == nil {
			expression = ceq.From
		}
		authored := Contribution{Expr: expression, Origins: []TermOrigin{couplingOrigin(index)}}
		tendency, hasTendency := tendencies[ceq.To]

		if transform == "replacement" {
			// The component that declares `to` as an unknown (a state or an
			// observed); a parameter or an undeclared name has none.
			ownerKey, declared := owners[ceq.To]
			owner := components[ownerKey]
			if hasTendency || !declared {
				return &CoupleReplacementNotAlgebraicError{
					Target: ceq.To,
					Message: fmt.Sprintf(
						"couple connector 'replacement' transform targets %q, which is not an "+
							"unknown without a tendency, so it has no algebraic value to replace "+
							"(esm-spec §10.3).", ceq.To),
				}
			}
			// An implicit equation (`0 ~ f(to)`) may be what determines `to`, and
			// which unknown it determines cannot be read from its syntax, so
			// adding `to ~ expression` could define `to` twice (§10.3, Q-148).
			if implicitReads[ceq.To] {
				return &CoupleReplacementNotAlgebraicError{
					Target: ceq.To,
					Message: fmt.Sprintf(
						"couple connector 'replacement' transform targets %q, which occurs in an "+
							"implicit equation, so its algebraic value cannot be replaced "+
							"(esm-spec §10.3).", ceq.To),
				}
			}
			// The definition the replacement writes has a bare left side, so its
			// target is an observed alone, arrayed or not, as an authored one is.
			if v, ok := owner.stateVars.m[ceq.To]; ok {
				v.Role = "observed"
				owner.observed.set(v)
				delete(owner.stateVars.m, ceq.To)
				promoted[owner] = true
			}
			if def, ok := definitions[ceq.To]; ok {
				comp := components[def.system]
				existing := comp.equations[def.index]
				comp.equations[def.index] = equationFrom(existing, []Contribution{authored}, ceq.To)
				continue
			}
			owner.equations = append(owner.equations, FlattenedEquation{
				LHS:           ceq.To,
				RHS:           expression,
				SourceSystem:  owner.name,
				Contributions: []Contribution{authored},
			})
			// The new definition is a target for the next connector equation too.
			definitions[ceq.To] = eqRef{system: ownerKey, index: len(owner.equations) - 1}
			continue
		}

		if !hasTendency {
			message := fmt.Sprintf(
				"couple connector %q transform targets %q, which has no tendency (D(%s)) "+
					"to change (esm-spec §10.3). To set a parameter from another system, "+
					"use a variable_map entry (esm-spec §10.4) instead.", transform, ceq.To, ceq.To)
			if transform == "multiplicative" {
				return &CoupleMultiplicativeNoTendencyError{Target: ceq.To, Message: message}
			}
			return &CoupleAdditiveNoTendencyError{Target: ceq.To, Message: message}
		}
		comp := components[tendency.system]
		existing := comp.equations[tendency.index]
		var contributions []Contribution
		if transform == "multiplicative" {
			contributions = []Contribution{{
				Expr:    multiplyExprs(foldContributions(existing.contributionList()), expression),
				Origins: unionOrigins(existing.contributionList(), couplingOrigin(index)),
			}}
		} else { // "additive" and any unrecognized transform
			contributions = append(append([]Contribution(nil), existing.contributionList()...), authored)
		}
		comp.equations[tendency.index] = equationFrom(existing, contributions, existing.LHS)
	}
	// Document order (§4.7.5 step 4): a new observed takes its declared place.
	for comp := range promoted {
		states := comp.stateVars
		states.keys = slices.DeleteFunc(states.keys, func(name string) bool { return !states.has(name) })
		comp.observed.keys = orderedKeys(comp.observed.m, comp.declaredUnknowns)
	}
	return nil
}

// indexExprReferences records the same variable-reference positions as exprReferencesVar.
func indexExprReferences(expr Expression, names map[string]bool) {
	if name, ok := expr.(string); ok {
		names[name] = true
	} else if node, ok := asExprNode(expr); ok {
		for _, child := range exprRefChildren(node) {
			indexExprReferences(child.Child, names)
		}
	}
}

// isImplicitLHS reports whether an equation left side makes the equation
// implicit: anything but a bare name or a `D`, `ic`, `index` or `faq` node.
func isImplicitLHS(lhs Expression) bool {
	if _, ok := lhs.(string); ok {
		return false
	}
	if node, ok := asExprNode(lhs); ok {
		switch node.Op {
		case "D", "ic", "index", "faq":
			return false
		}
	}
	return true
}

// checkVariableMapEndpoints is the resolution preflight for every
// `variable_map` entry: each endpoint must name a state, parameter or observed
// the collected system carries, under its FULL dot path (esm-spec §4.6).
//
// Until it existed both halves failed silently: applyVariableMap substitutes
// `to` -> `from` whether or not either name binds, and its promotion step's
// `parameters.remove` returns an `ok` that was discarded with `continue`. An
// endpoint resolving to nothing therefore produced a flattened system
// indistinguishable from one where the coupling had been applied and had
// simply had no effect.
//
// No exemption for a `from` whose owner is a `data_sources` key: a data source
// is not a coupling endpoint (esm-spec §8), so a field it serves is reached
// through the data-fed parameter that names it in `update.from`.
//
// Deliberately NOT checked: whether a promoting transform's `to` is a
// PARAMETER rather than an unknown. tests/valid/scoped_refs_coupling.esm maps
// `param_to_var` onto a declared unknown, and tightening that is a separate
// question from whether the endpoint resolves at all.
//
// An endpoint in an instance scope (esm-spec §6.4) names nothing yet: its
// instances are made by the `operator_compose` entries, after which
// intermediates.checkReferences checks it.
func checkVariableMapEndpoints(declared map[string]bool, inInstanceScope func(string) bool, coupling []CouplingEntry) error {
	for _, entry := range coupling {
		vm, ok := entry.(VariableMapCoupling)
		if !ok {
			continue
		}
		for _, side := range []struct{ name, endpoint string }{
			{"from", vm.From}, {"to", vm.To},
		} {
			if side.endpoint == "" || declared[side.endpoint] || inInstanceScope(side.endpoint) {
				continue
			}
			return &variableMapUnresolvedEndpointError{
				From: vm.From, To: vm.To, Side: side.name, Endpoint: side.endpoint,
			}
		}
	}
	return nil
}

// declaredVariableNames is the namespaced name of every state, parameter and
// observed the collected components carry, at any subsystem depth.
func declaredVariableNames(components map[string]*componentSystem, order []string) map[string]bool {
	declared := map[string]bool{}
	for _, sysName := range order {
		comp := components[sysName]
		for _, t := range []*varTable{comp.stateVars, comp.parameters, comp.observed} {
			for _, v := range t.slice() {
				declared[v.Name] = true
			}
		}
	}
	return declared
}

// checkTranslateEndpoints is the resolution preflight for every
// `operator_compose` `translate` endpoint (esm-spec §10.2 "Every endpoint names
// a variable"): one that names no declared variable is `unresolved_scoped_ref`.
// It used to be dropped silently, so a misspelled endpoint merged nothing. It
// runs on the post-`coupling_import` list, so a library's substituted endpoints
// are checked here.
func checkTranslateEndpoints(file *ESMFile, declared map[string]bool, coupling []CouplingEntry) error {
	for i, entry := range coupling {
		oc, ok := entry.(OperatorComposeCoupling)
		if !ok {
			continue
		}
		pointer := fmt.Sprintf("/coupling/%d/translate", i)
		missing := unresolvedTranslateEndpoints(oc, file.declarationOrder(pointer),
			func(name string) bool { return declared[name] })
		if len(missing) > 0 {
			return &operatorComposeUnresolvedTranslateError{variableMapTransformError{
				Code:    ErrorUnresolvedScopedRef,
				Pointer: pointer,
				Message: fmt.Sprintf(
					"operator_compose translate endpoint '%s' names no variable (esm-spec §10.2)",
					missing[0]),
			}}
		}
	}
	return nil
}

type variableMapBinding struct {
	source string
	value  Expression
}

// applyVariableMap substitutes the target parameter with the source variable.
//
// A named transform removes the target when the source has another name.
// A data-fed source may inherit the target's shape for `param_to_var`,
// `conversion_factor`, or the empty/absent transform (esm-libraries-spec §4.7.3).
// The source keeps its other declaration fields.
//
// shapeless is dataFedWithoutShape of the document: the data-fed parameters
// that take a shaped target's shape rather than keep their own.
func applyVariableMap(components map[string]*componentSystem, order []string, entry VariableMapCoupling, index int, shapeless map[string]bool, replaced map[string]variableMapBinding, independent string) error {
	if entry.From == "" || entry.To == "" {
		return nil
	}
	if entry.TransformIsExpression() {
		return applyVariableMapExpression(components, order, entry, index, independent)
	}
	scaled := entry.Factor != nil && *entry.Factor != 1.0
	if entry.From == entry.To && !scaled {
		return nil
	}

	// Resolve a source removed by an earlier mapping, preserving its scales.
	source := entry.From
	var src Expression = source
	for binding, ok := replaced[source]; ok; binding, ok = replaced[source] {
		src = substituteExpr(src, map[string]Expression{source: binding.value})
		source = binding.source
	}
	if source == entry.To && entry.From != entry.To {
		return fmt.Errorf("variable_map: cyclic chain through %q has no surviving source", source)
	}
	if scaled {
		src = ExprNode{Op: "*", Args: []any{*entry.Factor, src}}
	}
	bindings := map[string]Expression{entry.To: src}
	// The join sidecars take the same rewrite as a NAME pair, built once rather
	// than per equation.
	joinRenames := map[string]string{entry.To: source}
	rewrite := func(e Expression) Expression {
		return renameJoinNames(substituteExpr(e, bindings), joinRenames)
	}
	// A substitution changes an INPUT of a term, not its author: it applies
	// inside each contribution and adds no origin (§4.7.5 provenance table).
	for _, sysName := range order {
		comp := components[sysName]
		for i, eq := range comp.equations {
			comp.equations[i] = mapContributions(eq, rewrite, substituteExpr(eq.LHS, bindings))
		}
	}
	// A bound naming the replaced parameter follows the replacement, as an
	// equation's reference does (esm-libraries-spec §4.7.5).
	rewriteBounds(components, func(e Expression) Expression { return substituteExpr(e, bindings) })

	if entry.From == entry.To {
		return nil
	}
	entry.From = source
	transform := strings.ToLower(entry.TransformKind())
	for _, sysName := range order {
		comp := components[sysName]
		toVar, ok := comp.parameters.remove(entry.To)
		if !ok {
			continue
		}
		replaced[entry.To] = variableMapBinding{source, src}
		if transform != "param_to_var" && transform != "conversion_factor" && transform != "" {
			continue
		}
		if err := carryDataFedSourceShape(components, order, entry, toVar, shapeless); err != nil {
			return err
		}
	}
	return nil
}

// carryDataFedSourceShape gives a shapeless data-fed source its shaped
// target's shape, or refuses a source whose shape is not the target's
// (esm-libraries-spec §4.7.3).
//
// The source survives the edge as its own declaration — units, default,
// `update`. When the removed target is shaped and the source is a data-fed
// parameter, the rewritten equations index the source with the target's
// indices:
//
//   - a source that DECLARES NO `shape` (shapeless holds its scoped name) takes
//     the target's. Every further edge from it must name a target of that same
//     shape, so one shapeless source feeding two targets of different shapes is
//     refused whichever entry comes first;
//   - a source that declares a `shape` — `[]`, a scalar buffer, included —
//     keeps it, and it must equal the target's.
func carryDataFedSourceShape(components map[string]*componentSystem, order []string,
	entry VariableMapCoupling, target FlattenedVariable, shapeless map[string]bool) error {
	if len(target.Shape) == 0 {
		return nil
	}
	for _, sysName := range order {
		comp := components[sysName]
		source, ok := comp.parameters.m[entry.From]
		if !ok {
			continue
		}
		if !isDataFed(source) {
			return nil
		}
		if shapeless[entry.From] && len(source.Shape) == 0 {
			source.Shape = append([]string(nil), target.Shape...)
			comp.parameters.set(source)
			return nil
		}
		if slices.Equal(source.Shape, target.Shape) {
			return nil
		}
		return &variableMapShapeConflictError{
			From:        entry.From,
			To:          entry.To,
			SourceShape: append([]string{}, source.Shape...),
			TargetShape: append([]string{}, target.Shape...),
			Shapeless:   shapeless[entry.From],
		}
	}
	return nil
}

// dataFedWithoutShape returns the scoped names of every data-fed parameter
// that declares no `shape`.
//
// Absent and `[]` differ here, and only here: `[]` declares a scalar buffer,
// while an absent `shape` takes that of the `param_to_var` target the
// parameter replaces (esm-libraries-spec §4.7.3, esm-spec §8.5.1). The
// flattened tables do not keep the difference, so it is read off the
// declarations.
func dataFedWithoutShape(file *ESMFile) map[string]bool {
	names := map[string]bool{}
	dataFed := func(rules []ParameterUpdate) bool {
		for _, rule := range rules {
			if rule.Kind == UpdateKindData && rule.From != nil {
				return true
			}
		}
		return false
	}
	var walk func(model *Model, scope string)
	walk = func(model *Model, scope string) {
		for name, v := range model.Variables {
			if v.Type == VarTypeParameter && v.Shape == nil && dataFed(v.UpdateRules()) {
				names[scope+"."+name] = true
			}
		}
		for name, raw := range model.Subsystems {
			if _, _, isRef := extractRefWithBindings(raw); isRef {
				continue
			}
			if sub, ok := decodeSubsystemAs[Model](raw); ok {
				walk(&sub, scope+"."+name)
			}
		}
	}
	for name := range file.Models {
		model := file.Models[name]
		walk(&model, name)
	}
	for rsName, rs := range file.ReactionSystems {
		for pName, p := range rs.Parameters {
			if p.Shape == nil && dataFed(p.UpdateRules()) {
				names[rsName+"."+pName] = true
			}
		}
	}
	return names
}

// isDataFed reports whether v carries a `kind: "data"` update with a `from`
// binding (esm-spec §5.4) — the rule dataSourceFields lowers to a LoaderField,
// so the two agree on which parameters are data-fed.
func isDataFed(v FlattenedVariable) bool {
	for _, rule := range v.UpdateRules() {
		if rule.Kind == UpdateKindData && rule.From != nil {
			return true
		}
	}
	return false
}

// applyVariableMapExpression resolves a `variable_map` whose `transform` is an
// Expression (esm-spec §10.4/§10.5). It promotes like `param_to_var` — the
// target parameter is removed — but references to the target are NOT
// substituted: the target becomes an OBSERVED variable named exactly `to` whose
// defining equation is the transform expression VERBATIM (every reference
// inside an expression transform is fully scoped, checkExpressionTransform).
func applyVariableMapExpression(components map[string]*componentSystem, order []string, entry VariableMapCoupling, index int, independent string) error {
	if err := checkExpressionTransform(entry, index, independent); err != nil {
		return err
	}
	var targetComp *componentSystem
	var removed *FlattenedVariable
	for _, sysName := range order {
		comp := components[sysName]
		if popped, ok := comp.parameters.remove(entry.To); ok && removed == nil {
			v := popped
			removed = &v
			targetComp = comp
		}
	}
	if targetComp == nil {
		head, _, _ := strings.Cut(entry.To, ".")
		targetComp = components[head]
	}
	if targetComp == nil {
		return nil
	}
	observed := FlattenedVariable{Name: entry.To, Role: "observed", SourceSystem: targetComp.name}
	if removed != nil {
		observed.Units = removed.Units
		observed.Description = removed.Description
		observed.SourceSystem = removed.SourceSystem
		observed.Shape = slices.Clone(removed.Shape)
		// The target stays in the flattened system under its own name, so
		// its bounds stay with it (esm-spec §6.3.2).
		observed.LB = removed.LB
		observed.UB = removed.UB
	}
	targetComp.observed.set(observed)
	// The coupling entry authored this definition (§4.7.5 provenance table).
	targetComp.equations = append(targetComp.equations, FlattenedEquation{
		LHS:          entry.To,
		RHS:          entry.Transform,
		SourceSystem: targetComp.name,
		Contributions: []Contribution{{
			Expr: entry.Transform, Origins: []TermOrigin{couplingOrigin(index)}, applied: entry.applied,
		}},
		applied: appliedSides(nil, entry.applied),
	})
	return nil
}

// exprReferencesVar reports whether name occurs as a string leaf in any
// variable-reference position of expr.
func exprReferencesVar(expr Expression, name string) bool {
	if s, ok := expr.(string); ok {
		return s == name
	}
	node, ok := asExprNode(expr)
	if !ok {
		return false
	}
	for _, child := range exprRefChildren(node) {
		if exprReferencesVar(child.Child, name) {
			return true
		}
	}
	return false
}

// renameJoinNames applies a rename MAP to every plain-string `join` name.
//
// The join-side companion of the `variable_map` substitution (CONFORMANCE_SPEC
// §5.5.6). Substitute walks expression CHILDREN, so it cannot see an `on` key
// column or an `overlap`'s `src_env` / `tgt_env` — but those are references in
// the same namespaced scope as everything else. A `param_to_var` /
// `conversion_factor` map REMOVES its `to` name from the flattened parameter
// list, so a join still naming it points at a variable the system no longer
// declares.
//
// Taken as a MAP rather than a single pair, because the same hazard reaches a
// join from two directions: a `variable_map` deleting its consumer parameter
// (one pair), and an `operator_compose` renaming match deleting a dependent
// variable (a whole map, §4.7.1 step 4 / CONFORMANCE_SPEC §5.35).
func renameJoinNames(expr Expression, renames map[string]string) Expression {
	if len(renames) == 0 {
		return expr
	}
	node, ok := asExprNode(expr)
	if !ok || !exprContainsJoin(node) {
		return expr
	}
	return renameJoinNamesIn(node, renames)
}

// nameRenamer is the walker every merged-away retarget uses: an ordinary
// substitution, extended to the plain STRINGS a `join` carries.
//
// It holds the rename in both forms the two halves need — the name -> Expression
// bindings substituteExpr takes and the name -> name map the join sidecars take
// — so a caller that rewrites many expressions builds them once.
//
// Substitute itself is left alone: it is the general binding-substitution
// primitive, and a `join` string cannot hold the arbitrary EXPRESSION a binding
// may supply.
type nameRenamer struct {
	bindings map[string]Expression
	renames  map[string]string
}

func newNameRenamer(renames map[string]string) nameRenamer {
	return nameRenamer{bindings: renameBindings(renames), renames: renames}
}

// apply rewrites one expression off the names the rename deleted.
func (r nameRenamer) apply(expr Expression) Expression {
	if len(r.renames) == 0 || expr == nil {
		return expr
	}
	return renameJoinNames(substituteExpr(expr, r.bindings), r.renames)
}

func exprContainsJoin(node ExprNode) bool {
	found := false
	walkExprNodes(node, func(n ExprNode) {
		if len(n.Join) > 0 {
			found = true
		}
	})
	return found
}

func renameJoinNamesIn(expr Expression, renames map[string]string) Expression {
	node, ok := asExprNode(expr)
	if !ok {
		return expr
	}
	out, _ := mapExprRefChildren(node, func(child Expression) (Expression, error) {
		return renameJoinNamesIn(child, renames), nil
	})
	if len(node.Join) == 0 {
		return out
	}
	ren := func(v any) any {
		if s, ok := v.(string); ok {
			if to, found := renames[s]; found {
				return to
			}
		}
		return v
	}
	renList := func(v any) any {
		items, ok := v.([]any)
		if !ok {
			return v
		}
		res := make([]any, len(items))
		for i, it := range items {
			res[i] = ren(it)
		}
		return res
	}
	clauses := make([]any, len(node.Join))
	for i, raw := range node.Join {
		clause, ok := raw.(map[string]any)
		if !ok {
			clauses[i] = raw
			continue
		}
		next := make(map[string]any, len(clause))
		for k, v := range clause {
			next[k] = v
		}
		if pairs, ok := clause["on"].([]any); ok {
			renamed := make([]any, len(pairs))
			for j, pair := range pairs {
				renamed[j] = renList(pair)
			}
			next["on"] = renamed
		}
		if overlap, ok := clause["overlap"].(map[string]any); ok {
			nextOverlap := make(map[string]any, len(overlap))
			for k, v := range overlap {
				nextOverlap[k] = v
			}
			for _, side := range []string{"src_env", "tgt_env"} {
				if _, present := overlap[side]; present {
					nextOverlap[side] = renList(overlap[side])
				}
			}
			next["overlap"] = nextOverlap
		}
		clauses[i] = next
	}
	out.Join = clauses
	return out
}

// ============================================================================
// Public API
// ============================================================================

// Flatten takes an ESMFile containing multiple models and/or reaction systems
// and returns a FlattenedSystem with dot-namespaced variables (esm-libraries-spec
// §4.7.5).
//
// The algorithm:
//  1. Collect every component into a per-system bag, lowering reaction systems
//     to ODE equations and namespacing every reference.
//  2. Expand `coupling_import` entries, then apply the coupling rules into the
//     per-component equation sets.
//  3. Assemble one flat system, collect and namespace events, run the pointwise
//     spatial lift, resolve every right-hand-side structural `D` (§4.7.5 step
//     3a), pass the domain through and derive the independent variables.
//  4. Derive the canonical step-4 fields: the §6.3.1 subsets, the deferred `ic`
//     equations, and the merged expression-template registry.
func Flatten(file *ESMFile) (*FlattenedSystem, error) {
	return FlattenWithOptions(file, CouplingImportOptions{})
}

// FlattenWithOptions is Flatten with control over how `coupling_import` refs are
// resolved (esm-spec §10.10). Only needed when the file uses `coupling_import`;
// a file with no such entries flattens identically under the zero-value options.
func FlattenWithOptions(file *ESMFile, opts CouplingImportOptions) (*FlattenedSystem, error) {
	if file == nil {
		return nil, fmt.Errorf("flatten: input file is nil")
	}
	if len(file.Models) == 0 && len(file.ReactionSystems) == 0 {
		return nil, fmt.Errorf("flatten: cannot flatten an ESMFile with no models or reaction systems")
	}
	file = file.withTemplateOrigins()

	// Expand `coupling_import` entries (esm-spec §10.10.3) into concrete edges
	// BEFORE any coupling processing.
	coupling, err := expandCouplingImports(file, opts)
	if err != nil {
		return nil, fmt.Errorf("flatten: %w", err)
	}
	// esm-spec §8.5.1: a record shape that arrives through an imported
	// `param_to_var` edge is first decidable here, and so is the number of
	// records each data-fed parameter receives.
	recordCounts, err := checkRecordShapesAfterImports(file, coupling)
	if err != nil {
		return nil, err
	}

	preflight := *file
	preflight.Coupling = coupling
	if err := unresolvedReferenceError(&preflight); err != nil {
		return nil, err
	}
	if conflicting := conflictingDerivativeSpecies(file, coupling); len(conflicting) > 0 {
		return nil, &ConflictingDerivativeError{Message: fmt.Sprintf(
			"flatten: species with both an explicit derivative equation and a reaction contribution: %s (esm-libraries-spec §4.7.5)",
			strings.Join(conflicting, ", "))}
	}
	components, order, err := collectComponents(file)
	if err != nil {
		return nil, err
	}
	metadata := FlattenMetadata{
		SourceSystems:   append([]string(nil), order...),
		CouplingRules:   []string{},
		OperatorApplies: []string{},
		Callbacks:       []string{},
	}
	im, err := applyCouplings(file, components, order, &metadata, coupling)
	if err != nil {
		return nil, err
	}

	flat, err := assembleSystem(file, components, order, metadata)
	if err != nil {
		return nil, err
	}
	for i := range flat.LoaderFields {
		if n, ok := recordCounts[flat.LoaderFields[i].Name]; ok {
			flat.LoaderFields[i].RecordsPerSample = n
		}
	}
	if err := namespaceEvents(file, flat, im); err != nil {
		return nil, err
	}
	if err := applyPointwiseLift(flat, coupling); err != nil {
		return nil, err
	}
	if err := im.checkLiftedAxes(flat); err != nil {
		return nil, err
	}
	// esm-libraries-spec §4.7.5 step 3a: resolve every right-hand-side structural
	// `D` to the tendency the system defines (esm-spec §4.2). After the coupling
	// rules and the lift, so a merged state yields its WHOLE tendency.
	resolveRHSTimeDerivatives(flat)
	if file.Domain != nil {
		flat.Domain = file.Domain
	}
	deriveIndependentVars(flat)

	// The remaining canonical step-4 fields, all derived LAST over the finished
	// system so they see the equations coupling and the lift actually produced.
	classifyFlattened(flat)
	lookup := flat.shapeLookup()
	if err := collectFieldICs(flat, lookup); err != nil {
		return nil, err
	}
	if err := checkFlattenedBalance(flat, lookup); err != nil {
		return nil, err
	}
	// A carried body reads no component name once closed (esm-spec §10.7), so
	// a name a coupling rule rewrote is never left in it.
	flat.TemplateRegistry = mergedTemplateRegistry(file)
	// Bring a scaled ANGLE argument of sin/cos/tan to radians (esm-spec §4.8.3,
	// issue #409). See normalizeAngleArguments.
	normalizeFlattenedAngleArguments(flat)
	// Write the elementwise lift (esm-spec §9.6.11) into the equations.
	liftElementwiseApplications(flat)
	return flat, nil
}

// unresolvedReferenceError refuses the first reference that resolves nowhere
// in a model's equations, variable `update` expressions or bounds, or in a
// reaction system's rates or constraint equations, at any depth (esm-spec §4.6,
// §4.9.5, §6.3.2): namespacing would otherwise emit it as a dangling name. It is
// validate's own reference walk (validateModelReferences,
// validateReactionReferences, validateVariableBounds), so validate and flatten
// refuse the same names with the same codes: `undefined_variable` for a bare
// name or a bound, `undefined_parameter` for a bare name in a rate and
// `unresolved_scoped_ref` for a dotted name in an expression; a model a coupling
// entry names keeps validate's leniency for bare names.
func unresolvedReferenceError(file *ESMFile) error {
	s := newStructuralScan(file)
	for _, name := range sortedKeys(file.Models) {
		model := file.Models[name]
		s.validateModelReferences(name, &model, "/models/"+escapeJSONPointerSegment(name))
	}
	var visitSystem func(name string, system *ReactionSystem, path string)
	visitSystem = func(name string, system *ReactionSystem, path string) {
		s.validateReactionReferences(name, system, path)
		forEachReactionSubsystem(name, system, path, visitSystem)
	}
	for _, name := range sortedKeys(file.ReactionSystems) {
		system := file.ReactionSystems[name]
		visitSystem(name, &system, "/reaction_systems/"+escapeJSONPointerSegment(name))
	}
	s.validateVariableBounds(true)
	for _, e := range s.errors {
		if e.Code == ErrorUndefinedVariable || e.Code == ErrorUndefinedParameter || e.Code == ErrorUnresolvedScopedRef {
			return withETPath(newETErr(e.Code, fmt.Sprintf(
				"flatten: %s; a reference names a variable of the component that carries it, or reaches another by a scoped name (esm-spec §4.6)",
				e.Message)), e.Path)
		}
	}
	return nil
}

// normalizeFlattenedAngleArguments folds the declared angle scale into every
// circular-trig argument, so an evaluator receives RADIANS (esm-spec §4.8.3
// "Angles are the ONE exception").
//
// `deg` is a registry unit at scale π/180, so `sin(theta [deg])` is a
// CONFORMING document — and before this every binding handed the stored number
// straight to `sin`, returning sin(90) = 0.894 where 1 was meant, with no
// diagnostic (issue #409). The conversion is exact and has exactly one reading,
// which is why this half converts where the dimensionless-but-scaled half
// refuses.
//
// Why here. Flatten is the single funnel every evaluator draws from, so one
// phase here converts for all of them and they cannot diverge. It is NOT on the
// validation path (Validate never flattens), so the checker keeps seeing the
// authored spelling: a rewrite visible to the checker would turn
// `sin(theta [deg])` into `sin(theta * 0.01745…)`, whose bare literal makes the
// product UNDETERMINABLE (§4.8.4) and silently disables the very check this
// change strengthens.
//
// The Go binding runs no evaluator, but the flattened form is a CROSS-BINDING
// artefact pinned by tests/conformance/flatten, so it performs the same rewrite
// at the same place in the pipeline as the four bindings that do.
func normalizeFlattenedAngleArguments(flat *FlattenedSystem) {
	raw := map[string]string{}
	for _, group := range [][]FlattenedVariable{flat.StateVariables, flat.Parameters, flat.ObservedVariables} {
		for _, v := range group {
			if v.Units != nil {
				if _, seen := raw[v.Name]; !seen {
					raw[v.Name] = *v.Units
				}
			}
		}
	}
	env, _ := BuildUnitEnv(raw)
	// A document that declares no angle at a scale other than 1 cannot be
	// rewritten, so decide that from the DECLARATIONS and walk nothing.
	scaled := false
	for _, u := range env {
		if _, ok := angleNormalizationFactor(u); ok {
			scaled = true
			break
		}
	}
	if !scaled {
		return
	}

	rewrite := func(e Expression) Expression {
		out, _ := normalizeAngleArguments(e, env)
		return out
	}
	for i, eq := range flat.Equations {
		flat.Equations[i] = mapContributions(eq, rewrite, eq.LHS)
	}
	for i := range flat.FieldICs {
		flat.FieldICs[i].Expr = rewrite(flat.FieldICs[i].Expr)
	}
	for i, eq := range flat.InitializationEquations {
		flat.InitializationEquations[i] = mapContributions(eq, rewrite, rewrite(eq.LHS))
	}
	// Events are rewritten too, although this binding runs no evaluator: the
	// Julia binding exports the flattened form to ModelingToolkit, which does
	// run events, so leaving a `sin(theta [deg])` in an event condition
	// unconverted would put the defect back in the one place a binding still
	// evaluates it — and would make the five flattened forms disagree.
	for i := range flat.ContinuousEvents {
		ev := &flat.ContinuousEvents[i]
		for j := range ev.Conditions {
			ev.Conditions[j] = rewrite(ev.Conditions[j])
		}
		for j := range ev.Affects {
			ev.Affects[j].RHS = rewrite(ev.Affects[j].RHS)
		}
		for j := range ev.AffectNeg {
			ev.AffectNeg[j].RHS = rewrite(ev.AffectNeg[j].RHS)
		}
	}
	for i := range flat.DiscreteEvents {
		ev := &flat.DiscreteEvents[i]
		if ev.Trigger.Type == "condition" && ev.Trigger.Expression != nil {
			ev.Trigger.Expression = rewrite(ev.Trigger.Expression)
		}
		for j := range ev.Affects {
			ev.Affects[j].RHS = rewrite(ev.Affects[j].RHS)
		}
	}
}

// normalizeAngleArguments rewrites every sin/cos/tan in `expr` whose argument is
// an angle at a scale other than 1 so the argument is in RADIANS. `changed`
// reports whether anything was rewritten.
//
// IDENTITY-PRESERVING: when nothing in a subtree is rewritten the ORIGINAL
// Expression is returned, not a rebuild. That matters twice over here. The
// walked tree holds raw decoded JSON as well as normalized nodes, so rebuilding
// unconditionally would silently retype every `map[string]any` operand as an
// `ExprNode` and change what a round-trip emits; and template expansion leaves
// structurally SHARED sub-expressions, which an unconditional rebuild would
// rematerialize as a tree.
func normalizeAngleArguments(expr Expression, env map[string]Unit) (Expression, bool) {
	node, ok := asExprNode(expr)
	if !ok {
		return expr, false
	}
	// Children first, so a nested sin(theta [deg]) inside another argument is
	// converted too.
	childChanged := false
	out, err := mapExprChildren(node, func(child Expression) (Expression, error) {
		rewritten, did := normalizeAngleArguments(child, env)
		childChanged = childChanged || did
		return rewritten, nil
	})
	if err != nil {
		return expr, false
	}
	switch out.Op {
	case "sin", "cos", "tan":
	default:
		if !childChanged {
			return expr, false
		}
		return out, true
	}
	if len(out.Args) == 1 {
		if arg, err := propagateDimension(out.Args[0], env); err == nil && arg != nil {
			if factor, ok := angleNormalizationFactor(*arg); ok {
				out.Args = []any{ExprNode{Op: "*", Args: []any{out.Args[0], factor}}}
				return out, true
			}
		}
	}
	if !childChanged {
		return expr, false
	}
	return out, true
}

// collectComponents collects every component system into a per-system bag,
// walking models then reaction systems in DOCUMENT order.
func collectComponents(file *ESMFile) (map[string]*componentSystem, []string, error) {
	// esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6: a dotted or empty key, or a
	// dotted independent variable, makes two flat names one.
	if err := nameRuleError(fileNameErrors(file)); err != nil {
		return nil, nil, err
	}
	// esm-spec §4.9.1.4: a shared key would make two components one name.
	if err := duplicateComponentKeyError(file.Models, file.ReactionSystems); err != nil {
		return nil, nil, err
	}
	components := map[string]*componentSystem{}
	var order []string
	sources := file.DataSources
	coordinates := documentCoordinateNames(file)
	dotted := dottedTargetsOf(file.Models)
	for _, name := range orderedKeys(file.Models, file.declarationOrder("/models")) {
		model := file.Models[name]
		if model.unresolvedMountRef != "" {
			return nil, nil, unresolvedTopLevelMountError("models", name, model.unresolvedMountRef)
		}
		comp, err := collectModel(file, &model, name, "/models/"+name, sources, coordinates, dotted)
		if err != nil {
			return nil, nil, err
		}
		components[name] = comp
		order = append(order, name)
	}
	for _, name := range orderedKeys(file.ReactionSystems, file.declarationOrder("/reaction_systems")) {
		rs := file.ReactionSystems[name]
		if rs.unresolvedMountRef != "" {
			return nil, nil, unresolvedTopLevelMountError("reaction_systems", name, rs.unresolvedMountRef)
		}
		comp, err := collectReactionSystem(file, &rs, name, "/reaction_systems/"+name, sources, coordinates)
		if err != nil {
			return nil, nil, err
		}
		components[name] = comp
		order = append(order, name)
	}
	return components, order, nil
}

// applyCouplings applies the file's coupling entries to `components` in place,
// walking the post-`coupling_import` list in array order. `operator_compose`
// runs first so its placeholder expansion and merge happen before any
// `variable_map` substitution rewrites the dependent variable names out from
// under it.
func applyCouplings(file *ESMFile, components map[string]*componentSystem, order []string,
	metadata *FlattenMetadata, coupling []CouplingEntry) (intermediates, error) {
	var composes []OperatorComposeCoupling
	for _, entry := range coupling {
		if c, ok := entry.(OperatorComposeCoupling); ok {
			composes = append(composes, c)
		}
	}
	im := intermediates{operatorModels: operatorModelsOf(file, components, composes), applied: map[int]bool{}}
	// Endpoint preflight, against the PRE-coupling tables: an `operator_compose`
	// `translate` merge (§10.2) legitimately consumes one of two spellings of a
	// quantity, so checking after it ran would flag a well-formed endpoint.
	declared := declaredVariableNames(components, order)
	if err := checkVariableMapEndpoints(declared, im.inInstanceScope, coupling); err != nil {
		return im, err
	}
	if err := checkTranslateEndpoints(file, declared, coupling); err != nil {
		return im, err
	}

	// `couple` and `variable_map` entries keep their position in the expanded
	// sequence: it is the {"coupling": k} origin of every expression they author
	// (§4.7.5 provenance table).
	type indexedCouple struct {
		index int
		entry CouplingCouple
	}
	type indexedVariableMap struct {
		index int
		entry VariableMapCoupling
	}
	var couples []indexedCouple
	var varMaps []indexedVariableMap
	for i, entry := range coupling {
		switch c := entry.(type) {
		case CouplingCouple:
			couples = append(couples, indexedCouple{i, c})
		case VariableMapCoupling:
			varMaps = append(varMaps, indexedVariableMap{i, c})
		case OperatorApplyCoupling:
			metadata.OperatorApplies = append(metadata.OperatorApplies, c.Operator)
		case CallbackCoupling:
			metadata.Callbacks = append(metadata.Callbacks, c.CallbackID)
		}
		metadata.CouplingRules = append(metadata.CouplingRules, describeCoupling(entry, file, i))
	}

	// The document-wide merge map: every state spelling an `operator_compose`
	// renaming match has DELETED, mapped onto the survivor (issue #230). It
	// accumulates across the `operator_compose` pass and is applied to the
	// by-name endpoints of every entry that has not run yet, so an entry naming
	// a merged-away spelling resolves to the survivor instead of dangling.
	independent := fileIndepVar(file)
	shapeless := dataFedWithoutShape(file)
	replaced := map[string]variableMapBinding{}
	// An edge from one operator model's intermediate into a parameter of another
	// composed onto the same system is read per state, like a read by name
	// (esm-spec §6.4), so it is applied before there are instances.
	for {
		var joined []indexedVariableMap
		for _, vm := range varMaps {
			if !im.applied[vm.index] && im.joins(vm.entry) {
				joined = append(joined, vm)
			}
		}
		if len(joined) == 0 {
			break
		}
		for _, vm := range joined {
			if err := applyVariableMap(components, order, vm.entry, vm.index, shapeless, replaced, independent); err != nil {
				return im, err
			}
			im.applied[vm.index] = true
			im.declareObserved(vm.entry.To)
		}
		im.findDependent()
	}
	mergedRenames, instances, err := im.apply(composes, intervalSizes(file.IndexSets))
	if err != nil {
		return im, err
	}
	if len(mergedRenames) > 0 {
		metadata.MergedVariableRenames = mergedRenames
	}
	metadata.PlaceholderInstances = instances
	for _, intermediate := range instances {
		if len(intermediate.Instances) == 0 {
			if im.absent == nil {
				im.absent = map[string]bool{}
			}
			im.absent[intermediate.Name] = true
		}
	}
	if err := im.checkReferences(order, coupling, metadata); err != nil {
		return im, err
	}
	for _, cp := range couples {
		if err := applyCouple(components, order, retargetPendingCouple(cp.entry, mergedRenames), cp.index, independent); err != nil {
			return im, err
		}
	}
	for _, vm := range varMaps {
		if im.applied[vm.index] {
			continue
		}
		resolved := retargetPendingVariableMap(vm.entry, mergedRenames)
		if err := applyVariableMap(components, order, resolved, vm.index, shapeless, replaced, independent); err != nil {
			return im, err
		}
	}
	return im, nil
}

// assembleSystem folds the per-component pieces into one FlattenedSystem,
// rejecting a document in which two systems define non-additive equations for
// the same dependent variable.
func assembleSystem(file *ESMFile, components map[string]*componentSystem, order []string,
	metadata FlattenMetadata) (*FlattenedSystem, error) {
	flat := &FlattenedSystem{
		IndependentVariables: []string{DefaultIndepVar},
		Metadata:             metadata,
	}
	for _, name := range orderedKeys(file.IndexSets, file.declarationOrder("/index_sets")) {
		flat.IndexSets = append(flat.IndexSets, FlattenedIndexSet{Name: name, Set: file.IndexSets[name]})
	}

	combined := newComponentSystem("")
	for _, name := range order {
		combined.merge(components[name])
	}
	flat.StateVariables = combined.stateVars.slice()
	flat.Parameters = combined.parameters.slice()
	flat.ObservedVariables = combined.observed.slice()
	flat.LoaderFields = append(flat.LoaderFields, combined.loaderFields...)

	seen := map[string]FlattenedEquation{}
	for _, eq := range combined.equations {
		dep := lhsDependentVar(eq.LHS)
		// Equations that use array ops may legitimately define different index
		// subsets of the same state variable (stencil interior + BCs,
		// block-assembled makearray, ...), so the scalar-only dedup check is
		// skipped for them.
		isArrayEq := exprHasArrayOp(eq.LHS) || exprHasArrayOp(eq.RHS)
		if dep != "" && !isArrayEq {
			if existing, ok := seen[dep]; ok {
				if sameExpression(existing.RHS, eq.RHS) {
					continue
				}
				// A single source system that authored two equations with the
				// same scalar LHS expressed an algebraic constraint on purpose
				// (K = f(T) AND K = [H+][OH-]); structural simplification
				// resolves which equation defines which variable. A CROSS-system
				// clash is over-determination.
				if existing.SourceSystem != eq.SourceSystem &&
					!exprHasArrayOp(existing.LHS) && !exprHasArrayOp(existing.RHS) {
					return nil, &ConflictingDerivativeError{Message: fmt.Sprintf(
						"flatten: two systems define non-additive equations for variable %q: %s vs %s",
						dep, existing.SourceSystem, eq.SourceSystem)}
				}
			}
			seen[dep] = eq
		}
		flat.Equations = append(flat.Equations, eq)
	}
	return flat, nil
}

// namespaceEvents collects the components' events in document order,
// resolving references in the scope of the model or subsystem that owns them.
func namespaceEvents(file *ESMFile, flat *FlattenedSystem, im intermediates) error {
	var refused error
	bare := map[string]Expression{}
	for _, table := range [][]FlattenedVariable{flat.StateVariables, flat.Parameters} {
		for _, v := range table {
			short := v.Name
			if idx := strings.LastIndex(short, "."); idx >= 0 {
				short = short[idx+1:]
			}
			if _, seen := bare[short]; !seen {
				bare[short] = v.Name
			}
		}
	}

	// An `operator_compose` renaming match DELETED spellings before this ran
	// (§4.7.1 step 4), and the tables above no longer carry them — so an event
	// naming a merged-away state matches nothing here and is left holding a
	// reference to a variable the flattened system does not declare. An affect
	// writing to an unknown the system does not declare is a wrong ANSWER, not a
	// refusal, which is what makes this the silent one of the four surfaces.
	// Seed both spellings an author could have written: the FULLY-QUALIFIED dead
	// name, and its bare local name.
	//
	// The bare half is not redundant. Where the survivor carries a DIFFERENT
	// local name — a `translate` folding `Sink.O3` onto `Chem.ozone` — nothing in
	// the flattened system is spelled `O3` any more, so the bare reference the
	// author wrote inside `Sink` resolves to nothing without it. Where the two
	// locals agree, the loop above already bound the bare name to the survivor
	// and the seen-check leaves it alone: a LIVE variable always wins over a dead
	// alias, which is the precedence every other name-keyed surface uses —
	// resolution must never shadow a variable the system really has
	// (CONFORMANCE_SPEC §5.35). Seeded in sorted order, because two dead names
	// can share a bare tail and Go randomizes map iteration.
	for _, gone := range sortedKeys(flat.Metadata.MergedVariableRenames) {
		survivor := flat.Metadata.MergedVariableRenames[gone]
		if _, seen := bare[gone]; !seen {
			bare[gone] = survivor
		}
		short := gone
		if idx := strings.LastIndex(short, "."); idx >= 0 {
			short = short[idx+1:]
		}
		// The local name of an instance stands for all of them.
		if _, seen := bare[short]; !seen && !im.inInstanceScope(survivor) {
			bare[short] = survivor
		}
	}

	appendEvents := func(owner string, discrete []DiscreteEvent, continuous []ContinuousEvent) {
		if len(discrete) == 0 && len(continuous) == 0 {
			return
		}
		scope := maps.Clone(bare)
		prefix := owner + "."
		for gone, survivor := range flat.Metadata.MergedVariableRenames {
			if local, ok := strings.CutPrefix(gone, prefix); ok {
				scope[local] = survivor
			}
		}
		for _, table := range [][]FlattenedVariable{flat.StateVariables, flat.Parameters, flat.ObservedVariables} {
			for _, variable := range table {
				if local, ok := strings.CutPrefix(variable.Name, prefix); ok {
					scope[local] = variable.Name
				}
			}
		}
		// An intermediate without an instance stays in scope, to be refused by name.
		for name := range im.absent {
			if local, ok := strings.CutPrefix(name, prefix); ok {
				scope[local] = name
			}
		}
		check := func(name string, names map[string]bool, affects ...AffectEquation) {
			for _, affect := range affects {
				maps.Copy(names, namesRead(affect.LHS, affect.RHS))
			}
			if refused == nil {
				refused = im.checkEvent(&flat.Metadata, names, scope, owner, fmt.Sprintf("the event '%s'", name))
			}
		}
		for _, de := range discrete {
			names := map[string]bool{}
			if de.Trigger.Type == "condition" {
				names = namesRead(de.Trigger.Expression)
			}
			check(de.Name, names, de.Affects...)
			out := de
			out.Affects = namespaceAffects(de.Affects, scope)
			// A `condition` trigger names variables the same way an affect RHS
			// does, so it follows the same registry. (The corpus does not pin
			// this — it records only an event's name, conditions and affects —
			// but a trigger left un-namespaced references a variable the
			// flattened system no longer declares.)
			if de.Trigger.Type == "condition" && de.Trigger.Expression != nil {
				out.Trigger.Expression = namespaceEventExpr(de.Trigger.Expression, scope)
			}
			flat.DiscreteEvents = append(flat.DiscreteEvents, out)
		}
		for _, ce := range continuous {
			name := "unnamed"
			if ce.Name != nil {
				name = *ce.Name
			}
			check(name, namesRead(ce.Conditions...), slices.Concat(ce.Affects, ce.AffectNeg)...)
			out := ce
			conditions := make([]Expression, len(ce.Conditions))
			for i, c := range ce.Conditions {
				conditions[i] = namespaceEventExpr(c, scope)
			}
			out.Conditions = conditions
			out.Affects = namespaceAffects(ce.Affects, scope)
			if ce.AffectNeg != nil {
				out.AffectNeg = namespaceAffects(ce.AffectNeg, scope)
			}
			flat.ContinuousEvents = append(flat.ContinuousEvents, out)
		}
	}

	var modelEvents func(Model, string, string)
	modelEvents = func(model Model, owner, pointer string) {
		appendEvents(owner, model.DiscreteEvents, model.ContinuousEvents)
		for _, key := range orderedKeys(model.Subsystems, file.declarationOrder(pointer+"/subsystems")) {
			if child, ok := decodeSubsystemAs[Model](model.Subsystems[key]); ok {
				modelEvents(child, owner+"."+key, pointer+"/subsystems/"+key)
			}
		}
	}
	var reactionEvents func(ReactionSystem, string, string)
	reactionEvents = func(system ReactionSystem, owner, pointer string) {
		appendEvents(owner, system.DiscreteEvents, system.ContinuousEvents)
		for _, key := range orderedKeys(system.Subsystems, file.declarationOrder(pointer+"/subsystems")) {
			if child, ok := decodeSubsystemAs[ReactionSystem](system.Subsystems[key]); ok {
				reactionEvents(child, owner+"."+key, pointer+"/subsystems/"+key)
			}
		}
	}
	for _, name := range orderedKeys(file.Models, file.declarationOrder("/models")) {
		modelEvents(file.Models[name], name, "/models/"+name)
	}
	for _, name := range orderedKeys(file.ReactionSystems, file.declarationOrder("/reaction_systems")) {
		reactionEvents(file.ReactionSystems[name], name, "/reaction_systems/"+name)
	}
	return refused
}

// namespaceAffects rewrites each affect's LHS name and RHS expression to
// dot-namespaced form where they unambiguously match a known variable.
func namespaceAffects(affects []AffectEquation, bare map[string]Expression) []AffectEquation {
	if affects == nil {
		return nil
	}
	out := make([]AffectEquation, len(affects))
	for i, affect := range affects {
		lhs := affect.LHS
		if ns, ok := bare[lhs].(string); ok {
			lhs = ns
		}
		out[i] = AffectEquation{LHS: lhs, RHS: namespaceEventExpr(affect.RHS, bare)}
	}
	return out
}

// namespaceEventExpr applies the event's coupling-aware renames to free names.
func namespaceEventExpr(expr Expression, renames map[string]Expression) Expression {
	out, err := substituteRec(expr, renames, nil, "", map[string]bool{})
	if err != nil {
		return expr
	}
	return out
}

// deriveIndependentVars derives the flattened system's independent variables
// from the equation set: time is always present, and a spatial dimension is
// added when an UNDISCRETIZED spatial differential still names it.
// The axes are collected in DOCUMENT ORDER -- the order the scan first meets
// them -- not sorted. This used to collect into a map and sort on the way out;
// because Go randomizes map iteration, the sort was also the only thing making
// the output deterministic, which hid that the order was wrong rather than
// merely arbitrary. `full_coupled` names lon, lat, lev and emitted lat, lev,
// lon. For a PDE the axis order is the order a downstream array layout follows
// (esm-libraries-spec §4.7.5 step 4's ordering rule, and §4.7.6).
func deriveIndependentVars(flat *FlattenedSystem) {
	seen := map[string]bool{}
	names := make([]string, 0, 4)
	add := func(axis string) {
		if axis == "" || seen[axis] {
			return
		}
		seen[axis] = true
		names = append(names, axis)
	}
	appendDims := func(expr Expression) {
		walkExprNodes(expr, func(n ExprNode) {
			if n.Dim != nil {
				add(*n.Dim)
			}
			// `wrt` is the other axis-naming scalar field, and a differential
			// taken with respect to anything but time names a spatial axis
			// exactly as `dim` does ("`D` with `wrt != \"t\"`"). Scanning
			// `dim` alone made `D(u,t) = k * D(u,x)`, the heat equation, come
			// out as a pure ODE.
			if n.Wrt != nil && *n.Wrt != DefaultIndepVar {
				add(*n.Wrt)
			}
		})
	}
	for _, eq := range flat.Equations {
		appendDims(eq.LHS)
		appendDims(eq.RHS)
	}
	flat.IndependentVariables = append([]string{DefaultIndepVar}, names...)
}

// classificationView is a model-shaped view of the flattened system that the
// esm-spec §6.3.1 classification functions accept.
//
// Classification is re-run over the FLATTENED system rather than per component
// because flattening moves the ground under it: `operator_compose` merges two
// right-hand sides into one equation, `variable_map` deletes a parameter and
// promotes a variable in its place, and the pointwise lift rewrites a scalar
// state ODE into a `faq`. A per-component answer namespaced after the
// fact would describe the document, not the system produced from it.
//
// The view hands the classifier the two DECLARED types and the raw update /
// distribution metadata and lets it derive everything else: reading a derived
// role to answer a derived question is precisely what 1.0.0 removes.
func (f *FlattenedSystem) classificationView() Model {
	variables := map[string]ModelVariable{}
	add := func(v FlattenedVariable, declared string) {
		if _, seen := variables[v.Name]; seen {
			return
		}
		mv := ModelVariable{
			Type:         declared,
			Units:        v.Units,
			Default:      v.Default,
			Update:       v.Update,
			Distribution: v.Distribution,
		}
		if v.Shape != nil {
			mv.SetDims(slices.Clone(v.Shape))
		}
		variables[v.Name] = mv
	}
	for _, v := range f.StateVariables {
		add(v, VarTypeUnknown)
	}
	for _, v := range f.ObservedVariables {
		add(v, VarTypeUnknown)
	}
	for _, v := range f.Parameters {
		add(v, VarTypeParameter)
	}
	equations := make([]Equation, len(f.Equations))
	for i, eq := range f.Equations {
		equations[i] = Equation{LHS: eq.LHS, RHS: eq.RHS}
	}
	return Model{Variables: variables, Equations: equations}
}

// classifyFlattened fills the §6.3.1 SUBSET maps — AlgebraicVariables,
// BrownianParameters, DiscreteParameters — delegating every membership decision
// to classify.go (the binding's only sanctioned answer to these questions) and
// doing nothing here but re-imposing document order.
func classifyFlattened(flat *FlattenedSystem) {
	view := flat.classificationView()
	set := func(names []string) map[string]bool {
		out := make(map[string]bool, len(names))
		for _, n := range names {
			out[n] = true
		}
		return out
	}
	flat.AlgebraicVariables = selectOrdered(set(AlgebraicUnknowns(&view)),
		flat.StateVariables, flat.ObservedVariables)
	flat.BrownianParameters = selectOrdered(set(BrownianParameters(&view)), flat.Parameters)
	flat.DiscreteParameters = selectOrdered(set(DiscreteParameters(&view)), flat.Parameters)
}

// collectFieldICs classifies the initialization equations (esm-spec §11.4.3:
// every equation that mentions `ic`) OUT of flat.Equations: each explicit
// initial condition into FieldICs as an ordered (state, expression) pair, every
// other one into InitializationEquations.
//
// An explicit initial condition is a datum, not an equation of motion, and the
// others are the equations of the initialization system: leaving either in
// `equations` makes that list unusable for building a right-hand side without
// filtering it first, and makes equation counts incomparable across bindings.
// Runs LAST, after the lift and the independent-variable derivation, so every
// intermediate pass still sees the same equation list it always did. Returns a
// ConflictingDerivativeError when two explicit initial conditions set the same
// cell of a state.
func collectFieldICs(flat *FlattenedSystem, lookup shapeLookup) error {
	var ics []FieldIC
	var system, remaining []FlattenedEquation
	for _, eq := range flat.Equations {
		if !isInitializationEquation(eq.LHS, eq.RHS) {
			remaining = append(remaining, eq)
			continue
		}
		if target, value, ok := explicitInitialCondition(eq.LHS, eq.RHS); ok {
			side := "rhs"
			if u, isIC := icTarget(eq.RHS); isIC && u == target {
				side = "lhs"
			}
			value, err := lookup.placeInitialValue(target, value)
			if err != nil {
				return err
			}
			ics = append(ics, FieldIC{State: target, Expr: value, applied: eq.applied[side]})
		} else {
			// The other side of a solved form (`ic(u) ~ e`, `e` reading starting
			// values) is put in `u`'s frame too.
			var err error
			if u, solved := icTarget(eq.LHS); solved {
				eq.RHS, err = lookup.placeInitialValue(u, eq.RHS)
			} else if u, solved := icTarget(eq.RHS); solved {
				eq.LHS, err = lookup.placeInitialValue(u, eq.LHS)
			}
			if err != nil {
				return err
			}
			system = append(system, eq)
		}
	}
	// Two that set the same cell of one state (esm-spec §11.4.3) -- an authored
	// `ic(x)` and an operator's `ic(_var)` expanded onto `x`, or two such
	// templates -- leave nothing to say which one holds, so the document is
	// refused rather than one silently winning. Two over separate cells are not
	// a conflict.
	seen := map[string]*initialCoverage{}
	conflicts := map[string]bool{}
	var duplicated []string
	for _, ic := range ics {
		if conflicts[ic.State] {
			continue
		}
		if seen[ic.State] == nil {
			seen[ic.State] = &initialCoverage{}
		}
		if seen[ic.State].add(ic.Expr) {
			conflicts[ic.State] = true
			duplicated = append(duplicated, ic.State)
		}
	}
	if len(duplicated) > 0 {
		return &ConflictingDerivativeError{Message: "flatten: states have more than one initial condition `ic(x)` setting the same cell " +
			"(an authored one and an operator's `ic(_var)` expanded onto it, or two such templates): " +
			strings.Join(duplicated, ", ")}
	}
	flat.FieldICs = ics
	flat.InitializationEquations = system
	flat.Equations = remaining
	return nil
}
