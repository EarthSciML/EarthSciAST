// dae.go implements the Go binding's trivial-DAE strategy (discretization RFC
// §12). See ApplyDAEContract for the full contract. The package-level
// documentation lives in doc.go.

package esm

import (
	"fmt"
	"sort"
	"strings"
)

// codeNontrivialDAE is the RFC §12 stable error code raised when residual
// algebraic equations survive trivial factoring.
const codeNontrivialDAE = "E_NONTRIVIAL_DAE"

// RuleEngineError is a stable-coded error raised by the DAE contract.
// Code is one of the RFC §12 codes (e.g. E_NONTRIVIAL_DAE).
type RuleEngineError struct {
	Code    string
	Message string
}

func (e *RuleEngineError) Error() string {
	return fmt.Sprintf("[%s] %s", e.Code, e.Message)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *RuleEngineError) DiagnosticCode() string { return e.Code }

func newRuleErr(code, msg string) *RuleEngineError {
	return &RuleEngineError{Code: code, Message: msg}
}

// DAEInfo records the outcome of ApplyDAEContract on an ESMFile.
type DAEInfo struct {
	// SystemClass is "ode" if ApplyDAEContract succeeded with no
	// residual algebraic equations, else "dae".
	SystemClass string
	// AlgebraicEquationCount is the number of algebraic equations
	// remaining after trivial factoring, summed across models.
	AlgebraicEquationCount int
	// TrivialFactoredCount is the number of algebraic equations
	// substituted out and removed during factoring.
	TrivialFactoredCount int
	// PerModel maps model name to residual algebraic equation count.
	PerModel map[string]int
	// PerModelFactored maps model name to equations factored out.
	PerModelFactored map[string]int
}

