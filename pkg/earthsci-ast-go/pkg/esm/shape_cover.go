package esm

import (
	"encoding/binary"
	"fmt"
	"maps"
	"slices"
	"strings"
)

// shape_cover.go decides whether what defines an arrayed unknown covers its
// declared shape (esm-spec §6.3 `shape`, §4.3.1, §11.4.3), and whether an
// `output_idx` names each of its symbols once (§4.3.1).
//
// flatten_balance.go reads the left-hand sides of the equations writing an
// unknown and counts a whole-variable one (`u`, `D(u)`) as covering everything.
// This file reads the right-hand side of such an equation: an array it builds
// has extents of its own, and they must be the declared ones. Called at flatten
// and by Validate. It also puts an initial condition's aggregations on the axes
// their index sets name (placeInFrame). Mirrors Rust's `shape_cover`.

// coverTarget is what a right-hand side gives values to.
type coverTarget int

const (
	// coverWhole: every element of the unknown (a definition, or `D(u)`).
	coverWhole coverTarget = iota
	// coverInitial: the elements an initial condition sets, which may be some
	// of them (esm-spec §11.4.3).
	coverInitial
)

// axisSpan is the inclusive positions an array covers on one axis. known is
// false for a range without a known extent; repeats marks a singleton output
// index (`1`), which repeats along its axis.
type axisSpan struct {
	lo, hi         int64
	known, repeats bool
}

// shapeMismatch is an array whose extents are not the declared ones.
type shapeMismatch struct {
	declared []int64
	covered  [][2]int64
}

// message is the refusal's text for the unknown shown as name over shape.
func (m *shapeMismatch) message(name string, shape []string, target coverTarget) string {
	what := "the right-hand side defining it"
	rule := "a right-hand side covers its declared shape exactly (esm-spec §6.3)"
	if target == coverInitial {
		what = "its initial condition"
		rule = "an initial condition sets elements of its declared shape only (esm-spec §11.4.3)"
	}
	declared := make([]string, len(m.declared))
	for i, n := range m.declared {
		declared[i] = fmt.Sprint(n)
	}
	covered := make([]string, len(m.covered))
	for i, span := range m.covered {
		covered[i] = fmt.Sprintf("%d:%d", span[0], span[1])
	}
	return fmt.Sprintf("'%s' declares shape [%s] with extents [%s], but %s covers [%s]; %s",
		name, strings.Join(shape, ", "), strings.Join(declared, ", "), what, strings.Join(covered, ", "), rule)
}

// details is the refusal's payload.
func (m *shapeMismatch) details(name string, shape []string) map[string]any {
	return map[string]any{
		"variable":         name,
		"result_shape":     shape,
		"declared_extents": m.declared,
		"covered":          m.covered,
	}
}

func isSingletonIndex(sym any) bool {
	if _, isName := sym.(string); isName {
		return false
	}
	n, ok := integerLiteral(sym)
	return ok && n == 1
}

// producerIndexSets returns the index sets a `faq`'s output indices range over;
// ok is false when one ranges over something else (an inline interval, a
// singleton).
func producerIndexSets(node ExprNode) (sets []string, ok bool) {
	for _, raw := range node.OutputIdx {
		sym, _ := raw.(string)
		spec, _ := node.Ranges[sym].(map[string]any)
		from, isSet := spec["from"].(string)
		if !isSet {
			return nil, false
		}
		sets = append(sets, from)
	}
	return sets, len(sets) > 0
}

