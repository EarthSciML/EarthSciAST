package esm

import (
	"fmt"
	"maps"
	"slices"
	"strings"
)

// flatten_lift.go — the pointwise spatial lift (esm-spec §10.5) and the merged
// expression-template registry (esm-spec §9.6.4 rule 7, §10.7), the two step-4
// passes that run over the ASSEMBLED system rather than per component.

// ============================================================================
// Pointwise spatial lift (esm-spec §10.5)
// ============================================================================
//
// Reaction ODE-gen and coupling both run at the AST level and IN THAT ORDER
// (reactions -> a generic `D(sp) = Σ terms`; then `operator_compose` merges each
// species' reaction ODE with the spatial operator's advection makearray). What
// operator_compose does NOT do is array-ify the result: the merged
// `D(sp) = <reaction> + <-u·makearray(D(sp, wrt: x))>` still has a SCALAR `sp` while
// its advection makearray indexes `sp` per grid cell. This pass performs the
// pointwise promotion — wrapping each merged state ODE in an `faq` over the
// grid, indexing the bare reaction species per cell and each operator makearray
// per cell, and recording the species' concrete grid shape. The operator route
// is one of the ways a grid reaches a scalar state: a right-hand side that is
// an array under the §4.3.4 shape rules lifts it too (applyPointwiseLift).

// collectMakearrays returns every `makearray` node reachable from expr,
// pre-order.
func collectMakearrays(expr Expression) []ExprNode {
	var out []ExprNode
	walkExprNodes(expr, func(n ExprNode) {
		if n.Op == "makearray" {
			out = append(out, n)
		}
	})
	return out
}

// indexArgLoop returns the first bare-name leaf in an index-position expression
// (its loop variable), or "" for a constant position.
func indexArgLoop(expr Expression) string {
	if s, ok := expr.(string); ok {
		return s
	}
	node, ok := asExprNode(expr)
	if !ok {
		return ""
	}
	for _, a := range node.Args {
		if v := indexArgLoop(a); v != "" {
			return v
		}
	}
	return ""
}

// detectLiftLoops reads the ordered spatial loop variables of a lowered operator
// makearray off an `index(<lifted species>, a1, …, aRank)` gather whose every
// position carries a loop variable (the interior stencil). Returns nil when none
// is found.
func detectLiftLoops(ma ExprNode, lifted map[string]bool, rank int) []string {
	var found []string
	walkExprNodes(ma, func(n ExprNode) {
		if found != nil || n.Op != "index" || len(n.Args) == 0 {
			return
		}
		head, ok := n.Args[0].(string)
		if !ok || !lifted[head] || len(n.Args)-1 != rank {
			return
		}
		loops := make([]string, 0, rank)
		for _, a := range n.Args[1:] {
			lv := indexArgLoop(a)
			if lv == "" {
				return
			}
			loops = append(loops, lv)
		}
		found = loops
	})
	return found
}

// makearrayExtents is the per-dimension extent of a lowered operator
// makearray (esm-spec §4.3.2): `1 … max stop` on each axis, over the non-empty
// regions only. A region with an empty pair `[start, start-1]` on any axis
// covers no cell and does not count.
func makearrayExtents(ma ExprNode) []int {
	if len(ma.Regions) == 0 || len(ma.Regions[0]) == 0 {
		return nil
	}
	rank := len(ma.Regions[0])
	ext := make([]int, rank)
	for _, region := range ma.Regions {
		if len(region) != rank {
			continue
		}
		stops := make([]int, rank)
		empty := false
		for d := 0; d < rank; d++ {
			if len(region[d]) < 2 {
				continue
			}
			lo, loOK := exprNumber(region[d][0])
			hi, hiOK := exprNumber(region[d][1])
			if loOK && hiOK && hi < lo {
				empty = true
				break
			}
			if hiOK {
				stops[d] = int(hi)
			}
		}
		if empty {
			continue
		}
		for d, hi := range stops {
			ext[d] = max(ext[d], hi)
		}
	}
	return ext
}

