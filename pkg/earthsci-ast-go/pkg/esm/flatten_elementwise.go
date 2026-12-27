package esm

import (
	"fmt"
	"slices"
)

// Elementwise application of a definition over array arguments (esm-spec
// §9.6.11), written into the flattened equations.
//
// A definition written for scalar inputs (the `lib/interp.esm` lookups are the
// motivating case) reads a scalar-role parameter inside a reduction body (a
// `faq` with no output index) or an `index` subscript. Bound to an array, the
// substituted expansion reads a whole array where the body needs one value.
// §9.6.11 gives the application its elementwise meaning: it is evaluated once
// per element of the array argument.
//
// The rule applies to applications only, which the load marks
// (templateOrigin). An equation `x = rhs` whose right-hand side holds, in
// elementwise position, an application that reads an array in a value position
// becomes a `faq` over the result's index sets, and a field initial condition
// `ic(x)` one over the index sets x declares. The body is the right-hand side
// with each such read, and each array read outside the applications in
// elementwise position, gathered at the cell, aligned by index-set name
// (§4.3.4). The Python (elementwise_lift.py), TypeScript (elementwise-lift.ts)
// and Rust (elementwise_lift.rs) bindings decide the same shapes the same way.

// valueRead is an operand visitValuePositions reports: a variable, or an
// array-valued `faq`, whose name is empty and whose axes are its index sets.
// applied says the application is elementwise in the operand if it is an array.
type valueRead struct {
	name    string
	axes    []string
	applied bool
}

func (r valueRead) shape(shapes map[string][]string) []string {
	if r.name != "" {
		return shapes[r.name]
	}
	return r.axes
}

func isReduction(node ExprNode) bool {
	return node.Op == "faq" &&
		!slices.ContainsFunc(node.OutputIdx, func(s any) bool { _, ok := s.(string); return ok })
}

// producerAxes is the index sets of an array-valued `faq` whose every output
// index ranges over a whole one; false for any other node.
func producerAxes(node ExprNode) ([]string, bool) {
	if node.Op != "faq" || isReduction(node) {
		return nil, false
	}
	var axes []string
	for _, symbol := range node.OutputIdx {
		name, _ := symbol.(string)
		from := rangeFromName(node.Ranges[name])
		if from == "" || len(rangeParents(node.Ranges[name])) > 0 {
			return nil, false
		}
		axes = append(axes, from)
	}
	return axes, true
}

// isIntervalProducer reports whether node is an array-valued `faq` with an output
// index over an inline interval (dense or stepped, whatever part of an index set
// it covers) or a singleton `1`, so that it does not name an index set for each
// axis (esm-spec §4.3.4 rule 2).
func isIntervalProducer(node ExprNode) bool {
	if node.Op != "faq" || isReduction(node) {
		return false
	}
	return slices.ContainsFunc(node.OutputIdx, func(symbol any) bool {
		name, named := symbol.(string)
		spec, ranged := node.Ranges[name]
		return !named || ranged && rangeFromName(spec) == ""
	})
}

// rangeParents is the `of` parents of a range over an index set.
func rangeParents(spec any) []string {
	m, _ := spec.(map[string]any)
	switch of := m["of"].(type) {
	case []string:
		return of
	case []any:
		var out []string
		for _, p := range of {
			if name, ok := p.(string); ok {
				out = append(out, name)
			}
		}
		return out
	}
	return nil
}

