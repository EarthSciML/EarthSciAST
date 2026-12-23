package esm

import (
	"slices"
	"strings"
)

// withOwnLoops is lhs with its loops written on it; ok is false when it has none
// to write. The subscripts of a bare-index definition `index(u, k…) ~ faq{k…}(…)`
// are bound by its right-hand side (esm-spec §6.3.1), so its left-hand side alone
// is `faq{k…}(index(u, k…))`. Any other form is already complete, unless a
// subscript reads a loop symbol, a name with no dot, that nothing binds this way.
func withOwnLoops(lhs, rhs Expression) (own Expression, ok bool) {
	node, isNode := asExprNode(lhs)
	if !isNode || node.Op != "index" || len(node.Args) == 0 ||
		!slices.ContainsFunc(node.Args[1:], readsLoopSymbol) {
		return lhs, true
	}
	faq, isNode := asExprNode(rhs)
	_, direct := node.Args[0].(string)
	if !isNode || faq.Op != "faq" || !direct || !slices.Equal(faq.OutputIdx, node.Args[1:]) {
		return nil, false
	}
	ranges := map[string]any{}
	for _, raw := range faq.OutputIdx {
		s, isName := raw.(string)
		r, declared := faq.Ranges[s]
		if !isName || !declared {
			return nil, false
		}
		ranges[s] = r
	}
	return ExprNode{Op: "faq", Args: []any{}, OutputIdx: faq.OutputIdx, Ranges: ranges, Expr: lhs}, true
}

// readsLoopSymbol reports whether subscript reads a name with no dot. In a
// flattened equation a declared name has one.
func readsLoopSymbol(subscript any) bool {
	if s, ok := subscript.(string); ok {
		return !strings.Contains(s, ".")
	}
	node, ok := asExprNode(subscript)
	return ok && slices.ContainsFunc(node.Args, readsLoopSymbol)
}

// sameCells reports whether the left-hand sides a and b write the same elements
// of one variable in the same loops, so their right-hand sides add element by
// element (esm-libraries-spec §4.7.1 step 3).
//
// Both name the same variable, whose declared shape is given when it has one.
// Equal left-hand sides do, and two whole-variable ones. A whole-variable and a
// per-cell one do when the per-cell one runs over the whole variable, one loop
// per axis in axis order. Two per-cell ones do when, pairing their output indices
// in order, the ranges visit the same indices in the same order and the
// subscripts are equal. A form this cannot decide does not.
func sameCells(a, b Expression, shape []string, sizes map[string]int64) bool {
	wholeA, wholeB := writesWholeVariable(a), writesWholeVariable(b)
	if (wholeA && wholeB) || exprEqual(a, b) {
		return true
	}
	if wholeA || wholeB {
		if wholeB {
			b = a
		}
		cells, ok := readLHSCells(b)
		return ok && cells.coverWholeVariable(shape, sizes)
	}
	x, okX := readLHSCells(a)
	y, okY := readLHSCells(b)
	if !okX || !okY || len(x.loops) != len(y.loops) || len(x.subscripts) != len(y.subscripts) {
		return false
	}
	paired := map[string]Expression{}
	for i, s := range y.loops {
		paired[s] = x.loops[i]
	}
	for k := range x.subscripts {
		theirs := substituteExpr(y.subscripts[k], paired)
		s, c, ok := shiftedIndex(x.subscripts[k])
		t, d, okT := shiftedIndex(theirs)
		if !exprEqual(x.subscripts[k], theirs) && (!ok || !okT || s != t || c != d) {
			return false
		}
	}
	for i, s := range x.loops {
		if !sameRange(x.ranges[i], renamedRange(y.ranges[i], paired), x.axisSet(s, shape), sizes) {
			return false
		}
	}
	return true
}

// writesWholeVariable reports `x` or `D(x)`, not an element or a per-cell form.
func writesWholeVariable(lhs Expression) bool {
	_, ok := stripTimeDerivative(lhs).(string)
	return ok
}

// lhsCells is a per-cell left-hand side: the output indices of its `faq` with
// their ranges (none for `index(u, …)`) and the subscripts of the variable.
type lhsCells struct {
	loops      []string
	ranges     []any
	subscripts []any
}