// producerSpans returns the spans of an aggregation placed by position; ok is
// false for one that is not.
func producerSpans(node ExprNode, shape []string, extents map[string]int64, cells bool) (spans []axisSpan, ok bool) {
	// A value-invention node's extent is the count of the values it finds.
	if node.Distinct != nil && *node.Distinct {
		return nil, false
	}
	if body, isNode := asExprNode(node.Expr); isNode && body.Op == "distinct" {
		return nil, false
	}
	if _, repeated := firstRepeatedIndex(node.OutputIdx); repeated || len(node.OutputIdx) == 0 {
		return nil, false
	}
	if sets, named := producerIndexSets(node); named && !hasRepeatedName(sets) {
		foreign := slices.ContainsFunc(sets, func(s string) bool { return !slices.Contains(shape, s) })
		if !foreign || !hasRepeatedName(shape) {
			return nil, false // placed by name, where an index set the shape lacks is refused
		}
	}
	for _, raw := range node.OutputIdx {
		if isSingletonIndex(raw) {
			spans = append(spans, axisSpan{lo: 1, hi: 1, known: true, repeats: true})
			continue
		}
		sym, _ := raw.(string)
		span, known := outputSpan(node.Ranges[sym], extents, cells)
		spans = append(spans, axisSpan{lo: span[0], hi: span[1], known: known})
	}
	return spans, true
}

// outputSpan is the positions an output axis over raw covers. `[start, stop]`
// and `[start, 1, stop]` cover the indices they name, as written; any other
// step is a steppedSpan; and an index set of known extent covers `1..extent`.
func outputSpan(raw any, extents map[string]int64, cells bool) (span [2]int64, ok bool) {
	list, isList := raw.([]any)
	if !isList {
		r, known := faqRange(raw, extents)
		return [2]int64{r.lo, r.hi}, known
	}
	v, ok := inlineValues(list)
	if !ok {
		return span, false
	}
	if v.step == 1 {
		stop, _ := integerLiteral(list[len(list)-1])
		return [2]int64{v.start, stop}, true
	}
	return steppedSpan(v, cells), true
}

// steppedSpan numbers non-unit steps by position unless an initial condition
// sets the cells named by the values themselves.
func steppedSpan(v rangeValues, cells bool) [2]int64 {
	if last := v.start + (v.count-1)*v.step; cells && v.count > 0 {
		return [2]int64{min(v.start, last), max(v.start, last)}
	}
	return [2]int64{1, v.count}
}

// rangeValues is the count values from start by step an inline range takes.
type rangeValues struct{ start, step, count int64 }

// inlineValues reads `[start, stop]` or `[start, step, stop]`; ok is false for
// any other range.
func inlineValues(raw any) (values rangeValues, ok bool) {
	r, _ := raw.([]any)
	var v []int64
	for _, x := range r {
		n, isInt := integerLiteral(x)
		if !isInt {
			return values, false
		}
		v = append(v, n)
	}
	if len(v) == 2 {
		v = []int64{v[0], 1, v[1]}
	}
	if len(v) != 3 || v[1] == 0 {
		return values, false
	}
	start, step, stop := v[0], v[1], v[2]
	values = rangeValues{start: start, step: step}
	if start == stop || (stop > start) == (step > 0) {
		values.count = (stop-start)/step + 1
	}
	return values, true
}

// meets reports whether two ranges take a value in common.
func (v rangeValues) meets(o rangeValues) bool {
	if v.count > o.count {
		v, o = o, v
	}
	for k := range v.count {
		d := v.start + k*v.step - o.start
		if d%o.step == 0 && d/o.step >= 0 && d/o.step < o.count {
			return true
		}
	}
	return false
}

// initialCoverage indexes individual cells by coordinate and keeps wider
// ranges compact. A zero step denotes an unrestricted axis (§11.4.3).
type initialCoverage struct {
	cells   map[string][]rangeValues
	rank    int
	regions [][]rangeValues
}