// visitValuePositions visits every value position of expr (esm-spec §9.6.11).
// Outside an application those are the operands of elementwise operators, the
// positions the per-cell reading commutes with. Inside one they are also the
// body and filter of a reduction `faq` and the subscripts of an `index`, where
// the definition reads its scalar-role parameters. depth is 0 outside, 1 inside,
// and 2 below such a reduction or subscript, where only one value fits.
//
// onRead is called for every bare name and every array-valued `faq`. At depth 1
// the latter counts as applied only when an argument put it there: one the body
// computes itself, over an array it reads whole, does not. onAnonymous (when not nil) is called
// for an anonymous array (a `const` array literal, a `reshape` result) in a
// value position inside an application, and for a `faq` over an inline interval
// (isIntervalProducer) that an argument put there. An `index` base and every operand an op
// consumes whole are array positions, not visited.
func visitValuePositions(expr Expression, bound map[string]bool, depth int, onRead func(valueRead), onAnonymous func(op string)) {
	if name, ok := expr.(string); ok {
		if !bound[name] {
			onRead(valueRead{name: name, applied: depth > 0})
		}
		return
	}
	node, ok := asExprNode(expr)
	if !ok {
		return
	}
	if depth == 0 && node.origin != nil {
		depth = 1
	}
	axes, produces := producerAxes(node)
	switch {
	case produces:
		onRead(valueRead{axes: axes, applied: depth == 2 || (depth == 1 && node.argument)})
	case isIntervalProducer(node):
		if depth > 0 && node.argument && onAnonymous != nil {
			onAnonymous(node.Op)
		}
	case node.Op == "index":
		if depth > 0 && len(node.Args) > 0 {
			for _, a := range node.Args[1:] {
				visitValuePositions(a, bound, 2, onRead, onAnonymous)
			}
		}
	case node.Op == "faq":
		if depth > 0 && isReduction(node) {
			inner := expressionBoundNames(node, bound)
			visitValuePositions(node.Expr, inner, 2, onRead, onAnonymous)
			visitValuePositions(node.Filter, inner, 2, onRead, onAnonymous)
		}
	case node.Op == "const" || node.Op == "reshape":
		_, literal := node.Value.([]any)
		if depth > 0 && onAnonymous != nil && (node.Op == "reshape" || literal) {
			onAnonymous(node.Op)
		}
	case isElementwiseNode(node):
		for i, a := range node.Args {
			at := depth
			if at == 0 && node.applied.operand(i) != nil {
				at = 1
			}
			visitValuePositions(a, bound, at, onRead, onAnonymous)
		}
	}
}

// readsOf is every operand of a right-hand side in a value position. An
// application that reads an anonymous array there is refused: it has no index
// sets, so nothing says which element each cell reads. applied is not nil when
// rhs itself is a bare name an application expanded to.
func readsOf(rhs Expression, applied *templateOrigin) ([]valueRead, error) {
	var reads []valueRead
	var err error
	depth := 0
	if applied != nil {
		depth = 1
	}
	visitValuePositions(rhs, nil, depth, func(r valueRead) { reads = append(reads, r) }, func(op string) {
		err = fmt.Errorf("an application reads an anonymous array (`%s`)", op)
	})
	return reads, err
}

// unionAxes is the union of the operands' index sets in order of first
// appearance (esm-spec §4.3.4, "An undeclared result takes the union"). The one
// operand shape there is keeps an index set it repeats.
func unionAxes(reads []valueRead, shapes map[string][]string) []string {
	var found [][]string
	for _, r := range reads {
		if shape := r.shape(shapes); len(shape) > 0 {
			found = append(found, shape)
		}
	}
	if len(found) > 0 && !slices.ContainsFunc(found, func(s []string) bool { return !slices.Equal(s, found[0]) }) {
		return found[0]
	}
	var out []string
	for _, shape := range found {
		for _, axis := range shape {
			if !slices.Contains(out, axis) {
				out = append(out, axis)
			}
		}
	}
	return out
}

// isElementwiseApplication reports whether an application reads an array in a
// value position.
func isElementwiseApplication(reads []valueRead, shapes map[string][]string) bool {
	return slices.ContainsFunc(reads, func(r valueRead) bool { return r.applied && len(r.shape(shapes)) > 0 })
}

// freshLoops is `_p0 … _p{n-1}`, each with one more `_` prefixed until none is a
// name exprs read or bind in any field (esm-spec §9.6.11): a variable, a loop
// symbol, a `ranges` key, an `of` parent, an `integral`'s `var`, a `wrt` or a
// `dim`.
func freshLoops(exprs []Expression, n int) []string {
	used := map[string]bool{}
	var collect func(Expression)
	collect = func(e Expression) {
		if s, ok := e.(string); ok {
			used[s] = true
			return
		}
		node, ok := asExprNode(e)
		if !ok {
			return
		}
		for name := range expressionBoundNames(node, nil) {
			used[name] = true
		}
		for _, spec := range node.Ranges {
			for _, parent := range rangeParents(spec) {
				used[parent] = true
			}
		}
		for _, name := range []*string{node.Wrt, node.Dim} {
			if name != nil {
				used[*name] = true
			}
		}
		for _, c := range exprRefChildren(node) {
			collect(c.Child)
		}
	}
	for _, e := range exprs {
		collect(e)
	}
	for prefix := "_p"; ; prefix = "_" + prefix {
		loops := make([]string, n)
		for d := range loops {
			loops[d] = fmt.Sprintf("%s%d", prefix, d)
		}
		if !slices.ContainsFunc(loops, func(loop string) bool { return used[loop] }) {
			return loops
		}
	}
}