// liftAxisNames returns the index set each lift dimension is NAMED by, or ""
// per dimension.
//
// Every operand an operator makearray gathers at the lift's own loops names an
// index set at each position it declares a shape for: `index(u, i, j)` with `u`
// on `[x, y]` says loop `i` runs over `x`. A name counts only when the registry
// declares it with the dimension's extent as its size, which rejects a
// staggered face array (`[x_nodes, y]`, one longer) gathered at the same loops.
// A dimension with no such name, or with two different ones, is "". A loop
// symbol repeated across dimensions (a diagonal gather) names nothing.
// esm-libraries-spec §4.7.5, "Pointwise lift: index sets".
func liftAxisNames(mas []ExprNode, loops []string, extents []int,
	varShapes map[string][]string, sizes map[string]int) []string {
	evidence := make([]map[string]bool, len(loops))
	for d := range evidence {
		evidence[d] = map[string]bool{}
	}
	dimOf := map[string]int{}
	for d, l := range loops {
		if _, seen := dimOf[l]; seen {
			dimOf[l] = -1
		} else {
			dimOf[l] = d
		}
	}
	for _, ma := range mas {
		walkExprNodes(ma, func(n ExprNode) {
			if n.Op != "index" || len(n.Args) == 0 {
				return
			}
			head, ok := n.Args[0].(string)
			if !ok {
				return
			}
			shape, ok := varShapes[head]
			if !ok || len(shape) != len(n.Args)-1 {
				return
			}
			for p, axis := range shape {
				loop := indexArgLoop(n.Args[p+1])
				if loop == "" {
					continue
				}
				d, ok := dimOf[loop]
				if !ok || d < 0 {
					continue
				}
				if size, ok := sizes[axis]; ok && size == extents[d] {
					evidence[d][axis] = true
				}
			}
		})
	}
	out := make([]string, len(loops))
	for d, names := range evidence {
		if len(names) == 1 {
			for name := range names {
				out[d] = name
			}
		}
	}
	return out
}

// liftIndexSets returns the index set of every lift dimension
// (esm-libraries-spec §4.7.5, "Pointwise lift: index sets"), registering a
// synthetic one where needed.
//
// Dimension d (1-based in the name) is, in order: the index set its gathered
// operands name (liftAxisNames); else the only index set the document declares
// (`sizes` maps each declared set to its size; `bySize` groups the declared
// names by size, in declaration order) whose size is the extent; else
// `_liftdim<d>_<extent>`, appended to flat.IndexSets as an interval of that
// size if it is not there yet. Both tables are built once per lift pass.
func liftIndexSets(flat *FlattenedSystem, sizes map[string]int, bySize map[int][]string, mas []ExprNode,
	loops []string, extents []int, varShapes map[string][]string, species string) ([]string, error) {
	named := liftAxisNames(mas, loops, extents, varShapes, sizes)
	axes := make([]string, len(extents))
	for d, extent := range extents {
		if named[d] != "" {
			axes[d] = named[d]
			continue
		}
		if candidates := bySize[extent]; len(candidates) == 1 {
			axes[d] = candidates[0]
			continue
		}
		synthetic := fmt.Sprintf("_liftdim%d_%d", d+1, extent)
		found := false
		for _, is := range flat.IndexSets {
			if is.Name != synthetic {
				continue
			}
			found = true
			if is.Set.Size == nil || *is.Set.Size != extent {
				return nil, &DimensionPromotionError{Message: fmt.Sprintf(
					"flatten: pointwise lift: species %q needs the index set %q of size %d for grid dimension %d, but the document declares %q with a different size",
					species, synthetic, extent, d+1, synthetic)}
			}
		}
		if !found {
			size := extent
			flat.IndexSets = append(flat.IndexSets,
				FlattenedIndexSet{Name: synthetic, Set: IndexSet{Kind: "interval", Size: &size}})
		}
		axes[d] = synthetic
	}
	return axes, nil
}

// liftWholeArrayOps are the ops that restructure a WHOLE array (esm-spec
// §4.3.5). Inside a lifted right-hand side there is no per-cell reading of
// their operands, so an array operand beneath one is refused rather than
// gathered per cell.
var liftWholeArrayOps = map[string]bool{"reshape": true, "transpose": true, "concat": true}

// liftGrid is the grid a lifted equation is rewritten over: its loop
// variables, the index set each loop runs over (positionally parallel to
// loops), and the species being lifted (for diagnostics).
type liftGrid struct {
	loops   []string
	axes    []string
	species string
}