// add records a nonempty condition and reports overlap with an earlier one.
func (c *initialCoverage) add(expr Expression) bool {
	var axes []rangeValues
	point := true
	if node, ok := asExprNode(expr); ok && node.Op == "faq" {
		for _, output := range node.OutputIdx {
			sym, _ := output.(string)
			v, inline := inlineValues(node.Ranges[sym])
			if inline && v.count == 0 {
				return false
			}
			axes = append(axes, v)
			point = point && v.count == 1
		}
	}
	meets := func(before []rangeValues) bool {
		for d := range min(len(axes), len(before)) {
			a, b := axes[d], before[d]
			if a.step != 0 && b.step != 0 && !a.meets(b) {
				return false
			}
		}
		return true
	}
	if slices.ContainsFunc(c.regions, meets) {
		return true
	}
	// Missing trailing axes cover every value, so only compare keys at equal rank.
	if point && c.cells == nil {
		c.cells = make(map[string][]rangeValues)
		c.rank = len(axes)
	}
	if point && len(axes) == c.rank {
		var key []byte
		for _, v := range axes {
			key = binary.AppendVarint(key, v.start)
		}
		if _, found := c.cells[string(key)]; found {
			return true
		}
		c.cells[string(key)] = axes
		return false
	}
	for _, cell := range c.cells {
		if meets(cell) {
			return true
		}
	}
	c.regions = append(c.regions, axes)
	return false
}

// literalExtents returns the extents of a literal array's nested lists; ok is
// false when it is ragged.
func literalExtents(value any) (extents []int64, ok bool) {
	items, isList := value.([]any)
	if !isList {
		return nil, true
	}
	var inner []int64
	for i, item := range items {
		ext, rectangular := literalExtents(item)
		if !rectangular || (i > 0 && !slices.Equal(ext, inner)) {
			return nil, false
		}
		inner = ext
	}
	return append([]int64{int64(len(items))}, inner...), true
}

// assembledExtents returns the extents of an array written out in place, a
// `makearray` (esm-spec §4.3.2) or a literal array: it covers `1 … n` on each
// axis. nil for any other node, a scalar literal, and extents that are not known
// yet.
func assembledExtents(node ExprNode) []int64 {
	switch node.Op {
	case "const":
		extents, _ := literalExtents(node.Value)
		return extents
	case "makearray":
		for _, region := range node.Regions {
			for _, pair := range region {
				for _, bound := range pair {
					if _, folded := integerLiteral(bound); !folded {
						return nil
					}
				}
			}
		}
		var extents []int64
		for _, n := range makearrayExtents(node) {
			extents = append(extents, int64(n))
		}
		return extents
	}
	return nil
}

// cellsSet is value, the whole right-hand side of an initial condition, as an
// aggregation over the cells it covers when it is an array written out in place
// that is shorter than axes: it sets those cells (esm-spec §11.4.3), as an
// aggregation over inline intervals does.
func cellsSet(value Expression, axes []string, extents map[string]int64) Expression {
	node, ok := asExprNode(value)
	if !ok {
		return value
	}
	covered := assembledExtents(node)
	shorter := false
	for d := 0; len(covered) == len(axes) && d < len(axes); d++ {
		n, known := extents[axes[d]]
		shorter = shorter || (known && covered[d] < n)
	}
	if !shorter {
		return value
	}
	outputs := make([]any, len(axes))
	ranges := map[string]any{}
	for d, axis := range axes {
		sym := fmt.Sprintf("_%d_%s", d+1, axis)
		outputs[d] = sym
		ranges[sym] = []any{int64(1), covered[d]}
	}
	read := ExprNode{Op: "index", Args: append([]any{value}, outputs...)}
	return ExprNode{Op: opAggregate, Args: []any{}, OutputIdx: outputs, Ranges: ranges, Expr: read}
}

// indexSetExtents gives the extent of each index set that has one.
func (flat *FlattenedSystem) indexSetExtents() map[string]int64 {
	extents := make(map[string]int64, len(flat.IndexSets))
	for _, s := range flat.IndexSets {
		if s.Set.Kind == "interval" && s.Set.Size != nil {
			extents[s.Name] = int64(*s.Set.Size)
		} else if s.Set.Kind == "categorical" {
			extents[s.Name] = int64(len(s.Set.Members))
		}
	}
	return extents
}

