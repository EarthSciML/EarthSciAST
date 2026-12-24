package esm

import (
	"bytes"
	"encoding/json"
	"fmt"
	"slices"
	"strconv"
	"strings"
)

// variable_bounds.go implements esm-spec §6.3.2 "Bounds (`lb`, `ub`)": the
// wire type, the esm 2.1.0 version gate, the four structural rules, and the
// helpers flatten uses to carry a bound through the renaming of
// esm-libraries-spec §4.7.5.

// VariableBound is one bound of a model variable (esm-spec §6.3.2): a number
// in the variable's declared `units`, a reference to another variable, written
// and resolved as a variable reference in the model's expressions, or an
// expression node whose free references are read the same way (Q-151).
// Exactly one of Number, Ref and Expr is set.
//
// Number holds an int64 or a float64, decoded by the int/float rule every
// numeric literal follows (normalizeJSONNumber): a token with '.', 'e' or 'E'
// is a float64, any other an int64 (a float64 only beyond the int64 range).
// So a bound stays the number written (esm-spec §6.3.2, "Round-trip"): an
// integer keeps every digit, and a float is emitted as a float — `1.0` stays
// `1.0` rather than collapsing to `1` as the document form does elsewhere. A
// reference is emitted as the string written, and an expression as the
// expression written (the round-trip of esm-spec §4.1).
type VariableBound struct {
	Number any
	Ref    *string
	// Expr is an expression-form bound: an operator node, as UnmarshalExpression
	// decodes one. A JSON string is always Ref and a JSON number always Number.
	Expr Expression
}

// MarshalJSON writes the bound as a JSON number, a JSON string or an
// expression object.
func (b VariableBound) MarshalJSON() ([]byte, error) {
	if b.Ref != nil {
		return json.Marshal(*b.Ref)
	}
	if b.Expr != nil {
		tree, err := canonicalizeForJSON(b.Expr)
		if err != nil {
			return nil, err
		}
		return json.Marshal(tree)
	}
	switch n := b.Number.(type) {
	case int64:
		return []byte(strconv.FormatInt(n, 10)), nil
	case float64:
		s, err := formatCanonicalFloatShared(n)
		if err != nil {
			return nil, err
		}
		return []byte(s), nil
	case nil:
		return nil, fmt.Errorf("variable bound holds no number, reference or expression")
	}
	return nil, fmt.Errorf("variable bound number must be an int64 or a float64, got %T", b.Number)
}

// numberValue is a number bound's value as a float64, for ordering; ok is
// false for a reference or an absent bound.
func (b *VariableBound) numberValue() (v float64, ok bool) {
	if b == nil {
		return 0, false
	}
	switch n := b.Number.(type) {
	case int64:
		return float64(n), true
	case float64:
		return n, true
	}
	return 0, false
}

// UnmarshalJSON reads a bound that is a JSON number, a JSON string or an
// expression object. Whether the names in it resolve is the validator's
// question, not the decoder's.
func (b *VariableBound) UnmarshalJSON(data []byte) error {
	data = bytes.TrimSpace(data)
	if len(data) > 0 && data[0] == '{' {
		expr, err := UnmarshalExpression(data)
		if err != nil {
			return fmt.Errorf("a variable bound expression: %w", err)
		}
		*b = VariableBound{Expr: expr}
		return nil
	}
	if len(data) > 0 && data[0] == '"' {
		var s string
		if err := json.Unmarshal(data, &s); err != nil {
			return err
		}
		*b = VariableBound{Ref: &s}
		return nil
	}
	var num json.Number
	if err := json.Unmarshal(data, &num); err != nil {
		return fmt.Errorf("a variable bound must be a number, a variable reference or an expression: %w", err)
	}
	*b = VariableBound{Number: normalizeJSONNumber(num)}
	return nil
}

// boundExpression is the bound as an Expression — a number, a variable-name
// string or the expression itself — so flatten pushes every reference in it
// through the same renaming as the names in the component's equations. Nil for
// an absent bound.
func boundExpression(b *VariableBound) Expression {
	switch {
	case b == nil:
		return nil
	case b.Ref != nil:
		return *b.Ref
	case b.Expr != nil:
		return b.Expr
	case b.Number != nil:
		return b.Number
	}
	return nil
}

// boundReferences are the variable references a bound reads: the one name of
// the reference form, the free references of the expression form (loop
// symbols its `faq` or `index` nodes bind excluded) in sorted order, and none
// for a number or an absent bound.
func boundReferences(b *VariableBound) []string {
	switch {
	case b == nil:
		return nil
	case b.Ref != nil:
		return []string{*b.Ref}
	case b.Expr != nil:
		refs := map[string]bool{}
		collectUnboundReferences(b.Expr, nil, refs)
		return sortedKeysOfSet(refs)
	}
	return nil
}