// liftRHSToCell rewrites a scalar (merged reaction + operator) RHS into its
// per-cell form over the lift grid. Each spatial-operator `makearray` becomes
// `index(makearray, loops…)` (its region values already index per cell);
// An array-valued `faq` over named index sets, written out or the value of a
// definition, is read at the cell like a variable over them. Any other `faq` and
// an `index` carry their own indexing and are left untouched, except in the
// expansion of a definition (applied): there the body and filter of a reduction
// and the subscripts of an `index` are read per cell too (esm-spec §9.6.11).
//
// A bare reference to a lifted species becomes `index(species, loops…)`. A
// bare reference to a variable with a declared shape is gathered per cell by
// index-set NAME (esm-spec §4.3.4), never by position (liftGatherShaped): each
// of its axes is read at the loop that runs over that index set, so a `[lev]`
// profile in a `[lon, lat, lev]` lift is `index(p, k)` and a `[lev, lat, lon]`
// field is `index(m, k, j, i)`.
//
// Where the variable sits decides what happens when it shares NO index set
// with the grid. Under an elementwise operator (isElementwiseNode) it must be
// read per cell, so that is an error. As an argument of any other op (a closed
// `fn`, say, whose lookup table is a shaped parameter) it is consumed whole
// under that op's contract and stays bare. The whole-array shape ops
// (`reshape`, `transpose`, `concat`) have no per-cell reading at all, so any
// array operand beneath one is an error.
func liftRHSToCell(expr Expression, arrayvars map[string]bool, varShapes map[string][]string,
	grid liftGrid, elementwise, applied bool) (Expression, error) {
	if s, ok := expr.(string); ok {
		if !arrayvars[s] {
			return s, nil
		}
		if shape, shaped := varShapes[s]; shaped {
			return liftGatherShaped(s, shape, grid, elementwise)
		}
		return ExprNode{Op: "index", Args: indexArgs(s, grid.loops)}, nil
	}
	node, ok := asExprNode(expr)
	if !ok {
		return expr, nil
	}
	applied = applied || node.origin != nil
	switch node.Op {
	case "makearray":
		// Tag the makearray with its loop symbols so an evaluator binds each
		// region's own arange when materializing the field (esm-spec §10.5);
		// otherwise a per-cell gather would read the stencil out of bounds.
		ma := node
		ma.OutputIdx = make([]any, len(grid.loops))
		for i, l := range grid.loops {
			ma.OutputIdx[i] = l
		}
		return ExprNode{Op: "index", Args: indexArgs(ma, grid.loops)}, nil
	case "index":
		if !applied || len(node.Args) == 0 {
			return node, nil
		}
		args := slices.Clone(node.Args)
		for i := 1; i < len(args); i++ {
			var err error
			if args[i], err = liftRHSToCell(args[i], arrayvars, varShapes, grid, true, applied); err != nil {
				return nil, err
			}
		}
		node.Args = args
		return node, nil
	case "faq":
		if axes, produces := producerAxes(node); produces && elementwise {
			return liftGatherShaped(node, axes, grid, elementwise)
		}
		if !applied || !isReduction(node) {
			return node, nil
		}
		free := maps.Clone(arrayvars)
		for name := range expressionBoundNames(node, nil) {
			delete(free, name)
		}
		var err error
		if node.Expr, err = liftRHSToCell(node.Expr, free, varShapes, grid, true, applied); err != nil {
			return nil, err
		}
		node.Filter, err = liftRHSToCell(node.Filter, free, varShapes, grid, true, applied)
		return node, err
	}
	if liftWholeArrayOps[node.Op] {
		if name := firstArrayOperand(node, arrayvars); name != "" {
			return nil, &DimensionPromotionError{Message: fmt.Sprintf(
				"flatten: pointwise lift: %q is an operand of %q in the right-hand side "+
					"of species %q; %q consumes a whole array, so it has no per-cell "+
					"reading on the lifted grid", name, node.Op, grid.species, node.Op)}
		}
		return node, nil
	}
	inner := isElementwiseNode(node)
	out := node
	args := make([]any, len(node.Args))
	for i, a := range node.Args {
		lifted, err := liftRHSToCell(a, arrayvars, varShapes, grid, inner, applied)
		if err != nil {
			return nil, err
		}
		args[i] = lifted
	}
	out.Args = args
	return out, nil
}

// firstArrayOperand is the first bare variable reference in expr (through
// `args`) that names an array operand, or "".
func firstArrayOperand(expr Expression, arrayvars map[string]bool) string {
	if s, ok := expr.(string); ok {
		if arrayvars[s] {
			return s
		}
		return ""
	}
	node, ok := asExprNode(expr)
	if !ok {
		return ""
	}
	for _, a := range node.Args {
		if name := firstArrayOperand(a, arrayvars); name != "" {
			return name
		}
	}
	return ""
}