// cellLift is one lift: the result's index sets and the loop over each.
type cellLift struct {
	axes, loops []string
	shapes      map[string][]string
}

// liftOver is rhs lifted over axes: a `faq` over them of rhs read at the cell.
// applied is as for readsOf.
func liftOver(rhs Expression, applied *templateOrigin, axes []string, shapes map[string][]string) (Expression, error) {
	for d, axis := range axes {
		if slices.Contains(axes[:d], axis) {
			return nil, fmt.Errorf("the result names index set %q twice", axis)
		}
	}
	l := cellLift{axes: axes, loops: freshLoops([]Expression{rhs}, len(axes)), shapes: shapes}
	if err := l.checkDead(applied); err != nil {
		return nil, err
	}
	body, err := l.read(rhs, nil, false)
	if err != nil {
		return nil, err
	}
	out := ExprNode{Op: "faq", Args: []any{}, Expr: body, Ranges: map[string]any{}}
	for d, loop := range l.loops {
		out.OutputIdx = append(out.OutputIdx, loop)
		out.Ranges[loop] = map[string]any{"from": axes[d]}
	}
	return out, nil
}

// loopsOf is the loops that read an operand of the given shape at the cell.
func (l cellLift) loopsOf(shape []string) ([]any, error) {
	out := make([]any, len(shape))
	for d, axis := range shape {
		at := slices.Index(l.axes, axis)
		if at < 0 || slices.Contains(shape[:d], axis) {
			return nil, fmt.Errorf("an operand is not read once on index set %q", axis)
		}
		out[d] = l.loops[at]
	}
	return out, nil
}

// checkDead refuses an application whose unread parameter binds an array the
// lift cannot read at the cell: the expansion dropped that binding, but it is
// read there like every scalar-role one, so its index sets must be among the
// result's.
func (l cellLift) checkDead(origin *templateOrigin) error {
	if origin == nil {
		return nil
	}
	for _, shape := range origin.Dead {
		if _, err := l.loopsOf(shape); err != nil {
			return err
		}
	}
	return nil
}

func (l cellLift) gather(array Expression, shape []string) (Expression, error) {
	loops, err := l.loopsOf(shape)
	if err != nil {
		return nil, err
	}
	return ExprNode{Op: "index", Args: append([]any{array}, loops...)}, nil
}

// read is expr with every array visitValuePositions reports gathered at the
// loops its index sets name.
func (l cellLift) read(expr Expression, bound map[string]bool, inside bool) (Expression, error) {
	if name, ok := expr.(string); ok {
		if shape := l.shapes[name]; len(shape) > 0 && !bound[name] {
			return l.gather(expr, shape)
		}
		return expr, nil
	}
	node, ok := asExprNode(expr)
	if !ok {
		return expr, nil
	}
	inside = inside || node.origin != nil
	err := l.checkDead(node.origin)
	if err != nil {
		return nil, err
	}
	readAll := func(args []any, inside bool) []any {
		out := make([]any, len(args))
		for i, a := range args {
			if err == nil {
				out[i], err = l.read(a, bound, inside)
			}
		}
		return out
	}
	axes, produces := producerAxes(node)
	switch {
	case produces:
		return l.gather(expr, axes)
	case node.Op == "index":
		if !inside || len(node.Args) == 0 {
			return expr, nil
		}
		node.Args = append([]any{node.Args[0]}, readAll(node.Args[1:], true)...)
	case node.Op == "faq":
		if !inside || !isReduction(node) {
			return expr, nil
		}
		inner := expressionBoundNames(node, bound)
		if node.Expr, err = l.read(node.Expr, inner, true); err == nil {
			node.Filter, err = l.read(node.Filter, inner, true)
		}
	case isElementwiseNode(node):
		for _, origin := range node.applied {
			if err := l.checkDead(origin); err != nil {
				return nil, err
			}
		}
		node.Args, node.applied = readAll(node.Args, inside), nil
	default:
		return expr, nil
	}
	if err != nil {
		return nil, err
	}
	return node, nil
}