// collectUnboundReferences reads the same expression fields as FreeVariables,
// with each node's binders in scope only under that node.
func collectUnboundReferences(expr Expression, bound map[string]int, refs map[string]bool) {
	switch v := expr.(type) {
	case string:
		if bound[v] == 0 {
			refs[v] = true
		}
		return
	case []any:
		for _, child := range v {
			collectUnboundReferences(child, bound, refs)
		}
		return
	}
	node, ok := asExprNode(expr)
	if !ok {
		return
	}
	binders := boundIndexSymbols(node)
	if bound == nil && len(binders) > 0 {
		bound = map[string]int{}
	}
	for _, name := range binders {
		bound[name]++
	}
	_, _ = mapExprChildren(node, func(child Expression) (Expression, error) {
		collectUnboundReferences(child, bound, refs)
		return child, nil
	})
	for _, name := range []*string{node.Wrt, node.Dim} {
		if name != nil && bound[*name] == 0 {
			refs[*name] = true
		}
	}
	for _, name := range binders {
		bound[name]--
	}
}

// boundRole is how a diagnostic says where a bound's reference sits: it is
// the bound ("as the ub"), or one name inside an expression bound ("in the ub").
func boundRole(b *VariableBound) string {
	if b.Expr != nil {
		return "in"
	}
	return "as"
}

// boundNames are the two bound fields, in the order they are checked and
// reported.
var boundNames = [2]string{"lb", "ub"}

// bounds returns the variable's lb and ub, in boundNames order.
func (mv ModelVariable) bounds() [2]*VariableBound { return [2]*VariableBound{mv.LB, mv.UB} }

// isAnyBound accepts every `lb` / `ub` value: the field itself arrives at esm
// 2.1.0.
func isAnyBound(any) bool { return true }

// isExpressionBound accepts a bound in the expression form, a JSON object,
// which arrives at esm 2.7.0. A number or a single name needs only 2.1.0.
func isExpressionBound(v any) bool {
	_, ok := v.(map[string]any)
	return ok
}

// rejectVariableBoundsByVersion refuses a bound a file's declared esm does not
// admit with `variable_bounds_version_too_old` (esm-spec §6.3.2 "Version
// gate"), naming the first such field in document order: any `lb` / `ub` below
// 2.1.0, and one in the expression form below 2.7.0. It reads the raw view
// before schema validation, so the author sees the version hint rather than an
// unknown-property or wrong-type error. text is the JSON view was decoded from;
// only a refusal reads it, for the key order the view does not keep.
func rejectVariableBoundsByVersion(view map[string]any, text string) error {
	if view == nil {
		return nil
	}
	esmRaw, _ := view["esm"].(string)
	switch {
	case esmVersionBelow(view, 2, 1):
		if anyRawBound(view["models"], isAnyBound) {
			return newETErr(
				CodeVariableBoundsVersionTooOld,
				fmt.Sprintf("variable bounds `lb` / `ub` require esm >= 2.1.0; file declares %s (offending path: %s)",
					esmRaw, firstRawBoundPointer(view, text, isAnyBound)),
			)
		}
	case esmVersionBelow(view, 2, 7):
		if anyRawBound(view["models"], isExpressionBound) {
			return newETErr(
				CodeVariableBoundsVersionTooOld,
				fmt.Sprintf("a variable bound in the expression form arrives at esm 2.7.0; file declares %s (offending path: %s). A number or a single variable name needs only 2.1.0.",
					esmRaw, firstRawBoundPointer(view, text, isExpressionBound)),
			)
		}
	}
	return nil
}

// anyRawBound reports whether a variable of any of the raw models, or of their
// subsystems at any depth, has an `lb` / `ub` whose value accept admits. It
// visits the maps directly, so a document that passes the gate costs no sort.
func anyRawBound(models any, accept func(any) bool) bool {
	named, _ := models.(map[string]any)
	for _, raw := range named {
		model, _ := raw.(map[string]any)
		vars, _ := model["variables"].(map[string]any)
		for _, rawDecl := range vars {
			decl, _ := rawDecl.(map[string]any)
			for _, field := range boundNames {
				if v, has := decl[field]; has && accept(v) {
					return true
				}
			}
		}
		if anyRawBound(model["subsystems"], accept) {
			return true
		}
	}
	return false
}

