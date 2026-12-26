package esm

import (
	"encoding/json"
	"fmt"
	"math/big"
	"slices"
	"sort"
	"strconv"
	"strings"
)

// flatten_balance.go is the flatten-time layer of the equation balance
// (esm-spec §4.9.4, "Where the balance is checked", item 2): the composed
// system's equations against its unknowns, and, for an arrayed unknown, the
// cover of its index space by the regions its equations write (Q-149).

// checkFlattenedBalance counts the composed system's equations against its
// unknowns, once every coupling entry has been applied. flat.Equations holds no
// `ic` equation by now (collectFieldICs).
//
// A reaction-system species that no equation targets (by a `D(X)` or bare `X`
// left-hand side) is not counted: it is an inert species or a catalyst, for
// which esm-libraries-spec §4.6.1 derives no equation on purpose.
//
// An arrayed unknown — one that declares a shape, that the pointwise lift gave
// one, or that some equation writes element-wise — counts as one unknown, and
// all the equations writing it as one equation. When the count balances, the
// regions those equations write must cover each arrayed unknown's index space
// exactly once (checkRegionCover), and the right-hand side of a whole-variable
// one its declared shape (checkShapeCovers).
func checkFlattenedBalance(flat *FlattenedSystem, lookup shapeLookup) error {
	arrayed := map[string]bool{}
	for _, group := range [][]FlattenedVariable{flat.StateVariables, flat.ObservedVariables} {
		for _, v := range group {
			if len(v.Shape) > 0 {
				arrayed[v.Name] = true
			}
		}
	}
	for _, lifted := range flat.LiftedShapes {
		arrayed[lifted.Name] = true
	}
	targets := make([][]string, len(flat.Equations))
	for i, eq := range flat.Equations {
		targets[i] = equationCreditTargets(Equation{LHS: eq.LHS, RHS: eq.RHS})
		if len(targets[i]) == 1 && writesElements(eq.LHS) {
			arrayed[targets[i][0]] = true
		}
	}

	scalarWriters := map[string][]int{}
	targeted := map[string]bool{}
	writers := map[string][]int{}
	equations := 0
	for i, ts := range targets {
		for _, t := range ts {
			targeted[t] = true
			if !arrayed[t] {
				scalarWriters[t] = append(scalarWriters[t], i)
			}
		}
		if len(ts) == 1 && arrayed[ts[0]] {
			if len(writers[ts[0]]) == 0 {
				equations++
			}
			writers[ts[0]] = append(writers[ts[0]], i)
			continue
		}
		equations++
	}

	seen := map[string]bool{}
	var unknowns []FlattenedVariable
	var missing []string
	for _, group := range [][]FlattenedVariable{flat.StateVariables, flat.ObservedVariables} {
		for _, v := range group {
			if seen[v.Name] || (v.Role == "species" && !targeted[v.Name]) {
				continue
			}
			seen[v.Name] = true
			unknowns = append(unknowns, v)
			if !targeted[v.Name] {
				missing = append(missing, v.Name)
			}
		}
	}
	if equations != len(unknowns) {
		slices.Sort(missing)
		msg := fmt.Sprintf("flatten: the flattened system has %d equations for %d unknowns "+
			"(an arrayed unknown and the equations writing it count once each; esm-spec §4.9.4)",
			equations, len(unknowns))
		if len(missing) > 0 {
			msg += "; no equation targets " + strings.Join(missing, ", ")
		}
		// A scalar unknown more than one equation targets — the doubly-defined
		// unknown of CONFORMANCE_SPEC §5.52, `D(x) ~ f` beside `x ~ g` — is the
		// cause the count is only the symptom of, so it is named with its
		// equations (esm-spec §4.9.4 item 2).
		names := make([]string, len(unknowns))
		for i, v := range unknowns {
			names[i] = v.Name
		}
		slices.Sort(names)
		var overtargeted []string
		for _, name := range names {
			indices := scalarWriters[name]
			if len(indices) < 2 {
				continue
			}
			shown := make([]string, 0, len(indices))
			for _, i := range indices {
				eq := flat.Equations[i]
				shown = append(shown, fmt.Sprintf("`%s ~ %s`", eq.LHSString(), eq.RHSString()))
			}
			overtargeted = append(overtargeted, name)
			msg += fmt.Sprintf("; %s is targeted by %s", name, strings.Join(shown, " and by "))
		}
		err := newETErr(ErrorEquationCountMismatch, msg)
		err.Details = map[string]any{"equations": equations, "unknowns": names}
		if len(missing) > 0 {
			err.Details["missing_equations_for"] = missing
		}
		if len(overtargeted) > 0 {
			err.Details["overtargeted"] = overtargeted
		}
		return err
	}

	sizes := intervalSizes(flat.indexSetsByName())
	for _, v := range unknowns {
		if eqs := writers[v.Name]; len(eqs) > 0 {
			if err := checkRegionCover(flat.Equations, v, eqs, sizes); err != nil {
				return err
			}
		}
	}
	return checkShapeCovers(flat, lookup)
}