// findShapeMismatch returns the first array on the value path of rhs whose
// extents are not those of the declared shape, nil when there is none or an
// extent is unknown. extents gives each index set's.
//
// The value path is rhs itself and the operands of its elementwise operators.
// An aggregation over distinct index sets is placed by name (esm-spec §4.3.4
// rule 1), so it covers the shape in any order and repeats along the axes it
// leaves out; one the shape lacks is refused where it is placed. Any other
// array, a `makearray` and a literal one included, is placed by position. As the
// whole right-hand side it has the declared extents, or for an initial condition
// lies within them, a singleton output index repeating along its axis; as an
// operand it may also have one element on an axis or leave out trailing axes
// (§4.3.4 rule 2).
func findShapeMismatch(rhs Expression, shape []string, target coverTarget, extents map[string]int64) *shapeMismatch {
	if len(shape) == 0 {
		return nil
	}
	differs := func(span axisSpan, axis string, operand bool) bool {
		want, declared := extents[axis]
		if !declared || !span.known || span.repeats {
			return false
		}
		extent := max(span.hi-span.lo+1, 0)
		switch {
		case operand:
			return extent != want && extent != 1
		case target == coverWhole:
			return extent != want
		}
		return extent > 0 && (span.lo < 1 || span.hi > want)
	}
	compare := func(spans []axisSpan, operand bool) *shapeMismatch {
		fits := len(spans) == len(shape) || (operand && len(spans) < len(shape))
		for d := 0; fits && d < len(spans); d++ {
			fits = !differs(spans[d], shape[d], operand)
		}
		if fits {
			return nil
		}
		m := &shapeMismatch{}
		for _, axis := range shape {
			n, known := extents[axis]
			if !known {
				return nil
			}
			m.declared = append(m.declared, n)
		}
		for _, span := range spans {
			if !span.known {
				return nil
			}
			m.covered = append(m.covered, [2]int64{span.lo, span.hi})
		}
		return m
	}
	var find func(e Expression, operand bool) *shapeMismatch
	find = func(e Expression, operand bool) *shapeMismatch {
		node, ok := asExprNode(e)
		if !ok {
			return nil
		}
		if node.Op == opAggregate {
			if spans, ok := producerSpans(node, shape, extents, target != coverWhole && !operand); ok {
				return compare(spans, operand)
			}
			return nil
		}
		if covered := assembledExtents(node); covered != nil {
			spans := make([]axisSpan, len(covered))
			for d, n := range covered {
				spans[d] = axisSpan{lo: 1, hi: n, known: true}
			}
			return compare(spans, operand)
		}
		if !isElementwiseNode(node) {
			return nil
		}
		for _, arg := range node.Args {
			if m := find(arg, true); m != nil {
				return m
			}
		}
		return nil
	}
	return find(rhs, false)
}

// firstRepeatedIndex returns the first symbol an `output_idx` names twice (`1`
// is a singleton axis, not a symbol).
func firstRepeatedIndex(outputs []any) (string, bool) {
	seen := map[string]bool{}
	for _, raw := range outputs {
		sym, ok := raw.(string)
		if !ok {
			continue
		}
		if seen[sym] {
			return sym, true
		}
		seen[sym] = true
	}
	return "", false
}

// repeatedIndexMessage is the refusal's text for the symbol sym of outputs.
func repeatedIndexMessage(outputs []any, sym string) string {
	shown := make([]string, len(outputs))
	for i, raw := range outputs {
		shown[i] = fmt.Sprint(raw)
	}
	return fmt.Sprintf("output_idx [%s] names the symbol '%s' more than once; a symbol names one loop, "+
		"so each output axis needs its own (esm-spec §4.3.1)", strings.Join(shown, ", "), sym)
}

