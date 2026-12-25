package esm

import (
	"reflect"
	"strings"
)

// Substitute performs variable substitution in expressions.
// expr: the expression to substitute into
// bindings: map from variable names to replacement expressions
//
// Substitution is SINGLE-PASS (non-transitive), per the normative contract in
// CONFORMANCE_SPEC.md §2.2.3 rule 1: a binding's replacement is inserted
// verbatim and is NOT itself re-substituted. Given {x -> y, y -> x},
// substituting "x" yields "y". This is what guarantees termination for
// self-referential and mutually-referential binding sets without any cycle
// detection, and it is what makes a binding map usable as a simultaneous
// RENAME map (edit.go's renameRawExpr): {a -> b, b -> c} renames a to b, not
// to c.
//
// The error return is retained for signature stability across the package's
// substitution family; single-pass substitution over a decoded expression has
// no failure mode of its own.
func Substitute(expr Expression, bindings map[string]Expression) (Expression, error) {
	return substituteRecursiveWithContext(expr, bindings, nil, "")
}

// substituteRecursiveWithContext is the internal recursive substitution entry
// with scoped-reference support (file != nil enables dotted-name resolution).
//
// A name a node binds as a loop symbol is not substituted inside that node
// (CONFORMANCE_SPEC §2.2.3 rule 8, esm-spec §4.3 "Shadowing"): substituteRec
// tracks the binder names in scope from the root down.
func substituteRecursiveWithContext(expr Expression, bindings map[string]Expression, file *ESMFile, currentSystem string) (Expression, error) {
	return substituteRec(expr, bindings, file, currentSystem, map[string]bool{})
}

// substituteInEquationWithContext substitutes in both sides of eq. The loop
// symbols of a `faq` on the left-hand side are bound on the right-hand side too
// (leftHandLoopSymbols).
func substituteInEquationWithContext(eq Equation, bindings map[string]Expression, file *ESMFile, currentSystem string) (Equation, error) {
	lhs, err := substituteRecursiveWithContext(eq.LHS, bindings, file, currentSystem)
	if err != nil {
		return Equation{}, err
	}
	rhs, err := substituteRec(eq.RHS, bindings, file, currentSystem, leftHandLoopSymbols(eq.LHS))
	if err != nil {
		return Equation{}, err
	}
	return Equation{LHS: lhs, RHS: rhs, Comment: eq.Comment}, nil
}

// substituteRec recursively substitutes bindings into expr. The recursion is
// over the AST STRUCTURE only — it descends into an operator node's children,
// never into a replacement it just inserted (see Substitute).
func substituteRec(expr Expression, bindings map[string]Expression, file *ESMFile, currentSystem string, bound map[string]bool) (Expression, error) {
	switch e := expr.(type) {
	case string:
		if bound[e] {
			return e, nil
		}
		// Variable reference — resolve to a binding (direct name, else a
		// scoped dotted name) and insert the replacement verbatim.
		_, replacement, ok := lookupBinding(e, bindings, file, currentSystem)
		if !ok {
			return e, nil
		}
		return replacement, nil

	case ExprNode:
		return substituteNode(e, bindings, file, currentSystem, bound)

	case *ExprNode:
		if e == nil {
			return nil, nil
		}
		return substituteNode(*e, bindings, file, currentSystem, bound)
	case map[string]any:
		// Decoding an event can leave nested expressions as raw JSON maps.
		if node, ok := asExprNode(e); ok {
			return substituteNode(node, bindings, file, currentSystem, bound)
		}
		return e, nil

	case float64, int, int32, int64, float32:
		// Numeric literals - no substitution needed
		return e, nil

	default:
		// Handle interface{} that might contain other types
		if e == nil {
			return nil, nil
		}
		// Try to handle the case where expr is wrapped in a pointer.
		v := reflect.ValueOf(e)
		if v.Kind() == reflect.Pointer && !v.IsNil() {
			return substituteRec(v.Elem().Interface(), bindings, file, currentSystem, bound)
		}
		// For unknown types, return as-is
		return e, nil
	}
}

// lookupBinding resolves a variable name to the binding key and replacement it
// substitutes to: the direct binding first, then (when file != nil and the name
// is dotted) the scoped-reference resolution. Returns ok=false when no binding
// applies. The returned key is what cycle tracking is keyed on.
func lookupBinding(name string, bindings map[string]Expression, file *ESMFile, currentSystem string) (key string, replacement Expression, ok bool) {
	if r, exists := bindings[name]; exists {
		return name, r, true
	}
	if file != nil && strings.Contains(name, ".") {
		if resolved, found := resolveScopedReference(name, file, currentSystem); found {
			if r, exists := bindings[resolved]; exists {
				return resolved, r, true
			}
		}
	}
	return "", nil, false
}