// writesElements reports whether a left-hand side writes an array element
// (an `index` or `faq` node anywhere in it).
func writesElements(lhs Expression) bool {
	found := false
	walkExprNodes(lhs, func(node ExprNode) {
		if node.Op == "index" || node.Op == "faq" {
			found = true
		}
	})
	return found
}

// indexSetsByName is the flattened system's index-set registry as a map.
func (flat *FlattenedSystem) indexSetsByName() map[string]IndexSet {
	sets := make(map[string]IndexSet, len(flat.IndexSets))
	for _, s := range flat.IndexSets {
		sets[s.Name] = s.Set
	}
	return sets
}

// intervalSizes maps every `interval` index set of known integer size to it.
func intervalSizes(sets map[string]IndexSet) map[string]int64 {
	out := map[string]int64{}
	for name, s := range sets {
		if s.Kind == "interval" && s.Size != nil {
			out[name] = int64(*s.Size)
		}
	}
	return out
}

// regionBox is the box of elements one equation writes: the indices lo[k],
// lo[k]+step[k], …, hi[k] on axis k. hi[k] is one of them, step[k] is positive,
// and it is 1 when there is a single index; a nil step is 1 on every axis. whole
// marks a whole-variable left-hand side, whose box is the index space itself.
// eq is the equation's position in the flattened list.
type regionBox struct {
	lo, hi []int64
	step   []int64
	whole  bool
	eq     int
}