// ApplyDAEContract applies the Go binding's trivial-DAE strategy to every
// applicable model in file (mutating each in place) and classifies the result.
//
// Per docs/rfcs/dae-binding-strategies.md, when an ESM model contains algebraic
// equations alongside differential ones, ApplyDAEContract factors out equations
// of the form
//
//	y ~ f(...)
//
// where `y` is a plain variable that does not appear in `f` (acyclic). Such
// equations are symbolically substituted into every other equation (and into
// observed-variable expressions) and then removed from the model. The factoring
// runs to a fixed point so that chains like
//
//	z ~ g(y); y ~ h(x); D(x) ~ F(y, z)
//
// reduce to a pure ODE in `x`.
//
// It returns a populated DAEInfo and, if any non-trivial algebraic equations
// remain after factoring, a *RuleEngineError with code E_NONTRIVIAL_DAE whose
// message lists the residual equation paths and points the author at the Julia
// binding (full DAE via ModelingToolkit.jl) and RFC §12.
//
// ApplyDAEContract does not run the RFC §11 discretization pipeline: it is
// intended to be composed with discretize() when that lands in Go, or called
// standalone by tools that need DAE factoring on an already discretized model.
// Models carrying an explicit non-ODE SystemKind ("nonlinear", "sde")
// are skipped — the DAE contract only applies to would-be ODE systems.
func ApplyDAEContract(file *ESMFile) (DAEInfo, error) {
	info := DAEInfo{
		SystemClass:      SystemKindODE,
		PerModel:         map[string]int{},
		PerModelFactored: map[string]int{},
	}
	if file == nil || len(file.Models) == 0 {
		return info, nil
	}

	names := make([]string, 0, len(file.Models))
	for name := range file.Models {
		names = append(names, name)
	}
	sort.Strings(names)

	var residualPaths []string
	for _, mname := range names {
		m := file.Models[mname]
		if !isDAETargetSystem(file, &m) {
			info.PerModel[mname] = 0
			info.PerModelFactored[mname] = 0
			continue
		}
		factored, err := factorTrivialDAE(&m)
		if err != nil {
			return info, err
		}
		info.TrivialFactoredCount += factored
		info.PerModelFactored[mname] = factored

		// esm-spec §4.3.1.1: an equation whose RHS reads the array it defines at a
		// strictly earlier position on one axis is a RECURRENCE, and the self-edge
		// `V -> V` is dropped — it is an ORDERING within one variable, not a
		// dependency between two, so it closes no cycle and needs no DAE
		// assembler. Every binding drops it (Rust `dependency_order_observed`
		// retains `n != self_name`; `classify_segment_invariant_observeds` does the
		// same), and CONFORMANCE_SPEC §5.19.5 makes admitting a legal recurrence as
		// much of a duty as rejecting an illegal one: counting it as a residual
		// algebraic equation rejected a VALID document
		// (tests/valid/recurrence_causal_self_reference.esm) with E_NONTRIVIAL_DAE.
		//
		// A self-mention that is NOT a well-founded causal self-read — a bare read,
		// a scalar cycle, a forward or same-cell index — is not dropped, and still
		// counts exactly as it did before.
		arrayShaped := arrayShapedUnknowns(&m)
		// esm-spec §4.3.1.2: a member of a well-founded recurrence GROUP is an
		// ordering along the group's axis, exactly as a single recurrence is.
		groups := recurrenceGroups(&m, file)
		residual := 0
		for i, eq := range m.Equations {
			if isDifferentialEquation(eq) {
				continue
			}
			if isWellFoundedRecurrence(eq, file, arrayShaped) {
				continue
			}
			if name, _, _, ok := recurrenceLHSTarget(eq.LHS); ok {
				member := false
				for _, g := range groups {
					if g[name] {
						if isRec, finding, _ := analyzeRecurrenceEquationIn("", eq, file, arrayShaped, g); isRec && finding == nil {
							member = true
						}
					}
				}
				if member {
					continue
				}
			}
			residual++
			residualPaths = append(residualPaths,
				fmt.Sprintf("/models/%s/equations/%d", escapeJSONPointerSegment(mname), i))
		}
		info.AlgebraicEquationCount += residual
		info.PerModel[mname] = residual
		file.Models[mname] = m
	}

	if info.AlgebraicEquationCount == 0 {
		return info, nil
	}

	info.SystemClass = SystemKindDAE
	msg := fmt.Sprintf(
		"model contains %d non-trivial algebraic equation(s) that could not be "+
			"factored symbolically (at %s). The Go binding implements trivial-DAE "+
			"support only: observed-style equations `y ~ f(...)` where y does not "+
			"appear in f are substituted and removed, but cyclic observed equations "+
			"and genuine algebraic constraints (e.g., x^2 + y^2 = 1) require a full "+
			"DAE assembler. Use the Julia binding (EarthSciAST.jl), which hands "+
			"mixed DAEs to ModelingToolkit.jl. See RFC §12 and "+
			"docs/rfcs/dae-binding-strategies.md.",
		info.AlgebraicEquationCount,
		strings.Join(residualPaths, ", "),
	)
	return info, newRuleErr(codeNontrivialDAE, msg)
}