// readLHSCells reads lhs as a per-cell write; ok is false when it is not one or
// its `faq` does more than range over its output indices.
func readLHSCells(lhs Expression) (cells lhsCells, ok bool) {
	node, ok := asExprNode(stripTimeDerivative(lhs))
	if !ok {
		return cells, false
	}
	if node.Op == "faq" {
		if node.Filter != nil || len(node.Join) > 0 || node.Key != nil ||
			len(node.Ranges) != len(node.OutputIdx) {
			return cells, false
		}
		for _, raw := range node.OutputIdx {
			s, isName := raw.(string)
			r, declared := node.Ranges[s]
			if !isName || !declared || slices.Contains(cells.loops, s) {
				return cells, false
			}
			cells.loops = append(cells.loops, s)
			cells.ranges = append(cells.ranges, r)
		}
		if node, ok = asExprNode(stripTimeDerivative(node.Expr)); !ok {
			return cells, false
		}
	}
	if node.Op != "index" || len(node.Args) < 2 {
		return cells, false
	}
	cells.subscripts = node.Args[1:]
	_, ok = node.Args[0].(string)
	return cells, ok
}

func (c lhsCells) coverWholeVariable(shape []string, sizes map[string]int64) bool {
	if len(c.subscripts) != len(c.loops) || (len(shape) > 0 && len(shape) != len(c.loops)) {
		return false
	}
	for axis, s := range c.loops {
		if t, offset, ok := shiftedIndex(c.subscripts[axis]); !ok || t != s || offset != 0 {
			return false
		}
		r := c.ranges[axis]
		if len(shape) > 0 {
			if !sameRange(map[string]any{"from": shape[axis]}, r, shape[axis], sizes) {
				return false
			}
		} else if indexSetName(r) == "" {
			// No declared extent: a range that starts at 1 may be all of it.
			visited, falling, ok := visitedIndices(r, "", sizes)
			if !ok || falling || visited.lo != 1 || visited.step != 1 {
				return false
			}
		}
	}
	return true
}

// axisSet is the index set shape names on the axis the loop s subscripts, or "".
func (c lhsCells) axisSet(s string, shape []string) string {
	if len(shape) != len(c.subscripts) {
		return ""
	}
	for axis, sub := range c.subscripts {
		if t, _, ok := shiftedIndex(sub); ok && t == s {
			return shape[axis]
		}
	}
	return ""
}

// renamedRange is r with the parents its `of` names renamed.
func renamedRange(r any, names map[string]Expression) any {
	spec, ok := r.(map[string]any)
	of, hasOf := spec["of"].([]any)
	if !ok || !hasOf {
		return r
	}
	renamed := make([]any, len(of))
	for i, parent := range of {
		renamed[i] = parent
		if s, isName := parent.(string); isName {
			if to, found := names[s]; found {
				renamed[i] = to
			}
		}
	}
	return map[string]any{"from": spec["from"], "of": renamed}
}

// indexSetName is the index set of a `{"from": <set>}` range without `of`, or "".
func indexSetName(r any) string {
	spec, ok := r.(map[string]any)
	if !ok || len(spec) != 1 {
		return ""
	}
	name, _ := spec["from"].(string)
	return name
}

// sameRange reports whether two ranges visit the same indices in the same order.
// Two that both name an index set name the same one: a `faq` aligns by the names
// of its sets (esm-spec §4.3.4), not by their sizes.
func sameRange(a, b any, axis string, sizes map[string]int64) bool {
	specA, isSetA := a.(map[string]any)
	specB, isSetB := b.(map[string]any)
	if isSetA && isSetB {
		return exprEqual(specA, specB)
	}
	x, fallingX, okX := visitedIndices(a, axis, sizes)
	y, fallingY, okY := visitedIndices(b, axis, sizes)
	return okX && okY && x == y && fallingX == fallingY
}

// visitedIndices is the indices a range visits, and whether in falling order. A
// `{"from": <set>}` range is read only when set is the axis's own, or the axis has
// none ("").
func visitedIndices(r any, axis string, sizes map[string]int64) (visited indexRange, falling, ok bool) {
	if name := indexSetName(r); name != "" && axis != "" && name != axis {
		return visited, false, false
	}
	visited, ok = faqRange(r, sizes)
	if spec, isList := r.([]any); isList && len(spec) == 3 {
		step, _ := integerLiteral(spec[1])
		falling = step < 0 && visited.lo < visited.hi
	}
	return visited, falling, ok
}