// liftGatherShaped gathers array, a shaped variable or a `faq`, at the current
// cell of the lift grid, by index-set name (esm-spec §4.3.4).
//
// Each declared axis is read at the loop whose index set it names, so a SUBSET
// of the grid's index sets replicates along the others and a permuted shape
// transposes. A shape identical to the grid's is the positional gather.
//
// Refused, because no per-cell read would be right:
//   - an axis the grid is not shaped over, alongside axes it is (a staggered
//     `[lon, lat, lev_edge]` field), or in elementwise position at all;
//   - a shape that repeats an index set, or a grid that does, where the
//     variable's shape is not the grid's own: there is then no single loop for
//     the repeated name.
//
// A variable sharing no index set with the grid, outside elementwise position,
// stays bare: it is a whole-array argument of the enclosing op.
func liftGatherShaped(array Expression, shape []string, grid liftGrid, elementwise bool) (Expression, error) {
	if slices.Equal(shape, grid.axes) {
		return ExprNode{Op: "index", Args: indexArgs(array, grid.loops)}, nil
	}
	var foreign []string
	for _, a := range shape {
		if !slices.Contains(grid.axes, a) {
			foreign = append(foreign, a)
		}
	}
	if len(foreign) == len(shape) && !elementwise {
		return array, nil
	}
	mismatch := func(why string) error {
		name, named := array.(string)
		if !named {
			name = "a faq"
		}
		return &DimensionPromotionError{Message: fmt.Sprintf(
			"flatten: pointwise lift: %q (shape %v) cannot be read per cell on the grid %v "+
				"that species %q is lifted to: %s (esm-spec §4.3.4)",
			name, shape, grid.axes, grid.species, why)}
	}
	if len(foreign) > 0 {
		return nil, mismatch(fmt.Sprintf("the grid is not shaped over index set %q", foreign[0]))
	}
	args := make([]any, 0, len(shape)+1)
	args = append(args, array)
	for d, axis := range shape {
		if slices.Contains(shape[:d], axis) {
			return nil, mismatch(fmt.Sprintf("index set %q appears twice in its shape", axis))
		}
		p := slices.Index(grid.axes, axis)
		if slices.Contains(grid.axes[p+1:], axis) {
			return nil, mismatch(fmt.Sprintf("the grid runs over index set %q on more than one axis", axis))
		}
		args = append(args, grid.loops[p])
	}
	return ExprNode{Op: "index", Args: args}, nil
}

// indexArgs builds the `index` argument list: the gathered operand followed by
// one loop symbol per dimension.
func indexArgs(head any, loops []string) []any {
	args := make([]any, 0, len(loops)+1)
	args = append(args, head)
	for _, l := range loops {
		args = append(args, l)
	}
	return args
}

// liftTarget is the state a `D(x, t)` left-hand side differentiates, or "".
func liftTarget(lhs Expression) string {
	node, ok := asExprNode(lhs)
	if !ok || node.Op != OpDerivative || len(node.Args) == 0 {
		return ""
	}
	s, _ := node.Args[0].(string)
	return s
}

// topComponent is the top-level component a flattened name belongs to: its
// first dot-separated segment.
func topComponent(name string) string {
	head, _, _ := strings.Cut(name, ".")
	return head
}

// liftAxesResult is one answer of the lift's shape inference: the ordered index
// sets an expression's value spans (empty for a scalar), with ok false when the
// inference cannot decide.
type liftAxesResult struct {
	axes []string
	ok   bool
}

// liftShapes is the lift's shape inference (esm-libraries-spec §4.7.5,
// "Pointwise lift: which states are lifted"): the index sets an expression's
// value spans, under esm-spec §4.3.4.
//
// It is memoized over definitions, so the answer does not depend on the order
// the equations are visited in; a definition cycle is undecided. Names in
// masked read as scalars: the sources of the non-pointwise `variable_map`
// entries into the component being decided.
type liftShapes struct {
	variables map[string]FlattenedVariable
	defs      map[string]Expression
	lifted    map[string][]string
	masked    map[string]bool
	memo      map[string]liftAxesResult
}

func newLiftShapes(variables map[string]FlattenedVariable, defs map[string]Expression,
	lifted map[string][]string, masked map[string]bool) *liftShapes {
	return &liftShapes{variables: variables, defs: defs, lifted: lifted, masked: masked,
		memo: map[string]liftAxesResult{}}
}

// nameAxes is the value axes of a bare reference.
func (s *liftShapes) nameAxes(name string) ([]string, bool) {
	if name == DefaultIndepVar || s.masked[name] {
		return []string{}, true
	}
	if axes, ok := s.lifted[name]; ok {
		return append([]string{}, axes...), true
	}
	if r, ok := s.memo[name]; ok {
		return r.axes, r.ok
	}
	v, ok := s.variables[name]
	if !ok {
		return nil, false
	}
	if v.Shape != nil {
		return append([]string{}, v.Shape...), true
	}
	body, ok := s.defs[name]
	if !ok {
		return []string{}, true
	}
	s.memo[name] = liftAxesResult{}
	axes, decided := s.exprAxes(body)
	s.memo[name] = liftAxesResult{axes: axes, ok: decided}
	return axes, decided
}