// substituteNode substitutes into an operator node's children (via the shared
// field-preserving walker, so every field survives) and then resolves the
// variable-name slots a node carries OUTSIDE `args`: the `wrt` of a derivative,
// and the `dim` axis name of ANY node that carries one.
//
// The `dim` slot is resolved STRUCTURALLY — by the field, not the op name
// (esm-spec §4.9.1) — because `dim` is an ordinary axis-naming scalar with no
// privileged op semantics: `bc`, `integral` and any open-tier user op may
// carry it.
func substituteNode(node ExprNode, bindings map[string]Expression, file *ESMFile, currentSystem string, bound map[string]bool) (Expression, error) {
	bound = expressionBoundNames(node, bound)
	out, err := mapExprChildren(node, func(child Expression) (Expression, error) {
		return substituteRec(child, bindings, file, currentSystem, bound)
	})
	if err != nil {
		return out, err
	}
	if out.Op == OpDerivative && (out.Wrt == nil || !bound[*out.Wrt]) {
		out.Wrt = substituteScalarField(out.Wrt, bindings, file, currentSystem)
	}
	if out.Dim != nil && !bound[*out.Dim] {
		out.Dim = substituteScalarField(out.Dim, bindings, file, currentSystem)
	}
	return out, nil
}

// substituteScalarField resolves a substitution for a *string variable-name
// slot (a `wrt`/`dim` name a node carries outside `args`). A binding is
// applied only when the replacement is itself a bare name (string); a
// non-string replacement, or no binding, leaves the slot unchanged. It performs
// no recursion (a name has no children).
func substituteScalarField(field *string, bindings map[string]Expression, file *ESMFile, currentSystem string) *string {
	if field == nil {
		return nil
	}
	if _, replacement, ok := lookupBinding(*field, bindings, file, currentSystem); ok {
		if s, ok := replacement.(string); ok {
			return &s
		}
	}
	return field
}

// SubstituteInEquation substitutes variables in both LHS and RHS of an equation.
// The equation's `_comment` annotation rides along: substitution rewrites the
// expressions, it does not make the author's note about this equation stale.
func SubstituteInEquation(eq Equation, bindings map[string]Expression) (Equation, error) {
	return substituteInEquationWithContext(eq, bindings, nil, "")
}

// SubstituteInAffectEquation substitutes variables in an affect equation.
// Note: LHS is a variable name (string) so it's not substituted, only RHS.
func SubstituteInAffectEquation(affect AffectEquation, bindings map[string]Expression) (AffectEquation, error) {
	rhs, err := substituteRecursiveWithContext(affect.RHS, bindings, nil, "")
	if err != nil {
		return AffectEquation{}, err
	}
	return AffectEquation{LHS: affect.LHS, RHS: rhs}, nil
}

// SubstituteInModel performs substitution across an entire model. It is the
// scope-free case of SubstituteInModelWithContext (file=nil disables dotted-name
// resolution), so it delegates rather than duplicating the traversal.
func SubstituteInModel(model Model, bindings map[string]Expression) (Model, error) {
	return SubstituteInModelWithContext(model, bindings, nil, "")
}

// SubstituteInReactionSystem performs substitution across an entire reaction
// system. Scope-free delegation to SubstituteInReactionSystemWithContext.
func SubstituteInReactionSystem(system ReactionSystem, bindings map[string]Expression) (ReactionSystem, error) {
	return SubstituteInReactionSystemWithContext(system, bindings, nil, "")
}

// SubstituteInFile performs substitution across an entire ESM file.
func SubstituteInFile(file ESMFile, bindings map[string]Expression) (ESMFile, error) {
	newFile := file // Copy the struct

	newModels := make(map[string]Model)
	for name, model := range file.Models {
		out, err := SubstituteInModel(model, bindings)
		if err != nil {
			return ESMFile{}, err
		}
		newModels[name] = out
	}
	newFile.Models = newModels

	newReactionSystems := make(map[string]ReactionSystem)
	for name, system := range file.ReactionSystems {
		out, err := SubstituteInReactionSystem(system, bindings)
		if err != nil {
			return ESMFile{}, err
		}
		newReactionSystems[name] = out
	}
	newFile.ReactionSystems = newReactionSystems

	return newFile, nil
}