// factorTrivialDAE runs trivial-algebraic factoring on a single model
// until fixed point. Returns the number of equations factored out.
//
// Since esm 1.0.0 an observed unknown's definition IS one of these equations
// (`variables[v].expression` is gone), so substituting into every other equation
// is the whole job — there is no second, variable-side copy of the definition
// left to keep in step.
//
// The `y` of a candidate equation `y ~ f(...)` is eliminated only when `y` does
// not occur anywhere in `f` — and "anywhere" now genuinely means anywhere,
// because Contains walks EVERY expression-bearing field (audit G1). Before that
// fix, an occurrence hidden in a sidecar field (`aggregate.expr`, an integral
// bound, …) was invisible: the guard passed, the
// defining equation was DELETED, and the surviving equations went on referencing
// an now-undefined variable — a silently corrupted model returned with err=nil
// (audit G2).
//
// Substitution errors are propagated rather than discarded. Single-pass
// substitution has no failure mode of its own, so the error is unreachable in
// practice, but swallowing it with `_ =` would have hidden exactly the class of
// corruption above, so the error path is kept real.
func factorTrivialDAE(model *Model) (int, error) {
	factored := 0
	for {
		idx := -1
		var lhsName string
		var rhsExpr Expression
		for i, eq := range model.Equations {
			if isDifferentialEquation(eq) {
				continue
			}
			name, ok := eq.LHS.(string)
			if !ok {
				continue
			}
			// `y` occurs in `f`, so `y ~ f(…)` cannot be eliminated by substitution.
			// A well-founded RECURRENCE (esm-spec §4.3.1.1) is admitted rather than
			// factored, and this guard is exactly why: its RHS names `y` on purpose,
			// so substituting the definition away and deleting it would leave every
			// surviving reference to `y` — including the `index(y, k-1)` inside the
			// substituted body itself — pointing at nothing (audit G2). It stays in
			// the model, resolved; ApplyDAEContract above is where it stops being
			// counted as a residual.
			if Contains(eq.RHS, name) {
				continue
			}
			idx = i
			lhsName = name
			rhsExpr = eq.RHS
			break
		}
		if idx < 0 {
			return factored, nil
		}
		bindings := map[string]Expression{lhsName: rhsExpr}
		for j := range model.Equations {
			if j == idx {
				continue
			}
			out, err := SubstituteInEquation(model.Equations[j], bindings)
			if err != nil {
				return factored, err
			}
			model.Equations[j] = out
		}
		model.Equations = append(model.Equations[:idx], model.Equations[idx+1:]...)
		factored++
	}
}

// isDifferentialEquation reports whether eq's LHS is the STRUCTURAL time
// derivative — a `D` whose `wrt` is the literal `t` or absent (esm-spec §4.2:
// an absent `wrt` MEANS `t`).
//
// It shares derivativeIsTemporal with classify.go rather than re-deriving the
// axis, because it used to resolve `wrt` against `domain.independent_variable`
// while the classifier compared against the literal `t`. On a document
// declaring `independent_variable: "s"` the two disagreed about the same node:
// SystemKind called the model an `ode` and ApplyDAEContract refused it with
// E_NONTRIVIAL_DAE. §4.2 is normative (CONFORMANCE_SPEC §5.42), so this layer
// moved to the literal reading (EarthSciAST#407).
func isDifferentialEquation(eq Equation) bool {
	var node ExprNode
	switch lhs := eq.LHS.(type) {
	case ExprNode:
		node = lhs
	case *ExprNode:
		if lhs == nil {
			return false
		}
		node = *lhs
	default:
		return false
	}
	return derivativeIsTemporal(node)
}

// isDAETargetSystem reports whether the DAE contract applies to model.
// Systems that are nonlinear or SDE are handed off to other solver stacks
// and are outside the DAE/ODE classification contract.
//
// The kind is the EFFECTIVE one (classify.go): the declared `system_kind` when
// the model carries one, and the esm-spec §6.3.1 derivation otherwise. Before
// 1.0.0 an undeclared model was assumed ODE, which quietly ran the factoring
// over algebraic-only (nonlinear) systems that merely omitted the field.
//
// A model with spatial derivatives is an `ode` when it has a time derivative
// (esm 2.4.0 dropped the "pde" kind), so the contract runs on it: a spatial
// `D` on an equation LHS is algebraic, and an equation like `D(u, wrt: x) ~ 0`
// survives factoring as a residual and raises E_NONTRIVIAL_DAE.
func isDAETargetSystem(_ *ESMFile, model *Model) bool {
	return EffectiveSystemKind(model) == SystemKindODE
}

// fileIndepVar returns the independent (time) variable for the document. Every
// component shares the single top-level domain; when it declares an explicit
// independent_variable that name is used, otherwise it defaults to "t".
func fileIndepVar(file *ESMFile) string {
	if file.Domain != nil && file.Domain.IndependentVariable != nil {
		return *file.Domain.IndependentVariable
	}
	return DefaultIndepVar
}