// checkRegionCover refuses, with equation_count_mismatch, an arrayed unknown
// whose equations' regions leave an element of its index space unwritten,
// write one twice, or write one outside a declared index space (esm-spec
// §4.9.4, Q-149). An unknown with any equation whose left-hand side is not one
// of the analysable forms (lhsRegion) is not checked.
//
// The index space is the declared shape when every index set in it is an
// interval of known size, and otherwise the smallest box holding every
// element written: on each axis from the smallest index written to the
// largest, so an undeclared array may start at any origin. A bounding-box tree
// prunes overlap queries on all axes, and covered volumes locate a gap.
func checkRegionCover(eqs []FlattenedEquation, v FlattenedVariable, writers []int, sizes map[string]int64) error {
	var boxes []regionBox
	var wholes []regionBox
	rank := -1
	for _, i := range writers {
		box, ok := lhsRegion(eqs[i].LHS, sizes)
		if !ok {
			return nil
		}
		box.eq = i
		if box.whole {
			wholes = append(wholes, box)
			continue
		}
		if rank >= 0 && rank != len(box.lo) {
			return nil
		}
		rank = len(box.lo)
		if box.empty() {
			continue
		}
		boxes = append(boxes, box)
	}

	space, declared := declaredIndexSpace(v.Shape, sizes)
	switch {
	case declared:
		if rank >= 0 && rank != len(space.lo) {
			return nil
		}
	case len(boxes) == 0:
		// Only whole-variable equations (or empty regions), over a space of
		// unknown extent: two whole-variable equations write every element
		// twice.
		if len(wholes) > 1 {
			return newETErr(ErrorEquationCountMismatch, fmt.Sprintf(
				"flatten: every element of the arrayed unknown '%s' is written twice, by equations %d and %d, "+
					"each writing the whole variable; the regions its equations write must cover it exactly once (esm-spec §4.9.4)",
				v.Name, wholes[0].eq, wholes[1].eq))
		}
		return nil
	default:
		space = regionBox{lo: slices.Clone(boxes[0].lo), hi: slices.Clone(boxes[0].hi)}
		for _, b := range boxes[1:] {
			for k := range rank {
				space.lo[k] = min(space.lo[k], b.lo[k])
				space.hi[k] = max(space.hi[k], b.hi[k])
			}
		}
	}
	for _, w := range wholes {
		w.lo, w.hi = space.lo, space.hi
		if !w.empty() {
			boxes = append(boxes, w)
		}
	}

	for _, b := range boxes {
		if el, outside := elementOutside(b, space); outside {
			return newETErr(ErrorEquationCountMismatch, fmt.Sprintf(
				"flatten: equation %d writes %s, outside the index space %s of the arrayed unknown '%s' (esm-spec §4.9.4)",
				b.eq, elementName(v.Name, el), regionName(v.Name, space), v.Name))
		}
	}

	if stripsCover(boxes, space) {
		return nil
	}
	sort.SliceStable(boxes, func(a, b int) bool { return boxes[a].lo[0] < boxes[b].lo[0] })
	if sharesFirstAxis(boxes) {
		order := make([]int, len(boxes))
		for i := range order {
			order[i] = i
		}
		index := newRegionIndex(boxes, order, 0)
		for i, b := range boxes {
			if j := index.firstBefore(b, i); j < i {
				a := boxes[j]
				el, _ := commonElement(a, b)
				if b.eq < a.eq {
					a, b = b, a
				}
				return newETErr(ErrorEquationCountMismatch, fmt.Sprintf(
					"flatten: element %s of the arrayed unknown '%s' is written twice, by equation %d (%s) and equation %d (%s); "+
						"the regions its equations write must cover it exactly once (esm-spec §4.9.4)",
					elementName(v.Name, el), v.Name, a.eq, regionName(v.Name, a), b.eq, regionName(v.Name, b)))
			}
		}
	}

	var covered int64
	for _, b := range boxes {
		covered += b.volume()
	}
	if covered == space.volume() {
		return nil
	}
	el := firstUncovered(space, boxes)
	return newETErr(ErrorEquationCountMismatch, fmt.Sprintf(
		"flatten: element %s of the arrayed unknown '%s' is written by no equation; "+
			"the regions its equations write must cover its index space %s exactly once (esm-spec §4.9.4)",
		elementName(v.Name, el), v.Name, regionName(v.Name, space)))
}

func (b regionBox) empty() bool {
	for k := range b.lo {
		if b.lo[k] > b.hi[k] {
			return true
		}
	}
	return false
}

func (b regionBox) volume() int64 { return b.volumeFrom(0) }

// volumeFrom is the number of elements the box holds on axis k and after.
func (b regionBox) volumeFrom(k int) int64 {
	vol := int64(1)
	for ; k < len(b.lo); k++ {
		vol *= b.count(k, b.hi[k])
	}
	return vol
}

// count is the number of indices up to upto the box holds on axis k.
func (b regionBox) count(k int, upto int64) int64 {
	last := min(b.hi[k], upto)
	if last < b.lo[k] {
		return 0
	}
	return (last-b.lo[k])/b.stepAt(k) + 1
}

func (b regionBox) stepAt(k int) int64 {
	if b.step == nil {
		return 1
	}
	return b.step[k]
}

func (b regionBox) holds(k int, index int64) bool {
	return b.lo[k] <= index && index <= b.hi[k] && (index-b.lo[k])%b.stepAt(k) == 0
}