// inferDefinedShapes gives each name of defs whose definition reads an array the
// union of what it reads (esm-spec §4.3.4), each after every definition it
// reads. On a cycle of definitions the one that closes it is read as unshaped.
func inferDefinedShapes(shapes map[string][]string, defs map[string][]valueRead, order []string) {
	done := map[string]bool{}
	var resolve func(name string)
	resolve = func(name string) {
		reads, defined := defs[name]
		if !defined || done[name] {
			return
		}
		done[name] = true
		for _, r := range reads {
			resolve(r.name)
		}
		if axes := unionAxes(reads, shapes); len(axes) > 0 {
			shapes[name] = axes
		}
	}
	for _, name := range order {
		resolve(name)
	}
}

// liftElementwiseApplications is Flatten's last step (esm-spec §9.6.11, "A
// flattened system keeps its applications' meaning on the wire"): write the lift
// into the equations and field initial conditions. No declaration changes: a
// variable declared without a `shape` keeps none, and one declared `shape: []`
// is a scalar whose equation is never lifted. A lifted equation's contributions
// collapse into the one `faq`, their origins united. When the lift refuses any
// right-hand side, every equation is left as written, for a build to refuse with
// `array_shape_mismatch`.
func liftElementwiseApplications(flat *FlattenedSystem) {
	declared := map[string][]string{}
	shapes := map[string][]string{}
	for _, group := range [][]FlattenedVariable{flat.Parameters, flat.StateVariables, flat.ObservedVariables} {
		for _, v := range group {
			if v.Shape != nil {
				declared[v.Name] = v.Shape
			}
			if len(v.Shape) > 0 {
				shapes[v.Name] = v.Shape
			}
		}
	}
	equations, ics, err := elementwiseLifts(flat, declared, shapes)
	if err == nil {
		for i, rhs := range equations {
			origins := unionOrigins(flat.Equations[i].Contributions)
			flat.Equations[i].RHS = rhs
			flat.Equations[i].Contributions = []Contribution{{Expr: rhs, Origins: origins}}
		}
		for i, rhs := range ics {
			flat.FieldICs[i].Expr = rhs
		}
	}
}

// elementwiseLifts is the lifted right-hand side of each equation and field
// initial condition the lift rewrites, by position.
func elementwiseLifts(flat *FlattenedSystem, declared, shapes map[string][]string) (equations, ics map[int]Expression, err error) {
	reads := make([][]valueRead, len(flat.Equations))
	defs := map[string][]valueRead{}
	var order []string
	for i, eq := range flat.Equations {
		if reads[i], err = readsOf(eq.RHS, eq.applied["rhs"]); err != nil {
			return nil, nil, err
		}
		name, bare := eq.LHS.(string)
		_, shaped := declared[name]
		if _, seen := defs[name]; bare && !shaped && !seen {
			defs[name] = reads[i]
			order = append(order, name)
		}
	}
	icReads := make([][]valueRead, len(flat.FieldICs))
	for i, ic := range flat.FieldICs {
		if icReads[i], err = readsOf(ic.Expr, ic.applied); err != nil {
			return nil, nil, err
		}
	}
	inferDefinedShapes(shapes, defs, order)

	equations = map[int]Expression{}
	for i, eq := range flat.Equations {
		if !isElementwiseApplication(reads[i], shapes) {
			continue
		}
		name, defines := eq.LHS.(string)
		if !defines {
			name = structuralDerivativeTarget(eq.LHS)
		}
		axes, shaped := declared[name]
		// A state takes no shape from its derivative here: that is the
		// pointwise lift's.
		if defines && !shaped {
			axes = unionAxes(reads[i], shapes)
		}
		if len(axes) == 0 {
			continue
		}
		if equations[i], err = liftOver(eq.RHS, eq.applied["rhs"], axes, shapes); err != nil {
			return nil, nil, err
		}
	}
	ics = map[int]Expression{}
	for i, ic := range flat.FieldICs {
		axes := declared[ic.State]
		if len(axes) == 0 || !isElementwiseApplication(icReads[i], shapes) {
			continue
		}
		if ics[i], err = liftOver(ic.Expr, ic.applied, axes, shapes); err != nil {
			return nil, nil, err
		}
	}
	return equations, ics, nil
}
