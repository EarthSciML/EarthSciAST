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
// unknown. This file reads the right-hand sides: an array one builds has extents
// of its own, and they must fit the cells the left-hand side writes (§4.3.4).
// Called at flatten and by Validate. It also puts an initial condition's aggregations on the axes
// their index sets name (placeInFrame). Mirrors Rust's `shape_cover`.

// coverTarget is what a right-hand side gives values to.
type coverTarget int

const (
	// coverWhole: every element of the unknown (a definition, or `D(u)`).
	coverWhole coverTarget = iota
	// coverCells: the elements an indexed left-hand side ranges over.
	coverCells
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

// valueFrame is what a right-hand side aligns with (esm-spec §4.3.4): the axes
// of the cells of the unknown name it gives values to, each with its index set
// ("" for none) and its extent (-1 when not known).
type valueFrame struct {
	name    string
	target  coverTarget
	sets    []string
	extents []int64
}

// declaredFrame is the frame of the whole of the unknown name over shape.
func declaredFrame(name string, shape []string, target coverTarget, extents map[string]int64) valueFrame {
	frame := valueFrame{name: name, target: target, sets: shape}
	for _, set := range shape {
		frame.extents = append(frame.extents, extentOf(extents, set))
	}
	return frame
}

func extentOf(extents map[string]int64, set string) int64 {
	if n, known := extents[set]; known {
		return n
	}
	return -1
}

// equationFrame is the frame of the right-hand side of a definition or a
// derivative, from its left-hand side (esm-spec §4.3.4, §6.3.1). shapeOf gives
// each unknown's declared shape. ok is false for a left-hand side with no axes to
// align with, or of a form not read here.
//
// Under `w` or `D(w)` it is the whole of `w`. Under `faq{k…}(w[…])` it is one axis
// per output index, over the index set its range names, else the one `w` declares
// where the index is a subscript. A bare `w[k…]` takes its ranges from the
// right-hand `faq`, so only its index sets are known.
func equationFrame(lhs, rhs Expression, shapeOf func(string) []string, extents map[string]int64) (frame valueFrame, ok bool) {
	if name, whole := wholeArrayLHSTarget(lhs); whole {
		shape := shapeOf(name)
		return declaredFrame(name, shape, coverWhole, extents), len(shape) > 0
	}
	node, isNode := asExprNode(stripTimeDerivative(lhs))
	if !isNode {
		return frame, false
	}
	target, loops := node, node
	if node.Op == opAggregate {
		if node.Filter != nil || len(node.Join) > 0 || node.Key != nil {
			return frame, false
		}
		if target, isNode = asExprNode(stripTimeDerivative(node.Expr)); !isNode {
			return frame, false
		}
	} else if loops, isNode = asExprNode(rhs); !isNode || loops.Op != opAggregate {
		return frame, false
	}
	if target.Op != opIndex || len(target.Args) < 2 {
		return frame, false
	}
	name, isName := target.Args[0].(string)
	if !isName {
		return frame, false
	}
	shape := shapeOf(name)
	declared := map[string]string{}
	for d, sub := range target.Args[1:] {
		if _, literal := integerLiteral(sub); literal {
			continue
		}
		sym, _, shifted := shiftedIndex(sub)
		if _, used := declared[sym]; !shifted || used {
			return frame, false
		}
		declared[sym] = ""
		if len(shape) == len(target.Args)-1 {
			declared[sym] = shape[d]
		}
	}
	if len(declared) != len(loops.OutputIdx) {
		return frame, false
	}
	frame = valueFrame{name: name, target: coverCells}
	for _, raw := range loops.OutputIdx {
		sym, _ := raw.(string)
		set, written := declared[sym]
		if !written {
			return frame, false
		}
		extent := int64(-1)
		if node.Op == opAggregate {
			if named := rangeSetName(node.Ranges[sym]); named != "" {
				set = named
			}
			if span, known := outputSpan(node.Ranges[sym], extents, false); known {
				extent = max(span[1]-span[0]+1, 0)
			}
		}
		frame.sets = append(frame.sets, set)
		frame.extents = append(frame.extents, extent)
	}
	return frame, len(frame.sets) > 0
}

// named reports whether every axis of the frame has an index set.
func (frame valueFrame) named() bool { return !slices.Contains(frame.sets, "") }

// shapeMismatch is an array whose extents do not fit its frame.
type shapeMismatch struct {
	valueFrame
	covered [][2]int64
}

// message is the refusal's text for the unknown shown as name.
func (m *shapeMismatch) message(name string) string {
	declares := "declares shape [%s] with extents [%s]"
	what := "the right-hand side defining it"
	rule := "a right-hand side has the declared extent or one element on each axis (esm-spec §6.3, §4.3.4)"
	switch m.target {
	case coverCells:
		declares = "is written over [%s] with extents [%s]"
		rule = "a right-hand side has the extent written or one element on each axis (esm-spec §4.3.4)"
	case coverInitial:
		what = "its initial condition"
		rule = "an initial condition sets elements of its declared shape only (esm-spec §11.4.3)"
	}
	extents := make([]string, len(m.extents))
	for i, n := range m.extents {
		extents[i] = fmt.Sprint(n)
	}
	covered := make([]string, len(m.covered))
	for i, span := range m.covered {
		covered[i] = fmt.Sprintf("%d:%d", span[0], span[1])
	}
	return fmt.Sprintf("'%s' "+declares+", but %s covers [%s]; %s",
		name, strings.Join(m.sets, ", "), strings.Join(extents, ", "), what, strings.Join(covered, ", "), rule)
}

// details is the refusal's payload.
func (m *shapeMismatch) details() map[string]any {
	return map[string]any{
		"variable":         m.name,
		"result_shape":     m.sets,
		"declared_extents": m.extents,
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
	if sets, named := producerIndexSets(node); named && slices.Equal(sets, shape) {
		return nil, false
	} else if named && !hasRepeatedName(sets) {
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

// scalarOperand excludes parameters whose shape comes from data or an array
// default. An unshaped observed name can itself hold an array.
func scalarOperand(shape []string, value, update any) bool {
	if len(shape) > 0 || isDataFed(FlattenedVariable{Update: update}) {
		return false
	}
	_, array := value.([]any)
	return !array
}

// rearrangedExtents reads positional operands of concat and transpose
// (§4.3.4–5). An empty slice means scalar and nil means unknown.
func rearrangedExtents(root ExprNode, scalars map[string]bool) []int64 {
	seen := map[*any][]int64{}
	var read func(Expression) []int64
	read = func(e Expression) []int64 {
		if name, ok := e.(string); ok && !scalars[name] {
			return nil
		}
		node, ok := asExprNode(e)
		if !ok {
			return []int64{}
		}
		if node.Op == "const" {
			dims, rectangular := literalExtents(node.Value)
			if !rectangular {
				return nil
			}
			if len(dims) == 0 {
				return []int64{}
			}
			return dims
		}
		if node.Op != "concat" && node.Op != "transpose" && !isElementwiseNode(node) {
			return assembledExtents(node)
		}
		if len(node.Args) == 0 {
			return nil
		}
		key := &node.Args[0]
		if dims, ok := seen[key]; ok {
			return dims
		}
		parts := make([][]int64, len(node.Args))
		for i, arg := range node.Args {
			parts[i] = read(arg)
			if parts[i] == nil {
				seen[key] = nil
				return nil
			}
		}
		dims := combineOperandExtents(node, parts)
		seen[key] = dims
		return dims
	}
	return read(root)
}

func combineOperandExtents(node ExprNode, parts [][]int64) []int64 {
	switch node.Op {
	case "transpose":
		if len(parts) != 1 {
			return nil
		}
		out := slices.Clone(parts[0])
		if node.Perm == nil {
			slices.Reverse(out)
			return out
		}
		if len(node.Perm) != len(out) {
			return nil
		}
		used := make([]bool, len(out))
		for i, p := range node.Perm {
			d, ok := integerLiteral(p)
			if !ok || d < 0 || d >= int64(len(out)) || used[d] {
				return nil
			}
			used[d] = true
			out[i] = parts[0][d]
		}
		return out
	case "concat":
		var axis int64
		if node.Axis != nil {
			d, ok := integerLiteral(node.Axis)
			if !ok {
				return nil
			}
			axis = d
		}
		var joined []int64
		for _, part := range parts {
			if len(part) == 0 {
				part = []int64{1}
			}
			if axis < 0 || axis >= int64(len(part)) {
				return nil
			}
			if joined == nil {
				joined = slices.Clone(part)
				continue
			}
			if len(joined) != len(part) {
				return nil
			}
			for d, n := range part {
				if int64(d) == axis {
					joined[d] += n
				} else if joined[d] != n {
					return nil
				}
			}
		}
		return joined
	}
	// Anonymous operands align from the left, with trailing singleton axes.
	out := []int64{}
	for _, part := range parts {
		for d, n := range part {
			switch {
			case d == len(out):
				out = append(out, n)
			case out[d] == 1:
				out[d] = n
			case n != 1 && n != out[d]:
				return nil
			}
		}
	}
	return out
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
// extents do not fit frame, nil when there is none or an extent is unknown.
// extents gives each index set's.
//
// The value path is rhs itself and the operands of its elementwise operators.
// An aggregation over distinct index sets is placed by name (esm-spec §4.3.4
// rule 1), so it covers the frame in any order and repeats along the axes it
// leaves out; one the frame lacks is refused where it is placed. Any other
// array, a `makearray` and a literal one included, is placed by position: it has
// the frame's extent or one element on each axis and may leave out trailing axes
// (§4.3.4 rule 2). As the whole of an initial condition it lies within the
// declared extents instead, a singleton output index repeating along its axis.
func findShapeMismatch(rhs Expression, frame valueFrame, extents map[string]int64, scalars map[string]bool) *shapeMismatch {
	rank := len(frame.sets)
	if rank == 0 {
		return nil
	}
	compare := func(spans []axisSpan, byPosition bool) *shapeMismatch {
		fits := len(spans) == rank || (byPosition && len(spans) < rank)
		for d := 0; fits && d < len(spans); d++ {
			span, want := spans[d], frame.extents[d]
			if want < 0 || !span.known || span.repeats {
				continue
			}
			extent := max(span.hi-span.lo+1, 0)
			if byPosition {
				fits = extent == want || extent == 1
			} else {
				fits = extent == 0 || (span.lo >= 1 && span.hi <= want)
			}
		}
		if fits || slices.Contains(frame.extents, -1) {
			return nil
		}
		m := &shapeMismatch{valueFrame: frame}
		for _, span := range spans {
			if !span.known {
				return nil
			}
			m.covered = append(m.covered, [2]int64{span.lo, span.hi})
		}
		return m
	}
	var found *shapeMismatch
	eachValueArray(rhs, func(node ExprNode, whole bool) bool {
		byPosition := !whole || frame.target != coverInitial
		var spans []axisSpan
		if node.Op == opAggregate {
			var placed bool
			if spans, placed = producerSpans(node, frame.sets, extents, !byPosition); !placed {
				return true
			}
		} else {
			dims := assembledExtents(node)
			if node.Op == "concat" || node.Op == "transpose" {
				dims = rearrangedExtents(node, scalars)
			}
			for _, n := range dims {
				spans = append(spans, axisSpan{lo: 1, hi: n, known: true})
			}
			if spans == nil {
				return true
			}
		}
		found = compare(spans, byPosition)
		return found == nil
	})
	return found
}

// eachValueArray calls visit for the operator nodes that end the value path of
// expr, in order, until it returns false: expr itself (whole), or what the operands
// of its elementwise operators lead to. Operands that share storage are visited
// once.
func eachValueArray(expr Expression, visit func(node ExprNode, whole bool) bool) {
	seen := map[*any]bool{}
	var walk func(e Expression, whole bool) bool
	walk = func(e Expression, whole bool) bool {
		node, ok := asExprNode(e)
		if !ok {
			return true
		}
		if !isElementwiseNode(node) {
			return visit(node, whole)
		}
		if len(node.Args) == 0 || seen[&node.Args[0]] {
			return true
		}
		seen[&node.Args[0]] = true
		for _, arg := range node.Args {
			if !walk(arg, false) {
				return false
			}
		}
		return true
	}
	walk(expr, true)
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
// right-hand side or a solved initial condition that does not fit the cells it
// gives values to (array_shape_mismatch, §4.3.4, §6.3, §11.4.3).
func checkShapeCovers(flat *FlattenedSystem, lookup shapeLookup) error {
	scalars := map[string]bool{}
	for _, v := range flat.Parameters {
		scalars[v.Name] = scalarOperand(v.Shape, v.Default, v.Update)
	}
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

	check := func(value Expression, frame valueFrame) error {
		// Placing by name refuses an index set the frame lacks. An initial
		// condition was placed when it was split out; a definition keeps the
		// form it has.
		if frame.target != coverInitial && frame.named() {
			var foreign error
			eachValueArray(value, func(node ExprNode, _ bool) bool {
				if node.Op == opAggregate {
					_, foreign = setsToPlace(node, frame.name, frame.sets)
				}
				return foreign == nil
			})
			if foreign != nil {
				return foreign
			}
		}
		m := findShapeMismatch(value, frame, lookup.extents, scalars)
		if m == nil {
			return nil
		}
		err := newETErr(CodeArrayShapeMismatch, "flatten: "+m.message(m.name))
		err.Details = m.details()
		return err
	}
	// Only output axes give a body array its cell. Contracted loops do not.
	for _, side := range sides {
		var err error
		walkOperatorNodes(side, func(node ExprNode) {
			if err != nil || node.Op != opAggregate {
				return
			}
			frame := valueFrame{name: "faq", target: coverCells}
			for _, raw := range node.OutputIdx {
				sym, _ := raw.(string)
				spec, _ := node.Ranges[sym].(map[string]any)
				set, _ := spec["from"].(string)
				n := int64(-1)
				if span, ok := outputSpan(node.Ranges[sym], lookup.extents, false); ok {
					n = span[1] - span[0] + 1
				} else if isSingletonIndex(raw) {
					n = 1
				}
				frame.sets = append(frame.sets, set)
				frame.extents = append(frame.extents, n)
			}
			for _, body := range []Expression{node.Expr, node.Filter} {
				if len(frame.sets) == 0 {
					eachValueArray(body, func(a ExprNode, _ bool) bool {
						if len(a.OutputIdx) > 0 || len(assembledExtents(a)) > 0 || a.Op == "reshape" || a.Op == "transpose" || a.Op == "concat" {
							err = newETErr(CodeFAQArrayBody, "a faq without output indices cannot read an array in its body")
						}
						return err == nil
					})
				} else {
					err = check(body, frame)
				}
				if err != nil {
					return
				}
			}
		})
		if err != nil {
			return err
		}
	}
	shapeOf := func(name string) []string { return lookup.shapes[name] }
	checkInitial := func(name string, value Expression) error {
		return check(value, declaredFrame(name, shapeOf(name), coverInitial, lookup.extents))
	}
	for _, eq := range flat.Equations {
		if frame, ok := equationFrame(eq.LHS, eq.RHS, shapeOf, lookup.extents); ok {
			if err := check(atLeftHandCell(eq.LHS, eq.RHS), frame); err != nil {
				return err
			}
		}
	}
	for _, ic := range flat.FieldICs {
		if err := checkInitial(ic.State, ic.Expr); err != nil {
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
		if err := checkInitial(u, value); err != nil {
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

// setsToPlace returns the index sets by which node is placed over axes, the frame
// of the target name, or nil when it keeps its own frame. One the target lacks is
// refused with array_shape_mismatch (esm-spec §4.3.4 rule 1).
func setsToPlace(node ExprNode, name string, axes []string) ([]string, error) {
	sets, named := producerIndexSets(node)
	if !named || slices.Equal(sets, axes) || hasRepeatedName(sets) || hasRepeatedName(axes) {
		return nil, nil
	}
	for _, set := range sets {
		if !slices.Contains(axes, set) {
			err := newETErr(CodeArrayShapeMismatch, fmt.Sprintf(
				"flatten: an equation giving '%s' its values holds an aggregation over [%s], and '%s', over [%s], "+
					"has no index set '%s' (esm-spec §4.3.4)",
				name, strings.Join(sets, ", "), name, strings.Join(axes, ", "), set))
			err.Details = map[string]any{"variable": name, "result_shape": axes, "missing_index_set": set}
			return nil, err
		}
	}
	return sets, nil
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
		sets, err := setsToPlace(node, name, axes)
		if err != nil {
			return nil, err
		}
		if sets == nil {
			return expr, nil
		}
		for d, set := range sets {
			own[slices.Index(axes, set)] = node.OutputIdx[d]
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
// fit the cells it gives values to (findShapeMismatch). An axis without a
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
	scalars := map[string]bool{}
	for name, v := range model.Variables {
		if v.Type == "parameter" {
			scalars[name] = scalarOperand(v.Dims(), v.Default, v.Update)
		}
	}
	shapeOf := func(name string) []string {
		variable := model.Variables[name]
		return variable.Dims()
	}
	for i, eq := range model.Equations {
		side, value := "rhs", eq.RHS
		var frame valueFrame
		if left, ok := icTarget(eq.LHS); ok {
			frame = declaredFrame(left, shapeOf(left), coverInitial, extents)
		} else if right, ok := icTarget(eq.RHS); ok {
			frame = declaredFrame(right, shapeOf(right), coverInitial, extents)
			side, value = "lhs", eq.LHS
		} else if frame, ok = equationFrame(eq.LHS, eq.RHS, shapeOf, extents); !ok {
			continue
		}
		if m := findShapeMismatch(value, frame, extents, scalars); m != nil {
			s.addErr(StructuralError{
				Path:    fmt.Sprintf("%s/equations/%d/%s", basePath, i, side),
				Code:    CodeArrayShapeMismatch,
				Message: m.message(scopedName(modelName, m.name)),
				Details: m.details(),
			})
		}
	}
}