// declaredIndexSpace is the index space a declared shape gives, when every
// index set in it is an interval of known size; ok is false otherwise.
func declaredIndexSpace(shape []string, sizes map[string]int64) (regionBox, bool) {
	if len(shape) == 0 {
		return regionBox{}, false
	}
	space := regionBox{lo: make([]int64, len(shape)), hi: make([]int64, len(shape))}
	for k, name := range shape {
		size, ok := sizes[name]
		if !ok {
			return regionBox{}, false
		}
		space.lo[k], space.hi[k] = 1, size
	}
	return space, true
}

// elementOutside returns an element of box b that lies outside space, if any.
func elementOutside(b, space regionBox) ([]int64, bool) {
	el := slices.Clone(b.lo)
	outside := false
	for k := range b.lo {
		switch {
		case b.lo[k] < space.lo[k]:
			outside = true
		case b.hi[k] > space.hi[k]:
			el[k], outside = b.hi[k], true
		}
	}
	return el, outside
}

// commonElement returns the lowest element two boxes share, if they meet.
func commonElement(a, b regionBox) ([]int64, bool) {
	el := make([]int64, len(a.lo))
	for k := range a.lo {
		index, ok := commonIndex(a, b, k)
		if !ok {
			return nil, false
		}
		el[k] = index
	}
	return el, true
}

// commonIndex is the smallest index two boxes share on axis k. a's indices are
// lo + step·n; the ones b's step also reaches recur every least common multiple
// of the two steps, which can pass an int64.
func commonIndex(a, b regionBox, k int) (int64, bool) {
	first, last := max(a.lo[k], b.lo[k]), min(a.hi[k], b.hi[k])
	if first > last {
		return 0, false
	}
	if a.stepAt(k) == 1 && b.stepAt(k) == 1 {
		return first, true
	}
	step, other := big.NewInt(a.stepAt(k)), big.NewInt(b.stepAt(k))
	var inverse, divisor, distance, rest big.Int
	divisor.GCD(&inverse, nil, step, other)
	distance.Sub(big.NewInt(b.lo[k]), big.NewInt(a.lo[k]))
	distance.QuoRem(&distance, &divisor, &rest)
	if rest.Sign() != 0 {
		return 0, false
	}
	// The shared indices are lo + step·distance·inverse, modulo the multiple.
	var multiple, index big.Int
	multiple.Mul(step, other).Quo(&multiple, &divisor)
	index.Mul(&distance, &inverse).Mul(&index, step).Add(&index, big.NewInt(a.lo[k]))
	index.Sub(&index, big.NewInt(first)).Mod(&index, &multiple).Add(&index, big.NewInt(first))
	if index.Cmp(big.NewInt(last)) > 0 {
		return 0, false
	}
	return index.Int64(), true
}

// stripsCover certifies an exact strip partition by chaining ranges along its
// only varying axis, one chain per residue class of their common step.
func stripsCover(boxes []regionBox, space regionBox) bool {
	if len(boxes) < 2 {
		return false
	}
	spans := func(b regionBox, d int) bool {
		return b.lo[d] == space.lo[d] && b.hi[d] == space.hi[d] && b.stepAt(d) == 1
	}
	axis := 0
	for axis < len(space.lo) && spans(boxes[0], axis) {
		axis++
	}
	if axis == len(space.lo) {
		return false
	}
	var stride int64
	ends := make(map[int64]int64)
	for _, b := range boxes {
		for d := range space.lo {
			if d != axis && !spans(b, d) {
				return false
			}
		}
		lo, hi := b.lo[axis], b.hi[axis]
		// A single index has no spacing and joins any chain.
		if lo != hi {
			step := b.stepAt(axis)
			if stride != 0 && step != stride {
				return false
			}
			stride = step
		}
		if _, exists := ends[lo]; exists {
			return false
		}
		ends[lo] = hi
	}
	stride = max(stride, 1)
	// A missing start fails at once, so a large step still costs O(boxes).
	start, stop := space.lo[axis], space.hi[axis]
	for class := start; class <= stop && class-start < stride; class++ {
		for next := class; next <= stop; {
			hi, ok := ends[next]
			if !ok {
				return false
			}
			delete(ends, next)
			next = hi + stride
		}
	}
	return len(ends) == 0
}