// checkShapeCovers refuses an `output_idx` that names a symbol twice
// (repeated_output_index, esm-spec §4.3.1), and a definition, a `D(u)`
// right-hand side or a solved initial condition that does not cover the
// unknown's declared shape (array_shape_mismatch, §6.3, §11.4.3).
func checkShapeCovers(flat *FlattenedSystem, lookup shapeLookup) error {
	var sides []Expression
	for _, eqs := range [][]FlattenedEquation{flat.Equations, flat.InitializationEquations} {
		for _, eq := range eqs {
			sides = append(sides, eq.LHS, eq.RHS)
		}
	}
	for _, ic := range flat.FieldICs {
		sides = append(sides, ic.Expr)
	}
	for _, side := range sides {
		var err *ExpressionTemplateError
		walkOperatorNodes(side, func(node ExprNode) {
			if sym, repeated := firstRepeatedIndex(node.OutputIdx); repeated && err == nil {
				err = newETErr(CodeRepeatedOutputIndex, "flatten: "+repeatedIndexMessage(node.OutputIdx, sym))
				err.Details = map[string]any{"output_idx": node.OutputIdx, "symbol": sym}
			}
		})
		if err != nil {
			return err
		}
	}

	extents := lookup.extents
	check := func(name string, value Expression, target coverTarget) error {
		shape := lookup.shapes[name]
		// Placing by name refuses an index set the shape lacks. An initial
		// condition was placed when it was split out; a definition keeps the
		// form it has.
		if target == coverWhole && len(shape) > 0 {
			if _, err := placeInFrame(value, name, shape); err != nil {
				return err
			}
		}
		m := findShapeMismatch(value, shape, target, extents)
		if m == nil {
			return nil
		}
		err := newETErr(CodeArrayShapeMismatch, "flatten: "+m.message(name, shape, target))
		err.Details = m.details(name, shape)
		return err
	}
	for _, eq := range flat.Equations {
		if name, ok := stripTimeDerivative(eq.LHS).(string); ok {
			if err := check(name, eq.RHS, coverWhole); err != nil {
				return err
			}
		}
	}
	for _, ic := range flat.FieldICs {
		if err := check(ic.State, ic.Expr, coverInitial); err != nil {
			return err
		}
	}
	// An equation of the initialization system in solved form gives its
	// unknown's starting value too.
	for _, eq := range flat.InitializationEquations {
		u, value := "", eq.RHS
		if left, ok := icTarget(eq.LHS); ok {
			u = left
		} else if right, ok := icTarget(eq.RHS); ok {
			u, value = right, eq.LHS
		} else {
			continue
		}
		if err := check(u, value, coverInitial); err != nil {
			return err
		}
	}
	return nil
}

type shapeLookup struct {
	shapes  map[string][]string
	extents map[string]int64
}

func (flat *FlattenedSystem) shapeLookup() shapeLookup {
	shapes := make(map[string][]string, len(flat.StateVariables)+len(flat.ObservedVariables))
	for _, group := range [][]FlattenedVariable{flat.ObservedVariables, flat.StateVariables} {
		for _, v := range group {
			shapes[v.Name] = v.Shape
		}
	}
	return shapeLookup{shapes, flat.indexSetExtents()}
}

// placeInitialValue is the value of an initial condition of name with its
// aggregations in name's frame (esm-spec §11.4.3, §4.3.4 rule 1): on the axes
// their index sets name, and repeated along the others and along singletons, as
// in an equation's right-hand side. An array written out in place that is
// shorter than name becomes an aggregation over the cells it sets.
func (lookup shapeLookup) placeInitialValue(name string, value Expression) (Expression, error) {
	shape := lookup.shapes[name]
	if len(shape) == 0 {
		return value, nil
	}
	return placeInFrame(cellsSet(value, shape, lookup.extents), name, shape)
}

// placeInFrame is expr with each aggregation on its value path put in the frame
// of the target name over axes.
//
// One that ranges over named index sets gets one output index per target axis,
// in the target's order: its own where it ranges over that index set, a fresh
// one otherwise, along which it repeats (esm-spec §4.3.4 rule 1). One that names
// an index set twice keeps its own frame, and one that names a set the target
// lacks is refused with array_shape_mismatch.
//
// One with as many output indices as the target has axes gets a fresh index
// over the target's axis for each singleton `1`, along which it repeats
// (§4.3.1).
func placeInFrame(expr Expression, name string, axes []string) (Expression, error) {
	node, ok := asExprNode(expr)
	if !ok {
		return expr, nil
	}
	if node.Op == opAggregate {
		return aggregationInFrame(node, expr, name, axes)
	}
	if !isElementwiseNode(node) {
		return expr, nil
	}
	args := make([]any, len(node.Args))
	for i, arg := range node.Args {
		placed, err := placeInFrame(arg, name, axes)
		if err != nil {
			return nil, err
		}
		args[i] = placed
	}
	node.Args = args
	return node, nil
}