// exprAxes is the value axes of an expression.
func (s *liftShapes) exprAxes(expr Expression) ([]string, bool) {
	if _, ok := expr.(bool); ok {
		return []string{}, true
	}
	if _, ok := exprNumber(expr); ok {
		return []string{}, true
	}
	if name, ok := expr.(string); ok {
		return s.nameAxes(name)
	}
	node, ok := asExprNode(expr)
	if !ok {
		return nil, false
	}
	switch {
	case node.Op == "index":
		for _, sub := range node.Args[min(1, len(node.Args)):] {
			if axes, ok := s.exprAxes(sub); !ok || len(axes) != 0 {
				return nil, false
			}
		}
		return []string{}, true
	case node.Op == "faq":
		axes := make([]string, 0, len(node.OutputIdx))
		for _, sym := range node.OutputIdx {
			name, ok := sym.(string)
			if !ok {
				return nil, false
			}
			spec, ok := node.Ranges[name].(map[string]any)
			if !ok {
				return nil, false
			}
			from, ok := spec["from"].(string)
			if !ok {
				return nil, false
			}
			axes = append(axes, from)
		}
		return axes, true
	case node.Op == OpDerivative && (node.Wrt == nil || *node.Wrt == DefaultIndepVar) && len(node.Args) == 1:
		return s.exprAxes(node.Args[0])
	}
	if !isElementwiseNode(node) {
		return nil, false
	}
	out := []string{}
	for _, a := range node.Args {
		axes, ok := s.exprAxes(a)
		if !ok {
			return nil, false
		}
		for _, x := range axes {
			if !slices.Contains(out, x) {
				out = append(out, x)
			}
		}
	}
	return out, true
}

// liftPlan is how one lifted state's equation is rewritten: the index set of
// each grid dimension, their sizes, and, for a state the operator route lifts,
// the loop symbols read off its `makearray` (nil: fresh loops).
type liftPlan struct {
	axes    []string
	extents []int
	loops   []string
}