// dense reports whether every axis of the box has step 1.
func (b regionBox) dense() bool {
	return !slices.ContainsFunc(b.step, func(step int64) bool { return step != 1 })
}

// Sorted boxes with disjoint first-axis ranges need no spatial index.
func sharesFirstAxis(boxes []regionBox) bool {
	for i := 1; i < len(boxes); i++ {
		if boxes[i-1].hi[0] >= boxes[i].lo[0] {
			return true
		}
	}
	return false
}

// regionIndex is a balanced k-d tree over the 2d endpoints of d-dimensional
// boxes. An overlap is an orthogonal range query. A fully contained node gives
// its earliest sweep rank directly, bounding visits by O(n^(1 - 1/(2d))) per
// query for fixed d. Two stepped boxes can interleave, so a node holding one
// (dense is false) is searched to its leaves.
type regionIndex struct {
	bounds, inner regionBox
	earliest      int
	dense         bool
	left, right   *regionIndex
}

func newRegionIndex(boxes []regionBox, order []int, depth int) *regionIndex {
	if len(order) == 1 {
		box := boxes[order[0]]
		return &regionIndex{bounds: box, inner: box, earliest: order[0], dense: box.dense()}
	}
	rank := len(boxes[order[0]].lo)
	axis := depth % rank
	upper := (depth/rank)%2 != 0
	endpoint := func(i int) int64 {
		if upper {
			return boxes[i].hi[axis]
		}
		return boxes[i].lo[axis]
	}
	sort.Slice(order, func(i, j int) bool { return endpoint(order[i]) < endpoint(order[j]) })
	mid := len(order) / 2
	left, right := newRegionIndex(boxes, order[:mid], depth+1), newRegionIndex(boxes, order[mid:], depth+1)
	bounds := regionBox{lo: make([]int64, rank), hi: make([]int64, rank)}
	inner := regionBox{lo: make([]int64, rank), hi: make([]int64, rank)}
	for d := range rank {
		bounds.lo[d] = min(left.bounds.lo[d], right.bounds.lo[d])
		bounds.hi[d] = max(left.bounds.hi[d], right.bounds.hi[d])
		inner.lo[d] = max(left.inner.lo[d], right.inner.lo[d])
		inner.hi[d] = min(left.inner.hi[d], right.inner.hi[d])
	}
	return &regionIndex{bounds, inner, min(left.earliest, right.earliest), left.dense && right.dense, left, right}
}

func (index *regionIndex) firstBefore(box regionBox, before int) int {
	if index.earliest >= before {
		return before
	}
	contained := true
	for d := range box.lo {
		if box.lo[d] > index.bounds.hi[d] || index.bounds.lo[d] > box.hi[d] {
			return before
		}
		contained = contained && box.lo[d] <= index.inner.hi[d] && index.inner.lo[d] <= box.hi[d]
	}
	if contained && index.dense && box.dense() {
		return index.earliest
	}
	if index.left == nil {
		if _, meets := commonElement(index.bounds, box); meets {
			return index.earliest
		}
		return before
	}
	return index.right.firstBefore(box, index.left.firstBefore(box, before))
}

// firstUncovered is the first element of space that none of the disjoint boxes
// inside it writes, when there is one. The shortfall of the slabs up to an index
// only grows with the index, so bisection finds the first slab with a gap on
// each axis in turn, however long the axis is. Only the refusal path runs it.
func firstUncovered(space regionBox, boxes []regionBox) []int64 {
	el := make([]int64, len(space.lo))
	for k, first := range space.lo {
		target := space.volumeFrom(k + 1)
		lo, hi := first, space.hi[k]
		for lo < hi {
			mid := lo + (hi-lo)/2
			var written int64
			for _, b := range boxes {
				written += b.count(k, mid) * b.volumeFrom(k+1)
			}
			if written < (mid-first+1)*target {
				hi = mid
			} else {
				lo = mid + 1
			}
		}
		el[k] = lo
		var crossing []regionBox
		for _, b := range boxes {
			if b.holds(k, lo) {
				crossing = append(crossing, b)
			}
		}
		boxes = crossing
	}
	return el
}