// PartialSubstitute performs substitution but preserves the original structure
// when possible. This is useful when you want to substitute some variables but
// keep others as symbolic references.
func PartialSubstitute(expr Expression, bindings map[string]Expression, keepSymbolic []string) (Expression, error) {
	// Create a filtered bindings map that excludes variables we want to keep symbolic
	filteredBindings := make(map[string]Expression)
	for k, v := range bindings {
		shouldKeep := false
		for _, keep := range keepSymbolic {
			if k == keep {
				shouldKeep = true
				break
			}
		}
		if !shouldKeep {
			filteredBindings[k] = v
		}
	}

	return substituteRecursiveWithContext(expr, filteredBindings, nil, "")
}

// SubstituteWithContext performs variable substitution in a SCOPE CONTEXT: the
// (file, currentSystem) pair against which a dotted binding key like
// "OtherModel.x" is resolved. Canonical `substitute_with_context`
// (API_SPEC.md §8 item 9) — the family was spelled `*WithScoped` here and
// `*_with_context` in Rust, which names the same context a `ScopedContext`.
//
// Passing a nil file and an empty currentSystem disables dotted-name
// resolution and makes this exactly Substitute.
func SubstituteWithContext(expr Expression, bindings map[string]Expression, file *ESMFile, currentSystem string) (Expression, error) {
	return substituteRecursiveWithContext(expr, bindings, file, currentSystem)
}

// SubstituteInModelWithContext performs substitution across an entire model with
// scoped reference support.
func SubstituteInModelWithContext(model Model, bindings map[string]Expression, file *ESMFile, modelName string) (Model, error) {
	newModel := model // Copy the struct

	// sub applies substitution and latches the first error, so the traversal
	// below reads like a straight-line rewrite; the latched error is returned
	// once at the end.
	var firstErr error
	sub := func(e Expression) Expression {
		if firstErr != nil {
			return e
		}
		out, err := substituteRecursiveWithContext(e, bindings, file, modelName)
		if err != nil {
			firstErr = err
			return e
		}
		return out
	}

	// Substitute in equations
	newEquations := make([]Equation, len(model.Equations))
	for i, eq := range model.Equations {
		out, err := substituteInEquationWithContext(eq, bindings, file, modelName)
		if err != nil && firstErr == nil {
			firstErr = err
		}
		newEquations[i] = out
	}
	newModel.Equations = newEquations

	// Substitute in every Expression position a variable carries. From esm 1.0.0
	// those are the parameter `update` rules (`when`, `expression`,
	// `from.unit_conversion`); an observed unknown's defining expression is an
	// ordinary equation and was already rewritten above.
	newVariables := make(map[string]ModelVariable)
	for name, variable := range model.Variables {
		newVar := variable
		for _, site := range VariableExprSites(&newVar) {
			site.Set(sub(site.Expr))
		}
		newVariables[name] = newVar
	}
	newModel.Variables = newVariables

	// Substitute in discrete events
	newDiscreteEvents := make([]DiscreteEvent, len(model.DiscreteEvents))
	for i, event := range model.DiscreteEvents {
		newEvent := event
		if event.Trigger.Type == "condition" && event.Trigger.Expression != nil {
			newEvent.Trigger.Expression = sub(event.Trigger.Expression)
		}
		newAffects := make([]AffectEquation, len(event.Affects))
		for j, affect := range event.Affects {
			newAffects[j] = AffectEquation{LHS: affect.LHS, RHS: sub(affect.RHS)}
		}
		newEvent.Affects = newAffects
		newDiscreteEvents[i] = newEvent
	}
	newModel.DiscreteEvents = newDiscreteEvents

	// Substitute in continuous events
	newContinuousEvents := make([]ContinuousEvent, len(model.ContinuousEvents))
	for i, event := range model.ContinuousEvents {
		newEvent := event
		newConditions := make([]Expression, len(event.Conditions))
		for j, condition := range event.Conditions {
			newConditions[j] = sub(condition)
		}
		newEvent.Conditions = newConditions
		newAffects := make([]AffectEquation, len(event.Affects))
		for j, affect := range event.Affects {
			newAffects[j] = AffectEquation{LHS: affect.LHS, RHS: sub(affect.RHS)}
		}
		newEvent.Affects = newAffects
		newAffectNeg := make([]AffectEquation, len(event.AffectNeg))
		for j, affect := range event.AffectNeg {
			newAffectNeg[j] = AffectEquation{LHS: affect.LHS, RHS: sub(affect.RHS)}
		}
		newEvent.AffectNeg = newAffectNeg
		newContinuousEvents[i] = newEvent
	}
	newModel.ContinuousEvents = newContinuousEvents

	if firstErr != nil {
		return Model{}, firstErr
	}
	return newModel, nil
}