// applyPointwiseLift is the pointwise spatial lift (esm-spec §10.5;
// esm-libraries-spec §4.7.5, "Pointwise lift: which states are lifted").
//
// A scalar state is a lift candidate when its merged equation carries an
// operator `makearray` (the operator route) or its right-hand side is an array
// under the lift's shape inference (liftShapes). A candidate lifts its whole
// top-level component: every scalar state of that model or reaction system goes
// onto the same grid. Lifting can make further right-hand sides arrays, so the
// search repeats until no new component is lifted. Each lifted equation is
// rewritten into an `faq` over the grid, its array operands read per cell.
//
// A component two candidates put on different grids is refused with
// DimensionPromotionError. A coupling entry with an explicit `lifting` other
// than "pointwise" does not trigger the lift: an `operator_compose` one takes
// its components out of the operator route, and a `variable_map` one reads its
// source as a scalar when deciding its target's component.
func applyPointwiseLift(flat *FlattenedSystem, coupling []CouplingEntry) error {
	nonPointwise := func(l *string) bool { return l != nil && *l != "pointwise" }
	noOperatorRoute := map[string]bool{}
	masks := map[string]map[string]bool{}
	for _, c := range coupling {
		switch cc := c.(type) {
		case OperatorComposeCoupling:
			if nonPointwise(cc.Lifting) {
				for _, s := range cc.Systems {
					noOperatorRoute[topComponent(s)] = true
				}
			}
		case VariableMapCoupling:
			if nonPointwise(cc.Lifting) && cc.To != "" && cc.From != "" {
				comp := topComponent(cc.To)
				if masks[comp] == nil {
					masks[comp] = map[string]bool{}
				}
				masks[comp][cc.From] = true
			}
		}
	}

	stateVars := map[string]FlattenedVariable{}
	for _, v := range flat.StateVariables {
		stateVars[v.Name] = v
	}
	isLiftState := func(name string) bool {
		v, ok := stateVars[name]
		return ok && len(v.Shape) == 0
	}
	defs := map[string]Expression{}
	var defsOrder []string
	for _, eq := range flat.Equations {
		if name, ok := eq.LHS.(string); ok {
			if _, seen := defs[name]; !seen {
				defs[name] = eq.RHS
				defsOrder = append(defsOrder, name)
			}
		}
	}
	observed := map[string]bool{}
	for _, v := range flat.ObservedVariables {
		observed[v.Name] = true
	}
	var states []string
	for _, v := range flat.StateVariables {
		if _, isDef := defs[v.Name]; !isDef && !observed[v.Name] && isLiftState(v.Name) {
			states = append(states, v.Name)
		}
	}
	variables := map[string]FlattenedVariable{}
	for _, table := range [][]FlattenedVariable{flat.Parameters, flat.ObservedVariables, flat.StateVariables} {
		for _, v := range table {
			variables[v.Name] = v
		}
	}
	type tendency struct {
		target string
		eq     FlattenedEquation
	}
	var tendencies []tendency
	for _, eq := range flat.Equations {
		if t := liftTarget(eq.LHS); t != "" && isLiftState(t) {
			tendencies = append(tendencies, tendency{t, eq})
		}
	}

	// Every declared shape: it names the operator route's index sets
	// (liftAxisNames) and gathers an operand per cell by index-set name
	// (liftGatherShaped).
	varShapes := map[string][]string{}
	for _, table := range [][]FlattenedVariable{flat.Parameters, flat.ObservedVariables, flat.StateVariables} {
		for _, v := range table {
			if len(v.Shape) > 0 {
				if _, seen := varShapes[v.Name]; !seen {
					varShapes[v.Name] = append([]string(nil), v.Shape...)
				}
			}
		}
	}
	// The registry as the document declares it, before the lift adds any
	// `_liftdim<d>_<extent>` set: only a declared set is matched by size.
	sizes := map[string]int{}
	bySize := map[int][]string{}
	for _, is := range flat.IndexSets {
		if is.Set.Size != nil {
			sizes[is.Name] = *is.Set.Size
			bySize[*is.Set.Size] = append(bySize[*is.Set.Size], is.Name)
		}
	}

	// The operator route: a scalar state whose merged equation carries an
	// operator makearray. Its grid is read off the makearray.
	operatorRoute := map[string]bool{}
	for _, td := range tendencies {
		if !noOperatorRoute[topComponent(td.target)] && len(collectMakearrays(td.eq.RHS)) > 0 {
			operatorRoute[td.target] = true
		}
	}
	plans := map[string]*liftPlan{}
	for _, td := range tendencies {
		target := td.target
		if _, planned := plans[target]; planned || !operatorRoute[target] {
			continue
		}
		mas := collectMakearrays(td.eq.RHS)
		if len(mas[0].Regions) == 0 {
			continue
		}
		rank := len(mas[0].Regions[0])
		var loops []string
		for _, ma := range mas {
			if loops = detectLiftLoops(ma, operatorRoute, rank); loops != nil {
				break
			}
		}
		if loops == nil {
			return &DimensionPromotionError{Message: fmt.Sprintf(
				"flatten: pointwise lift: could not determine the spatial loop variables for species %q from its operator makearray",
				target)}
		}
		extents := makearrayExtents(mas[0])
		axes, err := liftIndexSets(flat, sizes, bySize, mas, loops, extents, varShapes, target)
		if err != nil {
			return err
		}
		plans[target] = &liftPlan{axes: axes, extents: extents, loops: loops}
	}

	sizeOf := func(axis, state string) (int, error) {
		for _, is := range flat.IndexSets {
			if is.Name == axis && is.Set.Size != nil {
				return *is.Set.Size, nil
			}
		}
		return 0, &DimensionPromotionError{Message: fmt.Sprintf(
			"flatten: pointwise lift: state %q would be lifted onto index set %q, which has no declared size",
			state, axis)}
	}
	sameSet := func(a, b []string) bool {
		for _, x := range a {
			if !slices.Contains(b, x) {
				return false
			}
		}
		for _, x := range b {
			if !slices.Contains(a, x) {
				return false
			}
		}
		return true
	}

	type candidate struct {
		state string
		axes  []string
	}
	twoGrids := func(comp string, first candidate, other candidate) error {
		if sameSet(other.axes, first.axes) {
			return nil
		}
		return &DimensionPromotionError{Message: fmt.Sprintf(
			"flatten: pointwise lift: component %q would be lifted onto two grids: state %q onto %v and state %q onto %v",
			comp, first.state, first.axes, other.state, other.axes)}
	}

	// Operator-route plans, as opposed to the component grid a later pass gives.
	operatorPlans := map[string]bool{}
	for state := range plans {
		operatorPlans[state] = true
	}
	liftedAxes := map[string][]string{}
	liftedComponents := map[string]bool{}

	// candidatesOf finds every candidate of every component wanted accepts, in
	// equation order, each read with the component's own states scalar and
	// every other lifted state at its lift index sets.
	candidatesOf := func(wanted func(comp string) bool) (map[string][]candidate, []string) {
		inference := map[string]*liftShapes{}
		found := map[string][]candidate{}
		var foundOrder []string
		for _, td := range tendencies {
			comp := topComponent(td.target)
			if !wanted(comp) {
				continue
			}
			var axes []string
			if operatorPlans[td.target] {
				axes = plans[td.target].axes
			} else {
				inf, ok := inference[comp]
				if !ok {
					others := map[string][]string{}
					for s, a := range liftedAxes {
						if topComponent(s) != comp {
							others[s] = a
						}
					}
					inf = newLiftShapes(variables, defs, others, masks[comp])
					inference[comp] = inf
				}
				a, decided := inf.exprAxes(td.eq.RHS)
				if !decided || len(a) == 0 {
					continue
				}
				axes = a
			}
			if _, seen := found[comp]; !seen {
				foundOrder = append(foundOrder, comp)
			}
			found[comp] = append(found[comp], candidate{td.target, axes})
		}
		return found, foundOrder
	}

	// Whole-component lift, to a fixpoint.
	// grids holds the candidate that gave each lifted component its grid.
	grids := map[string]candidate{}
	for {
		found, foundOrder := candidatesOf(func(comp string) bool { return !liftedComponents[comp] })
		if len(foundOrder) == 0 {
			break
		}
		for _, comp := range foundOrder {
			candidates := found[comp]
			first, grid := candidates[0].state, candidates[0].axes
			for _, other := range candidates[1:] {
				if err := twoGrids(comp, candidates[0], other); err != nil {
					return err
				}
			}
			for d, a := range grid {
				if slices.Contains(grid[:d], a) {
					return &DimensionPromotionError{Message: fmt.Sprintf(
						"flatten: pointwise lift: state %q would be lifted onto %v, which names one index set twice",
						first, grid)}
				}
			}
			for _, state := range states {
				if topComponent(state) != comp {
					continue
				}
				if _, planned := plans[state]; !planned {
					extents := make([]int, len(grid))
					for d, a := range grid {
						n, err := sizeOf(a, state)
						if err != nil {
							return err
						}
						extents[d] = n
					}
					plans[state] = &liftPlan{axes: append([]string(nil), grid...), extents: extents}
				}
				liftedAxes[state] = plans[state].axes
			}
			liftedComponents[comp] = true
			grids[comp] = candidates[0]
		}
	}
	if len(liftedAxes) == 0 {
		return nil
	}

	// A state can become a candidate only after its component was lifted, when
	// a later pass lifts a component it reads. Search the lifted components'
	// candidates once more with every lift final, so the answer does not depend
	// on which pass lifted what.
	found, foundOrder := candidatesOf(func(comp string) bool { return liftedComponents[comp] })
	for _, comp := range foundOrder {
		for _, other := range found[comp] {
			if err := twoGrids(comp, grids[comp], other); err != nil {
				return err
			}
		}
	}

	// The lifted states live on the lift's index sets: each Shape names them
	// and LiftedShapes records their sizes (esm-libraries-spec §4.7.5).
	for _, state := range states {
		if _, ok := liftedAxes[state]; !ok {
			continue
		}
		plan := plans[state]
		flat.LiftedShapes = append(flat.LiftedShapes, LiftedShape{Name: state, Shape: plan.extents})
		for i := range flat.StateVariables {
			if flat.StateVariables[i].Name == state {
				flat.StateVariables[i].Shape = append([]string(nil), plan.axes...)
			}
		}
	}

	// Operands read per cell: every array on the lifted system — the lifted
	// states, every declared shape, and every unshaped observed whose
	// definition is an array under the lift's shape inference.
	readShapes := map[string][]string{}
	for name, shape := range varShapes {
		readShapes[name] = shape
	}
	for name, axes := range liftedAxes {
		readShapes[name] = axes
	}
	final := newLiftShapes(variables, defs, liftedAxes, nil)
	for _, name := range defsOrder {
		if _, seen := readShapes[name]; seen {
			continue
		}
		if _, ok := variables[name]; !ok {
			continue
		}
		if axes, ok := final.nameAxes(name); ok && len(axes) > 0 {
			readShapes[name] = axes
		}
	}
	arrayvars := make(map[string]bool, len(readShapes))
	for name := range readShapes {
		arrayvars[name] = true
	}

	var out []FlattenedEquation
	for _, eq := range flat.Equations {
		target := liftTarget(eq.LHS)
		if _, ok := liftedAxes[target]; target == "" || !ok {
			out = append(out, eq)
			continue
		}
		plan := plans[target]
		loops := plan.loops
		if loops == nil {
			loops = freshLoops([]Expression{eq.LHS, eq.RHS}, len(plan.axes))
		}
		rank := len(plan.axes)
		ranges := make(map[string]any, rank)
		outputIdx := make([]any, rank)
		for d := 0; d < rank; d++ {
			ranges[loops[d]] = map[string]any{"from": plan.axes[d]}
			outputIdx[d] = loops[d]
		}

		// Per-cell indexing applies inside each contribution; the `faq` wrapper
		// goes around their sum (§4.7.5 provenance table).
		in := eq.contributionList()
		contributions := make([]Contribution, len(in))
		grid := liftGrid{loops: loops, axes: plan.axes, species: target}
		for k, c := range in {
			lifted, err := liftRHSToCell(c.Expr, arrayvars, readShapes, grid, true, false)
			if err != nil {
				return err
			}
			contributions[k] = Contribution{Expr: lifted, Origins: c.Origins}
		}
		wrt := DefaultIndepVar
		idxSpecies := ExprNode{Op: "index", Args: indexArgs(target, loops)}
		out = append(out, FlattenedEquation{
			LHS: ExprNode{
				Op: "faq", OutputIdx: outputIdx, Ranges: ranges, Args: []any{},
				Expr: ExprNode{Op: OpDerivative, Args: []any{idxSpecies}, Wrt: &wrt},
			},
			RHS: ExprNode{
				Op: "faq", OutputIdx: outputIdx, Ranges: ranges, Args: []any{},
				Expr: foldContributions(contributions),
			},
			SourceSystem:  eq.SourceSystem,
			Contributions: contributions,
			Lifted:        true,
		})
	}
	flat.Equations = out
	return nil
}