// elementName renders one element, `Rod.u[9]` or `M.u[2, 3]`.
func elementName(name string, el []int64) string {
	parts := make([]string, len(el))
	for k, x := range el {
		parts[k] = strconv.FormatInt(x, 10)
	}
	return name + "[" + strings.Join(parts, ", ") + "]"
}

// regionName renders a box, `u[2:9]`, `u[9]`, `u[1:4, 2]` or `u[1:2:9]`.
func regionName(name string, b regionBox) string {
	parts := make([]string, len(b.lo))
	for k := range b.lo {
		if b.lo[k] == b.hi[k] {
			parts[k] = strconv.FormatInt(b.lo[k], 10)
		} else {
			parts[k] = strconv.FormatInt(b.lo[k], 10) + ":"
			if step := b.stepAt(k); step != 1 {
				parts[k] += strconv.FormatInt(step, 10) + ":"
			}
			parts[k] += strconv.FormatInt(b.hi[k], 10)
		}
	}
	return name + "[" + strings.Join(parts, ", ") + "]"
}

// lhsRegion is the region a left-hand side writes, in the analysable forms of
// esm-spec §4.9.4 (Q-149): a whole variable (`u`, `D(u)`); `index(u, k₁, …)`
// with every subscript an integer literal, or its `D`; and a `faq` whose
// `expr` is such a target (or its `D`) with each subscript an output index
// `s`, `s + c` or `s - c` (c an integer literal), the output indices distinct
// and each used once, each ranging over `[start, stop]`, `[start, step, stop]` or
// `{"from": <interval of known size>}` without `of`. ok is false for any other
// form.
func lhsRegion(lhs Expression, sizes map[string]int64) (regionBox, bool) {
	lhs = stripTimeDerivative(lhs)
	if _, ok := lhs.(string); ok {
		return regionBox{whole: true}, true
	}
	node, ok := asExprNode(lhs)
	if !ok {
		return regionBox{}, false
	}
	switch node.Op {
	case "index":
		if len(node.Args) < 2 {
			return regionBox{}, false
		}
		if _, ok := node.Args[0].(string); !ok {
			return regionBox{}, false
		}
		b := regionBox{lo: make([]int64, len(node.Args)-1), hi: make([]int64, len(node.Args)-1)}
		for k, sub := range node.Args[1:] {
			n, ok := integerLiteral(sub)
			if !ok {
				return regionBox{}, false
			}
			b.lo[k], b.hi[k] = n, n
		}
		return b, true
	case "faq":
		return faqRegion(node, sizes)
	}
	return regionBox{}, false
}

// faqRegion is the box a `faq` left-hand side writes (lhsRegion).
func faqRegion(node ExprNode, sizes map[string]int64) (regionBox, bool) {
	if len(node.Args) > 0 || node.Filter != nil || len(node.Join) > 0 || node.Key != nil ||
		len(node.OutputIdx) == 0 || len(node.Ranges) != len(node.OutputIdx) {
		return regionBox{}, false
	}
	ranges := map[string]indexRange{}
	for _, raw := range node.OutputIdx {
		name, ok := raw.(string)
		if !ok {
			return regionBox{}, false
		}
		if _, dup := ranges[name]; dup {
			return regionBox{}, false
		}
		r, ok := faqRange(node.Ranges[name], sizes)
		if !ok {
			return regionBox{}, false
		}
		ranges[name] = r
	}
	target, ok := asExprNode(stripTimeDerivative(node.Expr))
	if !ok || target.Op != "index" || len(target.Args) != len(ranges)+1 {
		return regionBox{}, false
	}
	if _, ok := target.Args[0].(string); !ok {
		return regionBox{}, false
	}
	used := map[string]bool{}
	b := regionBox{
		lo: make([]int64, len(ranges)), hi: make([]int64, len(ranges)), step: make([]int64, len(ranges)),
	}
	for k, sub := range target.Args[1:] {
		name, offset, ok := shiftedIndex(sub)
		r, declared := ranges[name]
		if !ok || !declared || used[name] {
			return regionBox{}, false
		}
		used[name] = true
		b.lo[k], b.hi[k], b.step[k] = r.lo+offset, r.hi+offset, r.step
	}
	return b, true
}