func aggregationInFrame(node ExprNode, expr Expression, name string, axes []string) (Expression, error) {
	own := make([]any, len(axes))
	if len(node.OutputIdx) == len(axes) && slices.ContainsFunc(node.OutputIdx, isSingletonIndex) {
		for d, sym := range node.OutputIdx {
			if !isSingletonIndex(sym) {
				own[d] = sym
			}
		}
	} else {
		sets, named := producerIndexSets(node)
		if !named || slices.Equal(sets, axes) || hasRepeatedName(sets) || hasRepeatedName(axes) {
			return expr, nil
		}
		for d, set := range sets {
			at := slices.Index(axes, set)
			if at < 0 {
				err := newETErr(CodeArrayShapeMismatch, fmt.Sprintf(
					"flatten: an equation giving '%s' its values holds an aggregation over [%s], and '%s', declared over [%s], "+
						"has no index set '%s' (esm-spec §4.3.4)",
					name, strings.Join(sets, ", "), name, strings.Join(axes, ", "), set))
				err.Details = map[string]any{"variable": name, "result_shape": axes, "missing_index_set": set}
				return nil, err
			}
			own[at] = node.OutputIdx[d]
		}
	}
	used := map[string]bool{}
	collectStringLeaves(expr, used)
	walkOperatorNodes(expr, func(n ExprNode) {
		for sym := range n.Ranges {
			used[sym] = true
		}
	})
	node.Ranges = maps.Clone(node.Ranges)
	if node.Ranges == nil {
		node.Ranges = map[string]any{}
	}
	node.OutputIdx = own
	for d, axis := range axes {
		if own[d] != nil {
			continue
		}
		sym := "_" + axis
		for used[sym] {
			sym = "_" + sym
		}
		used[sym] = true
		own[d] = sym
		node.Ranges[sym] = map[string]any{"from": axis}
	}
	return node, nil
}

// validateDeclaredShapeCover reports, as array_shape_mismatch, every definition,
// `D(u)` right-hand side and solved initial condition of a model that does not
// cover the unknown's declared shape (findShapeMismatch). An axis without a
// load-time extent is skipped here and checked at flatten.
func (s *structuralScan) validateDeclaredShapeCover(modelName string, model *Model, basePath string) {
	extents := map[string]int64{}
	if s.file != nil {
		for name := range s.file.IndexSets {
			if n, known := s.loadTimeExtent(name); known {
				extents[name] = int64(n)
			}
		}
	}
	for i, eq := range model.Equations {
		side, target := "rhs", coverWhole
		name, value := "", eq.RHS
		if left, ok := icTarget(eq.LHS); ok {
			name, target = left, coverInitial
		} else if right, ok := icTarget(eq.RHS); ok {
			name, value, target, side = right, eq.LHS, coverInitial, "lhs"
		} else {
			var ok bool
			if name, ok = wholeArrayLHSTarget(eq.LHS); !ok {
				continue
			}
			value = eq.RHS
		}
		variable, declared := model.Variables[name]
		if !declared {
			continue
		}
		shape := variable.Dims()
		if m := findShapeMismatch(value, shape, target, extents); m != nil {
			s.addErr(StructuralError{
				Path:    fmt.Sprintf("%s/equations/%d/%s", basePath, i, side),
				Code:    CodeArrayShapeMismatch,
				Message: m.message(scopedName(modelName, name), shape, target),
				Details: m.details(name, shape),
			})
		}
	}
}