// ============================================================================
// The merged expression-template registry (esm-spec §9.6.4 rule 7, §10.7)
// ============================================================================

// mergedTemplateRegistry is the MERGED expression-template registry of the
// flattened representation (esm-spec §9.6.4 rule 7, §10.7; esm-libraries-spec
// §4.7.5 steps 2 and 4), over every component's carried block in DOCUMENT
// order (models as the file declares them, then reaction systems):
//
//  1. CLOSE, THEN MERGE. Every component's bodies (models and reaction
//     systems alike) are closed first (tplExplicitFree): a body's free names
//     become explicit trailing parameters, which each reference binds in its
//     own site's scope. A body is never component-scoped: its free names are
//     read in the scope of the subsystem that owns the reference, so one
//     closed definition serves every owner whose body is the same.
//  2. MERGE (mergeFlatRegistry): deep-equal same-name entries are kept once
//     under the bare name; a colliding name keeps one entry per distinct
//     definition, named after its first owner, and the collision propagates
//     along the reference DAG (registryCollisionNames).
//
// This binding expands every reference at load (Expand-at-build), so no
// reference site survives into flatten; the registry still carries the closed
// bodies. `match` rules are excluded: only match-less templates are
// referenceable (§9.6.2).
func mergedTemplateRegistry(file *ESMFile) []FlattenedTemplate {
	if len(file.componentTemplates) == 0 {
		return nil
	}

	// Document order: models as the file declares them, then reaction systems,
	// then any component key the typed file no longer holds.
	var orderedKeysList []string
	seenKey := map[string]bool{}
	addKey := func(k string) {
		if !seenKey[k] {
			seenKey[k] = true
			orderedKeysList = append(orderedKeysList, k)
		}
	}
	for _, n := range orderedKeys(file.Models, file.declarationOrder("/models")) {
		addKey("models." + n)
	}
	for _, n := range orderedKeys(file.ReactionSystems, file.declarationOrder("/reaction_systems")) {
		addKey("reaction_systems." + n)
	}
	for _, k := range sortedKeys(file.componentTemplates) {
		addKey(k)
	}

	var blocks []registryBlock
	for _, compKey := range orderedKeysList {
		block, ok := file.componentTemplates[compKey]
		if !ok || block == nil {
			continue
		}
		_, cname, _ := strings.Cut(compKey, ".")
		matchless := newOrderedMap()
		for _, tname := range block.keys {
			decl := block.get(tname)
			if dm, ok := decl.(map[string]any); ok && declHasMatch(dm) {
				continue // match rules are not referenceable, so not merged
			}
			matchless.set(tname, decl)
		}
		closed, _ := tplExplicitFree(matchless)
		blocks = append(blocks, registryBlock{path: cname, block: closed})
	}
	merged, _ := mergeFlatRegistry(blocks)
	if merged.len() == 0 {
		return nil
	}
	out := make([]FlattenedTemplate, 0, len(merged.keys))
	for _, name := range merged.keys {
		out = append(out, FlattenedTemplate{Name: name, Declaration: merged.get(name)})
	}
	return out
}

// exprBinderNames returns the loop symbols a raw aggregate node binds — its
// `output_idx` entries and its `ranges` keys.
func exprBinderNames(node map[string]any) []string {
	var names []string
	if idx, ok := node["output_idx"].([]any); ok {
		for _, s := range idx {
			if name, ok := s.(string); ok {
				names = append(names, name)
			}
		}
	}
	if rng, ok := node["ranges"].(map[string]any); ok {
		names = append(names, sortedKeys(rng)...)
	}
	return names
}