// indexRange is the indices lo, lo+step, …, hi, as one axis of a regionBox.
type indexRange struct{ lo, hi, step int64 }

// steppedRange is the indices of `[start, step, stop]`; ok is false for a zero
// step.
func steppedRange(start, step, stop int64) (indexRange, bool) {
	if step == 0 {
		return indexRange{}, false
	}
	if (step > 0 && stop < start) || (step < 0 && stop > start) {
		return indexRange{start, start - 1, 1}, true
	}
	last := start + (stop-start)/step*step
	if last == start {
		return indexRange{start, start, 1}, true
	}
	return indexRange{min(start, last), max(start, last), max(step, -step)}, true
}

// faqRange reads a `faq` output index's range: `[start, stop]`,
// `[start, step, stop]`, or `{"from": <interval of known size>}` (`[1, size]`)
// without `of`.
func faqRange(raw any, sizes map[string]int64) (indexRange, bool) {
	switch r := raw.(type) {
	case []any:
		ints := make([]int64, len(r))
		for i, x := range r {
			n, ok := integerLiteral(x)
			if !ok {
				return indexRange{}, false
			}
			ints[i] = n
		}
		switch len(ints) {
		case 2:
			return steppedRange(ints[0], 1, ints[1])
		case 3:
			return steppedRange(ints[0], ints[1], ints[2])
		}
	case map[string]any:
		if _, hasOf := r["of"]; hasOf || len(r) != 1 {
			return indexRange{}, false
		}
		name, ok := r["from"].(string)
		if !ok {
			return indexRange{}, false
		}
		if size, ok := sizes[name]; ok {
			return indexRange{1, size, 1}, true
		}
	}
	return indexRange{}, false
}

// shiftedIndex reads a `faq` subscript `s`, `s + c`, `c + s` or `s - c`, with c an
// integer literal, as (s, offset).
func shiftedIndex(sub Expression) (string, int64, bool) {
	if s, ok := sub.(string); ok {
		return s, 0, true
	}
	node, ok := asExprNode(sub)
	if !ok || len(node.Args) != 2 || (node.Op != "+" && node.Op != "-") {
		return "", 0, false
	}
	symbol, literal := node.Args[0], node.Args[1]
	if _, ok := symbol.(string); !ok && node.Op == "+" {
		symbol, literal = literal, symbol
	}
	s, ok := symbol.(string)
	c, isInt := integerLiteral(literal)
	if !ok || !isInt {
		return "", 0, false
	}
	if node.Op == "-" {
		c = -c
	}
	return s, c, true
}

// stripTimeDerivative returns the operand of a time derivative `D(x)`, or e.
func stripTimeDerivative(e Expression) Expression {
	if node, ok := asExprNode(e); ok && derivativeIsTemporal(node) && len(node.Args) == 1 {
		return node.Args[0]
	}
	return e
}

// integerLiteral reads an integer literal, in any of the shapes a decoded
// number takes (an integral float64 included, for a range a raw decode left as
// one).
func integerLiteral(x any) (int64, bool) {
	switch n := x.(type) {
	case int64:
		return n, true
	case int:
		return int64(n), true
	case float64:
		if n == float64(int64(n)) {
			return int64(n), true
		}
	case json.Number:
		if i, err := n.Int64(); err == nil {
			return i, true
		}
	}
	return 0, false
}