// firstRawBoundPointer returns the pointer of the first `lb` / `ub` whose value
// accept admits, or "" when there is none: models and variables in the order
// text declares them, a model's own variables before its subsystems', a
// variable's lb before its ub.
func firstRawBoundPointer(view map[string]any, text string, accept func(any) bool) string {
	orders := extractTemplateOrders(text)
	// at is the pointer as reported; key is the same path as orders spells it,
	// with its names unescaped.
	var walk func(models any, at, key string) string
	walk = func(models any, at, key string) string {
		named, _ := models.(map[string]any)
		for _, name := range orderedKeysOf(named, orders[key]) {
			model, _ := named[name].(map[string]any)
			modelAt, modelKey := at+"/"+escapeJSONPointerSegment(name), key+"/"+name
			vars, _ := model["variables"].(map[string]any)
			for _, varName := range orderedKeysOf(vars, orders[modelKey+"/variables"]) {
				decl, _ := vars[varName].(map[string]any)
				for _, field := range boundNames {
					if v, has := decl[field]; has && accept(v) {
						return modelAt + "/variables/" + escapeJSONPointerSegment(varName) + "/" + field
					}
				}
			}
			if hit := walk(model["subsystems"], modelAt+"/subsystems", modelKey+"/subsystems"); hit != "" {
				return hit
			}
		}
		return ""
	}
	return walk(view["models"], "/models", "/models")
}

// raiseVariableBoundsEsmFloor raises a document's declared `esm` to the
// version its bounds need (esm-spec §4.7 "Save-time version floors"): 2.7.0
// when a model variable at any depth carries a bound in the expression form,
// else 2.1.0 when one carries any `lb` / `ub`. A document comes to carry bounds
// without spelling them when a newer leaf is mounted into an older root: the
// root's authored bytes pass the gate, but the assembled document, emitted at
// the root's version, would be refused by rejectVariableBoundsByVersion when
// read back. Like the `faq` floor it only ever raises.
//
// The declared version is read first, without decoding the rest: a document
// at 2.7.0 or later needs no scan.
func raiseVariableBoundsEsmFloor(jsonStr string) string {
	declared, below := declaredEsmBelow(jsonStr, 2, 7)
	if !below {
		return jsonStr
	}
	view, err := decodeJSONView([]byte(jsonStr))
	if err != nil {
		return jsonStr
	}
	if anyRawBound(view["models"], isExpressionBound) {
		return raiseEsmFloorTo(jsonStr, declared, "2.7.0")
	}
	if _, belowV21 := declaredEsmBelow(jsonStr, 2, 1); belowV21 && anyRawBound(view["models"], isAnyBound) {
		return raiseEsmFloorTo(jsonStr, declared, "2.1.0")
	}
	return jsonStr
}