// SubstituteInReactionSystemWithContext performs substitution across an entire
// reaction system with scoped reference support.
func SubstituteInReactionSystemWithContext(system ReactionSystem, bindings map[string]Expression, file *ESMFile, systemName string) (ReactionSystem, error) {
	newSystem := system // Copy the struct

	var firstErr error
	sub := func(e Expression) Expression {
		if firstErr != nil {
			return e
		}
		out, err := substituteRecursiveWithContext(e, bindings, file, systemName)
		if err != nil {
			firstErr = err
			return e
		}
		return out
	}

	// Substitute in reactions
	newReactions := make([]Reaction, len(system.Reactions))
	for i, reaction := range system.Reactions {
		newReaction := reaction
		newReaction.Rate = sub(reaction.Rate)
		newReactions[i] = newReaction
	}
	newSystem.Reactions = newReactions

	// Substitute in constraint equations
	newConstraintEquations := make([]Equation, len(system.ConstraintEquations))
	for i, eq := range system.ConstraintEquations {
		out, err := substituteInEquationWithContext(eq, bindings, file, systemName)
		if err != nil && firstErr == nil {
			firstErr = err
		}
		newConstraintEquations[i] = out
	}
	newSystem.ConstraintEquations = newConstraintEquations

	// Substitute in discrete events (same as in model)
	newDiscreteEvents := make([]DiscreteEvent, len(system.DiscreteEvents))
	for i, event := range system.DiscreteEvents {
		newEvent := event
		if event.Trigger.Type == "condition" && event.Trigger.Expression != nil {
			newEvent.Trigger.Expression = sub(event.Trigger.Expression)
		}
		newAffects := make([]AffectEquation, len(event.Affects))
		for j, affect := range event.Affects {
			newAffects[j] = AffectEquation{LHS: affect.LHS, RHS: sub(affect.RHS)}
		}
		newEvent.Affects = newAffects
		newDiscreteEvents[i] = newEvent
	}
	newSystem.DiscreteEvents = newDiscreteEvents

	// Substitute in continuous events (same as in model)
	newContinuousEvents := make([]ContinuousEvent, len(system.ContinuousEvents))
	for i, event := range system.ContinuousEvents {
		newEvent := event
		newConditions := make([]Expression, len(event.Conditions))
		for j, condition := range event.Conditions {
			newConditions[j] = sub(condition)
		}
		newEvent.Conditions = newConditions
		newAffects := make([]AffectEquation, len(event.Affects))
		for j, affect := range event.Affects {
			newAffects[j] = AffectEquation{LHS: affect.LHS, RHS: sub(affect.RHS)}
		}
		newEvent.Affects = newAffects
		newAffectNeg := make([]AffectEquation, len(event.AffectNeg))
		for j, affect := range event.AffectNeg {
			newAffectNeg[j] = AffectEquation{LHS: affect.LHS, RHS: sub(affect.RHS)}
		}
		newEvent.AffectNeg = newAffectNeg
		newContinuousEvents[i] = newEvent
	}
	newSystem.ContinuousEvents = newContinuousEvents

	if firstErr != nil {
		return ReactionSystem{}, firstErr
	}
	return newSystem, nil
}

// SubstituteInFileWithContext performs substitution across an entire ESM file
// with scoped reference support.
func SubstituteInFileWithContext(file ESMFile, bindings map[string]Expression) (ESMFile, error) {
	newFile := file // Copy the struct

	newModels := make(map[string]Model)
	for name, model := range file.Models {
		out, err := SubstituteInModelWithContext(model, bindings, &file, name)
		if err != nil {
			return ESMFile{}, err
		}
		newModels[name] = out
	}
	newFile.Models = newModels

	newReactionSystems := make(map[string]ReactionSystem)
	for name, system := range file.ReactionSystems {
		out, err := SubstituteInReactionSystemWithContext(system, bindings, &file, name)
		if err != nil {
			return ESMFile{}, err
		}
		newReactionSystems[name] = out
	}
	newFile.ReactionSystems = newReactionSystems

	return newFile, nil
}