// validateVariableBounds applies the four §6.3.2 rules to every variable of
// every model and inline subsystem. A reference is resolved by the
// scopedNameIndex the §4.9.6 / §4.9.7 cycle checks use, which reads it in the
// scope of the component declaring the bounded variable by the first-segment
// rule of §4.6. An expression bound (Q-151) is checked reference by reference,
// in sorted order. A reference that does not resolve is reported once, and the
// shape and circularity rules are not applied to it.
func (s *structuralScan) validateVariableBounds(resolutionOnly bool) {
	if s.file == nil {
		return
	}
	ix := s.scopedNameIndex()
	// Names an expression bound may read that are not variables: the
	// independent variable, the coordinates and the index-set names, the same
	// credit the reference-integrity walk gives an equation.
	implicit := map[string]bool{}
	s.creditIndexSetNames(implicit)
	s.creditIndependentVariable(implicit)
	s.creditCoordinateNames(implicit)
	var observedReads map[string]map[string]bool
	var walk func(prefix, basePath string, model *Model)
	walk = func(prefix, basePath string, model *Model) {
		for _, varName := range sortedKeys(model.Variables) {
			v := model.Variables[varName]
			varPath := fmt.Sprintf("%s/variables/%s", basePath, escapeJSONPointerSegment(varName))
			self := prefix + "." + varName
			for i, b := range v.bounds() {
				which := boundNames[i]
				fieldPath := varPath + "/" + which
				for _, ref := range boundReferences(b) {
					full := ix.resolve(prefix, ref)
					if !ix.declared[full] {
						if b.Expr != nil && implicit[ref] {
							continue
						}
						s.addErr(StructuralError{
							Path:    fieldPath,
							Code:    ErrorUndefinedVariable,
							Message: fmt.Sprintf("Variable %q referenced %s the %s of '%s' but not declared", full, boundRole(b), which, self),
							Details: map[string]any{"variable": ref, "bound": which},
						})
						continue
					}
					if resolutionOnly {
						continue
					}
					details := map[string]any{"variable": varName, "bound": which, "reference": ref}
					if shape, found := declaredShapeOf(s.file, full); found && len(shape) > 0 && !slices.Equal(shape, v.Dims()) {
						s.addErr(StructuralError{
							Path: fieldPath,
							Code: CodeVariableBoundShapeMismatch,
							Message: fmt.Sprintf("The %s of '%s' references '%s', shaped %s; a bound must be scalar or the bounded variable's shape %s",
								which, self, full, boundShapeString(shape), boundShapeString(v.Dims())),
							Details: details,
						})
					}
					if full == self {
						s.addErr(StructuralError{
							Path:    fieldPath,
							Code:    CodeVariableBoundCircular,
							Message: fmt.Sprintf("The %s of '%s' refers to '%s' itself", which, self, full),
							Details: details,
						})
						continue
					}
					if observedReads == nil {
						observedReads, _ = documentObservedReads(s.file, ix)
					}
					if chain := observedDependencyChain(observedReads, full, self); chain != nil {
						s.addErr(StructuralError{
							Path: fieldPath,
							Code: CodeVariableBoundCircular,
							Message: fmt.Sprintf("The %s of '%s' refers to '%s', whose definition depends on '%s' (%s)",
								which, self, full, self, strings.Join(chain, " -> ")),
							Details: details,
						})
					}
				}
			}
			if resolutionOnly {
				continue
			}
			lo, okLo := v.LB.numberValue()
			hi, okHi := v.UB.numberValue()
			if okLo && okHi && lo > hi {
				s.addErr(StructuralError{
					Path:    varPath,
					Code:    CodeVariableBoundsInverted,
					Message: fmt.Sprintf("'%s' has lb %v greater than ub %v", self, v.LB.Number, v.UB.Number),
					Details: map[string]any{"variable": varName, "lb": v.LB.Number, "ub": v.UB.Number},
				})
			}
		}
		for _, subName := range sortedKeys(model.Subsystems) {
			raw := model.Subsystems[subName]
			if _, _, isRef := extractRefWithBindings(raw); isRef {
				continue
			}
			if m, ok := raw.(map[string]any); ok {
				if _, isRS := m["reactions"]; isRS {
					continue
				}
			}
			if sub, ok := decodeSubsystemAs[Model](raw); ok {
				walk(prefix+"."+subName, basePath+"/subsystems/"+escapeJSONPointerSegment(subName), &sub)
			}
		}
	}
	for _, name := range sortedKeys(s.file.Models) {
		model := s.file.Models[name]
		walk(name, "/models/"+escapeJSONPointerSegment(name), &model)
	}
}

// observedDependencyChain follows observed definitions from the scoped name
// from, depth-first in sorted order, and returns the first path that reaches
// target (`[a b x]` for a bound `a` reading `b` reading `x`), or nil when none
// does. reads is documentObservedReads: only an observed has an entry, so the
// walk stops at an ODE state, a parameter, an algebraic unknown and a species.
func observedDependencyChain(reads map[string]map[string]bool, from, target string) []string {
	visited := map[string]bool{}
	var dfs func(node string, path []string) []string
	dfs = func(node string, path []string) []string {
		path = append(path, node)
		if node == target {
			return path
		}
		if visited[node] {
			return nil
		}
		visited[node] = true
		for _, next := range sortedKeysOfSet(reads[node]) {
			if found := dfs(next, path); found != nil {
				return found
			}
		}
		return nil
	}
	return dfs(from, nil)
}

// boundShapeString renders a declared shape for a bound diagnostic:
// `[salt]`, or `(scalar)` for none.
func boundShapeString(shape []string) string {
	if len(shape) == 0 {
		return "(scalar)"
	}
	return "[" + strings.Join(shape, ", ") + "]"
}

// namespaceBound is a flattened variable's bound: a number unchanged, and a
// reference namespaced exactly like a name in the component's equations
// (esm-libraries-spec §4.7.5).
func namespaceBound(b *VariableBound, prefix string, leaveAlone, subsystemKeys, locals map[string]bool) Expression {
	e := boundExpression(b)
	if e == nil {
		return nil
	}
	return namespaceExprTree(e, prefix, leaveAlone, subsystemKeys, locals)
}

// rewriteBounds applies rewrite to the bounds of every variable in every
// table of the given components, so a coupling's renaming reaches a
// reference held on a variable exactly as it reaches the equations.
func rewriteBounds(components map[string]*componentSystem, rewrite func(Expression) Expression) {
	for _, comp := range components {
		for _, table := range []*varTable{comp.stateVars, comp.parameters, comp.observed} {
			for _, name := range table.keys {
				v := table.m[name]
				if v.LB == nil && v.UB == nil {
					continue
				}
				if v.LB != nil {
					v.LB = rewrite(v.LB)
				}
				if v.UB != nil {
					v.UB = rewrite(v.UB)
				}
				table.m[name] = v
			}
		}
	}
}
