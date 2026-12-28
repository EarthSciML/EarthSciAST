package esm

import (
	"container/heap"
	"fmt"
	"maps"
	"slices"
	"strconv"
	"strings"
	"unicode"
)

const mountLiftField = "lift_over"

// mountLiftHost is the mounting document's own axes and metaparameter scope.
// The early loader has raw declarations, while ResolveSubsystemRefs uses the
// axes of an already-decoded file. Neither uses the staged mount registry.
type mountLiftHost struct {
	raw    map[string]any
	typed  map[string]IndexSet
	meta   map[string]int64
	lifted map[string]bool
}

func (h mountLiftHost) declares(axis string) bool {
	_, raw := h.raw[axis]
	_, typed := h.typed[axis]
	return raw || typed
}

func (h mountLiftHost) size(axis string) any {
	if raw, ok := h.raw[axis]; ok {
		decl, _ := foldMountContribution(raw, h.meta).(map[string]any)
		return decl["size"]
	}
	if s, ok := h.typed[axis]; ok {
		if s.Size != nil {
			return *s.Size
		}
		if value, err := evalMetaExpr(s.SizeExpr, h.meta, "index set size"); err == nil {
			return value
		}
		return s.SizeExpr
	}
	return nil
}

func readMountLiftAxes(raw any, label string) ([]string, error) {
	bad := func(reason string) error {
		return newETErr(CodeLiftOverInvalid, label+": `lift_over` "+reason+" (esm-spec §4.7)")
	}
	items, ok := raw.([]any)
	if !ok || len(items) == 0 {
		return nil, bad("must be a non-empty array of index-set names")
	}
	axes := make([]string, 0, len(items))
	for _, item := range items {
		name, ok := item.(string)
		if !ok || name == "" {
			return nil, bad("must hold only non-empty index-set names")
		}
		if slices.Contains(axes, name) {
			return nil, bad(fmt.Sprintf("names index set %q twice", name))
		}
		axes = append(axes, name)
	}
	return axes, nil
}

// validateMountLiftAxes also covers LoadString/LoadDocument, which preserve
// valid unresolved refs for an explicit ResolveSubsystemRefs call.
func validateMountLiftAxes(view map[string]any) error {
	var walk func(map[string]any, string) error
	walk = func(system map[string]any, path string) error {
		if _, ref := system["ref"].(string); ref {
			if raw, present := system[mountLiftField]; present {
				if _, err := readMountLiftAxes(raw, path); err != nil {
					return withETPath(err, path)
				}
			}
		}
		subs, _ := system["subsystems"].(map[string]any)
		for _, name := range sortedKeys(subs) {
			sub, _ := subs[name].(map[string]any)
			if err := walk(sub, path+"/subsystems/"+escapeJSONPointerSegment(name)); err != nil {
				return err
			}
		}
		return nil
	}
	for _, section := range templateComponentKinds {
		systems, _ := view[section].(map[string]any)
		for _, name := range sortedKeys(systems) {
			system, _ := systems[name].(map[string]any)
			if err := walk(system, "/"+section+"/"+name); err != nil {
				return err
			}
		}
	}
	return nil
}

type mountLiftEquation struct {
	raw   map[string]any
	scope string
}

type mountLiftVariables map[string][]string

func (v mountLiftVariables) resolve(scope, name string) (string, bool) {
	for {
		key := scopedName(scope, name)
		if _, ok := v[key]; ok {
			return key, true
		}
		if scope == "" {
			return "", false
		}
		last := strings.LastIndexByte(scope, '.')
		scope = scope[:max(last, 0)]
	}
}

func liftStrings(raw any) []string {
	items, _ := raw.([]any)
	out := make([]string, 0, len(items))
	for _, item := range items {
		if name, ok := item.(string); ok {
			out = append(out, name)
		}
	}
	return out
}

func liftJSONStrings(names []string) []any {
	out := make([]any, len(names))
	for i, name := range names {
		out[i] = name
	}
	return out
}

func mountLiftTarget(raw, rhs any) (name string, derivative bool) {
	if name, ok := raw.(string); ok {
		return name, false
	}
	lhs, _ := raw.(map[string]any)
	args, _ := lhs["args"].([]any)
	if lhs["op"] == "index" && len(args) > 1 {
		query, _ := rhs.(map[string]any)
		output, _ := query["output_idx"].([]any)
		if query["op"] == "faq" && len(output) == len(args)-1 {
			for i, symbol := range output {
				loop, outputIsString := symbol.(string)
				subscript, subscriptIsString := args[i+1].(string)
				if !outputIsString || !subscriptIsString || loop != subscript {
					return "", false
				}
			}
			name, _ = args[0].(string)
			return name, false
		}
	}
	if len(args) != 1 {
		return "", false
	}
	name, _ = args[0].(string)
	switch lhs["op"] {
	case "ic":
		return name, false
	case "D":
		wrt, _ := lhs["wrt"].(string)
		if wrt == "" || wrt == "t" {
			return name, true
		}
	}
	return "", false
}

func liftRangeAxis(faq map[string]any, loop string) string {
	ranges, _ := faq["ranges"].(map[string]any)
	spec, _ := ranges[loop].(map[string]any)
	axis, _ := spec["from"].(string)
	return axis
}

func liftNames(raw any, seen map[string]bool) {
	switch node := raw.(type) {
	case string:
		seen[node] = true
	case []any:
		for _, item := range node {
			liftNames(item, seen)
		}
	case map[string]any:
		if ranges, ok := node["ranges"].(map[string]any); ok {
			for loop := range ranges {
				seen[loop] = true
			}
		}
		for _, item := range node {
			liftNames(item, seen)
		}
	}
}

func liftRawLoops(seen map[string]bool, n int) []string {
	loops := make([]string, n)
	for prefix := "_p"; ; prefix = "_" + prefix {
		for i := range loops {
			loops[i] = prefix + strconv.Itoa(i)
		}
		if !slices.ContainsFunc(loops, func(name string) bool { return seen[name] }) {
			return loops
		}
	}
}

type mountLift struct {
	host      mountLiftHost
	axes      []string
	shapes    mountLiftVariables
	indexSets map[string]any
	label     string
	// stored is for an operator model's equations read for one state (esm-spec
	// §6.4, "Axes of `_var`"): the axes of each name that has some of `axes`, in
	// the order its array has them. Every other name is read on its own axes. It
	// is nil in a mounted component, whose variables all have the axes in front.
	stored map[string][]string
	// foreign is those of stored that another component declares. A gather of
	// one has a subscript for every axis, and stands as authored.
	foreign         map[string]bool
	placeholderRank int
}

// place gives one item for each axis of key's lifted array, in its order, from
// one for each lift axis and one for each axis key has in the component.
func (l mountLift) place(key string, lifted, own []any) ([]any, error) {
	if l.stored == nil {
		return slices.Concat(lifted, own), nil
	}
	axes, ok := l.stored[key]
	if !ok {
		return own, nil
	}
	shape := l.shapes[key]
	if len(own) != len(shape) {
		return nil, l.unsupported("cannot read %q, which has the axes %v here, with %d subscripts", key, shape, len(own))
	}
	taken := make([]bool, len(own))
	out := make([]any, len(axes))
	for i, axis := range axes {
		if added := slices.Index(l.axes, axis); added >= 0 {
			out[i] = lifted[added]
			continue
		}
		for j := range own {
			if !taken[j] && shape[j] == axis {
				out[i], taken[j] = own[j], true
				break
			}
		}
	}
	return out, nil
}

// replicate is an array default of key with a copy for every cell of the lift
// axes, the first axis outermost.
func (l mountLift) replicate(value any, key string) (any, error) {
	for i := len(l.axes) - 1; i >= 0; i-- {
		axis := l.axes[i]
		count, ok := asInt64Strict(l.host.size(axis))
		if !ok || count < 0 || int64(int(count)) != count {
			return nil, l.unsupported("cannot replicate the array default of %q over index set %q without a folded integer size", key, axis)
		}
		items := make([]any, int(count))
		for j := range items {
			items[j] = value
		}
		value = items
	}
	return value, nil
}

// applyMountLiftOver runs on the extracted component after its own load and
// edge renaming. It leaves ordinary shaped declarations and equations behind.
func applyMountLiftOver(component map[string]any, axes []string, leafAxes map[string]any, host mountLiftHost, label, name string) error {
	for _, axis := range axes {
		if _, exists := leafAxes[axis]; exists {
			return newETErr(CodeLiftOverInvalid, fmt.Sprintf("%s: `lift_over` names index set %q, which the mounted component already runs over (esm-spec §4.7)", label, axis))
		}
	}
	for _, axis := range axes {
		if !host.declares(axis) {
			return newETErr(CodeUndefinedIndexSet, fmt.Sprintf("%s: `lift_over` names index set %q, which the mounting document does not declare (esm-spec §4.7)", label, axis))
		}
	}
	// References must expose their array-role reads to the cell rewrite.
	expandDocument(map[string]any{"models": map[string]any{"lift": component}})
	lift := mountLift{host: host, axes: axes, shapes: mountLiftVariables{}, indexSets: leafAxes, label: label}
	var equations []mountLiftEquation
	collectMountLift(component, "", lift.shapes, &equations)
	if err := refuseLiftedReads(component, name, host.lifted); err != nil {
		return err
	}
	lift.inferShapes(equations)
	return lift.system(component, "")
}

func collectMountLift(system map[string]any, scope string, shapes mountLiftVariables, equations *[]mountLiftEquation) {
	if placeholder, ok := system["placeholder"].(map[string]any); ok {
		// `_var` has the shape its declaration gives it (esm-spec §6.4).
		shapes[scopedName(scope, operatorPlaceholderVar)] = liftStrings(placeholder["shape"])
	}
	vars, _ := system["variables"].(map[string]any)
	for name, raw := range vars {
		decl, _ := raw.(map[string]any)
		var shape []string
		if _, specified := decl["shape"].([]any); specified {
			shape = liftStrings(decl["shape"])
		}
		shapes[scopedName(scope, name)] = shape
	}
	eqs, _ := system["equations"].([]any)
	for _, raw := range eqs {
		if eq, ok := raw.(map[string]any); ok {
			*equations = append(*equations, mountLiftEquation{eq, scope})
		}
	}
	subs, _ := system["subsystems"].(map[string]any)
	for _, name := range sortedKeys(subs) {
		sub, _ := subs[name].(map[string]any)
		collectMountLift(sub, scopedName(scope, name), shapes, equations)
	}
}

// siblingShapes gives the shape of each variable of a component that is not
// lifted. Its equations may still hold operator references: each is reduced to
// what its shape depends on before the shapes are inferred.
func siblingShapes(component map[string]any) mountLiftVariables {
	lift := mountLift{shapes: mountLiftVariables{}}
	var equations, undeclared []mountLiftEquation
	collectMountLift(component, "", lift.shapes, &equations)
	operators, _ := component["operators"].(map[string]any)
	definitions := spanDefinitions{operators, map[string]*spanReads{}}
	for _, eq := range equations {
		target, _ := mountLiftTarget(eq.raw["lhs"], eq.raw["rhs"])
		if key, ok := lift.shapes.resolve(eq.scope, target); !ok || lift.shapes[key] != nil {
			continue
		}
		var reads spanReads
		definitions.collect(eq.raw["rhs"], &reads)
		undeclared = append(undeclared, mountLiftEquation{map[string]any{"lhs": target, "rhs": reads.expression()}, eq.scope})
	}
	lift.inferShapes(undeclared)
	return lift.shapes
}

// spanReads is what the shape of an expression depends on: the names whose
// shapes it takes, and the index sets its `faq`s range over. An empty axis
// leaves the shape unknown.
type spanReads struct {
	names, axes spanReadSet
}

// A free read from a nested definition is outside the caller's bindings.
type spanRead struct {
	name string
	free bool
}

type spanReadSet struct {
	ordered []spanRead
	seen    map[spanRead]bool
}

func (s *spanReadSet) add(read spanRead) {
	if s.seen == nil {
		s.seen = map[spanRead]bool{}
	}
	if !s.seen[read] {
		s.seen[read] = true
		s.ordered = append(s.ordered, read)
	}
}

func addName(names *[]string, name string) {
	if !slices.Contains(*names, name) {
		*names = append(*names, name)
	}
}

// expression is an expression with the same span, without references.
func (r spanReads) expression() map[string]any {
	ranges := map[string]any{}
	loops := make([]any, len(r.axes.ordered))
	for i, axis := range r.axes.ordered {
		loop := strconv.Itoa(i)
		loops[i], ranges[loop] = loop, map[string]any{"from": axis.name}
	}
	args := make([]any, 0, len(r.names.ordered)+1)
	for _, read := range r.names.ordered {
		args = append(args, read.name)
	}
	args = append(args, map[string]any{"op": "faq", "output_idx": loops, "ranges": ranges})
	return map[string]any{"op": "+", "args": args}
}

// spanDefinitions collects each definition's reads once, in terms of its
// parameters, so the work does not grow with the number of calls that reach it.
type spanDefinitions struct {
	operators map[string]any
	reads     map[string]*spanReads
}

func (d spanDefinitions) of(name string) *spanReads {
	if reads, ok := d.reads[name]; ok {
		return reads
	}
	// A definition that reaches itself has no known shape.
	d.reads[name] = &spanReads{}
	d.reads[name].axes.add(spanRead{free: true})
	decl, _ := d.operators[name].(map[string]any)
	reads := &spanReads{}
	d.collect(decl["body"], reads)
	d.reads[name] = reads
	return reads
}

// collect adds what the span of raw depends on. It follows mountLift.span.
func (d spanDefinitions) collect(raw any, out *spanReads) {
	if name, ok := raw.(string); ok {
		out.names.add(spanRead{name: name})
		return
	}
	node, _ := raw.(map[string]any)
	op, _ := node["op"].(string)
	switch {
	case op == applyExpressionTemplateOp:
		name, _ := node["name"].(string)
		bindings, _ := node["bindings"].(map[string]any)
		callee := d.of(name)
		for _, read := range callee.names.ordered {
			if argument, bound := bindings[read.name]; bound && !read.free {
				d.collect(argument, out)
			} else {
				out.names.add(spanRead{name: read.name, free: true})
			}
		}
		for _, axis := range callee.axes.ordered {
			if argument, bound := bindings[axis.name]; bound && !axis.free {
				// Only a bare name can stand for an index set.
				axis.name, _ = argument.(string)
			} else {
				axis.free = true
			}
			out.axes.add(axis)
		}
	case op == "faq":
		for _, output := range liftStrings(node["output_idx"]) {
			out.axes.add(spanRead{name: liftRangeAxis(node, output)})
		}
	case isScalarOperator(op):
		args, _ := node["args"].([]any)
		for _, arg := range args {
			d.collect(arg, out)
		}
	}
}

// spanWalk is what one visit of an equation finds: the axes its result spans
// and the variables whose shapes are not known yet. An expanded expression
// shares its repeated parts, so each node is walked once.
type spanWalk struct {
	axes, missing []string
	nodes         map[uintptr]bool
	awaited       map[string]bool
}

func (l mountLift) span(raw any, scope string, walk *spanWalk) bool {
	switch node := raw.(type) {
	case string:
		if key, ok := l.shapes.resolve(scope, node); ok {
			shape := l.shapes[key]
			if shape == nil && !walk.awaited[key] {
				walk.awaited[key] = true
				walk.missing = append(walk.missing, key)
			}
			for _, axis := range shape {
				addName(&walk.axes, axis)
			}
		}
	case map[string]any:
		if walk.nodes[mapPtr(node)] {
			return true
		}
		walk.nodes[mapPtr(node)] = true
		op, _ := node["op"].(string)
		if op == "faq" {
			for _, output := range liftStrings(node["output_idx"]) {
				axis := liftRangeAxis(node, output)
				if axis == "" {
					return false
				}
				addName(&walk.axes, axis)
			}
		}
		if isScalarOperator(op) {
			args, _ := node["args"].([]any)
			for _, arg := range args {
				if !l.span(arg, scope, walk) {
					return false
				}
			}
		}
	}
	return true
}

// Retry in scan order so competing definitions keep their original precedence.
type shapeRetry struct{ pass, index int }
type shapeRetries []shapeRetry

func (q shapeRetries) Len() int { return len(q) }
func (q shapeRetries) Less(i, j int) bool {
	if q[i].pass != q[j].pass {
		return q[i].pass < q[j].pass
	}
	return q[i].index < q[j].index
}
func (q shapeRetries) Swap(i, j int) { q[i], q[j] = q[j], q[i] }
func (q *shapeRetries) Push(x any)   { *q = append(*q, x.(shapeRetry)) }
func (q *shapeRetries) Pop() any {
	last := len(*q) - 1
	x := (*q)[last]
	*q = (*q)[:last]
	return x
}

type shapeWork struct {
	visits, nodes, dependencies int
}

func (l mountLift) inferShapes(equations []mountLiftEquation) shapeWork {
	defines := map[string]bool{}
	for _, eq := range equations {
		name, _ := mountLiftTarget(eq.raw["lhs"], eq.raw["rhs"])
		if key, ok := l.shapes.resolve(eq.scope, name); ok {
			defines[key] = true
		}
	}
	for key, shape := range l.shapes {
		if shape == nil && !defines[key] {
			l.shapes[key] = []string{}
		}
	}
	// Visit each equation once, then retry only when its last input becomes
	// known. Cycles remain pending unless another equation supplies a shape.
	waiting := map[string][]int{}
	pending := make([]int, len(equations))
	var retries shapeRetries
	var work shapeWork
	for work.visits < len(equations) || len(retries) > 0 {
		pass, i := 0, work.visits
		if i >= len(equations) {
			retry := heap.Pop(&retries).(shapeRetry)
			pass, i = retry.pass, retry.index
		}
		work.visits++
		eq := equations[i]
		name, _ := mountLiftTarget(eq.raw["lhs"], eq.raw["rhs"])
		key, ok := l.shapes.resolve(eq.scope, name)
		if !ok || l.shapes[key] != nil {
			continue
		}
		walk := spanWalk{axes: []string{}, nodes: map[uintptr]bool{}, awaited: map[string]bool{}}
		valid := l.span(eq.raw["rhs"], eq.scope, &walk)
		work.nodes += len(walk.nodes)
		if !valid {
			continue
		}
		if len(walk.missing) > 0 {
			pending[i] = len(walk.missing)
			for _, input := range walk.missing {
				waiting[input] = append(waiting[input], i)
				work.dependencies++
			}
			continue
		}
		l.shapes[key] = walk.axes
		for _, dependent := range waiting[key] {
			pending[dependent]--
			if pending[dependent] == 0 {
				next := pass
				if dependent <= i {
					next++
				}
				heap.Push(&retries, shapeRetry{next, dependent})
			}
		}
	}
	return work
}

func (l mountLift) system(system map[string]any, scope string) error {
	if reactions, _ := system["reactions"].([]any); len(reactions) != 0 {
		return l.unsupported("does not lift reactions")
	}
	for _, field := range []string{"discrete_events", "continuous_events", "events"} {
		if system[field] != nil {
			return l.unsupported("does not lift %s in system %q", field, scope)
		}
	}
	delete(system, "tests")
	delete(system, "examples")
	delete(system, "analyses")

	vars, _ := system["variables"].(map[string]any)
	for _, name := range sortedKeys(vars) {
		decl, ok := vars[name].(map[string]any)
		if !ok {
			continue
		}
		key := scopedName(scope, name)
		decl["shape"] = liftJSONStrings(append(slices.Clone(l.axes), l.shapes[key]...))
		if value, ok := decl["default"].([]any); ok {
			replica, err := l.replicate(value, key)
			if err != nil {
				return err
			}
			decl["default"] = replica
		}
	}
	if placeholder, ok := system["placeholder"].(map[string]any); ok {
		shape, _ := placeholder["shape"].([]any)
		placeholder["shape"] = append(liftJSONStrings(l.axes), shape...)
	}
	eqs, _ := system["equations"].([]any)
	for _, raw := range eqs {
		if eq, ok := raw.(map[string]any); ok {
			if err := l.equation(eq, scope); err != nil {
				return err
			}
		}
	}
	subs, _ := system["subsystems"].(map[string]any)
	for _, name := range sortedKeys(subs) {
		if sub, ok := subs[name].(map[string]any); ok {
			if err := l.system(sub, scopedName(scope, name)); err != nil {
				return err
			}
		}
	}
	return nil
}

func (l mountLift) unsupported(format string, args ...any) error {
	return newETErr(CodeLiftOverUnsupported, l.label+": `lift_over` "+fmt.Sprintf(format, args...))
}

func liftOp(op string, args ...any) map[string]any {
	return map[string]any{"op": op, "args": args}
}

func liftAddOffset(coordinate any, offset int64) any {
	if offset == 0 {
		return coordinate
	}
	return liftOp("+", coordinate, offset)
}

func liftFAQ(ranges map[string]any, output []string, expr any) map[string]any {
	return map[string]any{"op": "faq", "args": []any{}, "ranges": ranges, "output_idx": liftJSONStrings(output), "expr": expr}
}

func liftRanges(ranges map[string]any, output, axes []string) {
	for i, axis := range axes {
		ranges[output[i]] = map[string]any{"from": axis}
	}
}

type mountLiftCell struct {
	mountLift
	scope     string
	outer     []string
	own       []string
	at        map[string]string
	outputFAQ map[string]any
	// target is the variable the equation defines, whose axes the result has.
	target string
}

// result is the output indices of the lifted result over the loops own.
func (c mountLiftCell) result(own []string) ([]string, error) {
	out, err := c.place(c.target, liftJSONStrings(c.outer), liftJSONStrings(own))
	return liftStrings(out), err
}

// readsLifted reports whether the `index` arguments args read a lifted variable
// at the cell.
func (c mountLiftCell) readsLifted(args []any) bool {
	outer := liftJSONStrings(c.outer)
	if c.stored == nil {
		return len(args) > len(outer) && slices.Equal(args[1:1+len(outer)], outer)
	}
	name, _ := args[0].(string)
	return len(outer) > 0 && c.stored[name] != nil &&
		!slices.ContainsFunc(outer, func(loop any) bool { return !slices.Contains(args[1:], loop) })
}

func (l mountLift) cell(scope, target string, outer, own, axes []string) mountLiftCell {
	at := make(map[string]string, len(axes))
	for i, axis := range axes {
		at[axis] = own[i]
	}
	return mountLiftCell{mountLift: l, scope: scope, outer: outer, own: own, at: at, target: target}
}

func (l mountLift) equation(eq map[string]any, scope string) error {
	target, derivative := mountLiftTarget(eq["lhs"], eq["rhs"])
	key, ok := l.shapes.resolve(scope, target)
	if !ok {
		return l.unsupported("requires a variable, an identity indexed definition, D(x), or ic(x) in system %q", scope)
	}
	l.label += ", equation for " + key
	shape := l.shapes[key]
	seen := map[string]bool{}
	liftNames(eq["lhs"], seen)
	liftNames(eq["rhs"], seen)
	loops := liftRawLoops(seen, len(l.axes)+len(shape))
	outer, own := loops[:len(l.axes)], loops[len(l.axes):]
	ranges := map[string]any{}
	var lhsRanges map[string]any
	liftRanges(ranges, outer, l.axes)
	node, _ := eq["rhs"].(map[string]any)
	topOutput := liftStrings(node["output_idx"])
	var rhs any
	var err error

	switch {
	case node["op"] == "faq" && len(topOutput) > 0:
		if len(topOutput) != len(shape) {
			return l.unsupported("cannot lift a faq with %d output indices for shape %v", len(topOutput), shape)
		}
		node, own = freshenLiftOutputs(node, topOutput, own)
		axes := slices.Clone(shape)
		for i, loop := range own {
			if axis := liftRangeAxis(node, loop); axis != "" {
				axes[i] = axis
			}
		}
		cell := l.cell(scope, key, outer, own, axes)
		cell.outputFAQ = node
		rhs, err = cell.prependFAQ(node, ranges)
		m, _ := rhs.(map[string]any)
		lhsRanges, _ = m["ranges"].(map[string]any)
	case node["op"] == "makearray":
		rhs, err = l.cell(scope, key, outer, own, shape).wholeMakearray(node, ranges, seen)
		lhsRanges = maps.Clone(ranges)
		liftRanges(lhsRanges, own, shape)
	default:
		liftRanges(ranges, own, shape)
		var body any
		body, err = l.cell(scope, key, outer, own, shape).rewrite(eq["rhs"], nil)
		rhs, lhsRanges = body, ranges
	}
	if err != nil {
		return err
	}
	output, err := l.cell(scope, key, outer, own, nil).result(own)
	if err != nil {
		return err
	}
	if node["op"] != "makearray" && len(topOutput) == 0 {
		rhs = liftFAQ(ranges, output, rhs)
	}
	if lhs, ok := eq["lhs"].(map[string]any); ok && lhs["op"] == "index" {
		eq["lhs"] = target
	}
	if derivative {
		index := liftOp("index", append([]any{target}, liftJSONStrings(output)...)...)
		d := liftOp("D", index)
		d["wrt"] = "t"
		eq["lhs"] = liftFAQ(lhsRanges, output, d)
	}
	eq["rhs"] = rhs
	return nil
}

var liftFAQBodyFields = []string{"expr", "filter", "key"}
var liftFAQFields = append([]string{"args"}, liftFAQBodyFields...)
var liftExpressionFields = []string{"args", "expr", "filter", "key", "lower", "upper", "values"}

// freshenLiftOutputs keeps a lifted result coordinate distinct from same-named
// indices that a nested FAQ binds. Gathering a nested array-valued FAQ can
// then substitute the result coordinate without capture.
func freshenLiftOutputs(node map[string]any, output, fresh []string) (map[string]any, []string) {
	nested := map[string]bool{}
	for _, field := range liftFAQFields {
		collectLiftBinders(node[field], nested)
	}
	replacements := map[string]any{}
	outLoops := slices.Clone(output)
	for i, loop := range output {
		if nested[loop] {
			outLoops[i] = fresh[i]
			replacements[loop] = fresh[i]
		}
	}
	if len(replacements) == 0 {
		return node, output
	}

	rename := func(name string) string {
		if replacement, ok := replacements[name].(string); ok {
			return replacement
		}
		return name
	}
	out := maps.Clone(node)
	ranges, _ := node["ranges"].(map[string]any)
	renamedRanges := make(map[string]any, len(ranges))
	for loop, spec := range ranges {
		renamedRanges[rename(loop)] = spec
	}
	out["ranges"], out["output_idx"] = renamedRanges, liftJSONStrings(outLoops)
	for _, field := range liftFAQFields {
		if value, ok := node[field]; ok {
			out[field] = substituteLiftLoops(value, replacements)
		}
	}
	if clauses, ok := node["join"].([]any); ok {
		joins := slices.Clone(clauses)
		for i, clause := range clauses {
			join, ok := clause.(map[string]any)
			if !ok {
				continue
			}
			renamed := maps.Clone(join)
			if keys, ok := join["on"]; ok {
				renamed["on"] = renameJoinOn(keys, nil, rename)
			}
			if syms, ok := join["syms"]; ok {
				renamed["syms"] = substituteLiftLoops(syms, replacements)
			}
			joins[i] = renamed
		}
		out["join"] = joins
	}
	return out, outLoops
}

func collectLiftBinders(raw any, bound map[string]bool) {
	switch node := raw.(type) {
	case []any:
		for _, item := range node {
			collectLiftBinders(item, bound)
		}
	case map[string]any:
		for _, loop := range exprBinderNames(node) {
			bound[loop] = true
		}
		for _, field := range liftExpressionFields {
			collectLiftBinders(node[field], bound)
		}
	}
}

func liftBound(node map[string]any, bound map[string]bool) map[string]bool {
	loops := exprBinderNames(node)
	if len(loops) == 0 {
		return bound
	}
	inner := make(map[string]bool, len(bound)+len(loops))
	maps.Copy(inner, bound)
	for _, loop := range loops {
		inner[loop] = true
	}
	return inner
}

func (c mountLiftCell) rewrite(raw any, bound map[string]bool) (any, error) {
	switch node := raw.(type) {
	case string:
		key, ok := c.shapes.resolve(c.scope, node)
		if !ok || bound[node] {
			return raw, nil
		}
		own := []any{}
		for _, axis := range c.shapes[key] {
			loop, ok := c.at[axis]
			if !ok {
				return nil, c.unsupported("cannot read %q per cell without a result loop over %q", node, axis)
			}
			own = append(own, loop)
		}
		subscripts, err := c.place(key, liftJSONStrings(c.outer), own)
		if err != nil || len(subscripts) == 0 {
			return raw, err
		}
		return liftOp("index", append([]any{node}, subscripts...)...), nil
	case []any:
		out := make([]any, len(node))
		for i, item := range node {
			var err error
			out[i], err = c.rewrite(item, bound)
			if err != nil {
				return nil, err
			}
		}
		return out, nil
	case map[string]any:
		switch op, _ := node["op"].(string); op {
		case "index":
			return c.rewriteIndex(node, bound)
		case "faq":
			return c.nestedFAQ(node, bound)
		case "makearray":
			return c.nestedMakearray(node, bound)
		case "apply_operator":
			return nil, c.unsupported("cannot read an unexpanded definition reference per cell")
		case "reshape", "transpose", "concat":
			if c.readsComponent(node, bound) {
				return nil, c.unsupported("cannot read a %q of a component variable per cell", op)
			}
		case "":
			return raw, nil
		default:
			if liftConstArray(node) {
				return nil, c.unsupported("cannot read an array constant in a value position per cell: the lifted equation computes one element and nothing says which")
			}
			fields := []string{"args", "expr", "filter", "key", "lower", "upper"}
			args, _ := node["args"].([]any)
			// An elementwise operator reads its operand at the cell; any other
			// operator says itself how it reads an array.
			if op == "broadcast" || isScalarOperator(op) || !slices.ContainsFunc(args, liftConstArray) {
				return c.rewriteFields(node, bound, fields)
			}
			out, err := c.rewriteFields(node, bound, fields[1:])
			if err != nil {
				return nil, err
			}
			read := make([]any, len(args))
			for i, arg := range args {
				if liftConstArray(arg) {
					read[i] = arg
				} else if read[i], err = c.rewrite(arg, bound); err != nil {
					return nil, err
				}
			}
			out["args"] = read
			return out, nil
		}
	}
	return raw, nil
}

func liftConstArray(raw any) bool {
	node, _ := raw.(map[string]any)
	_, array := node["value"].([]any)
	return array && node["op"] == "const"
}

// liftedModels names the top-level `models` edges that carry `lift_over`.
func liftedModels(edges map[string]any) map[string]bool {
	lifted := map[string]bool{}
	for name, raw := range edges {
		if edge, ok := raw.(map[string]any); ok && edge["lift_over"] != nil {
			lifted[name] = true
		}
	}
	return lifted
}

// refuseLiftedReads refuses a lifted component that reads another lifted
// one by name (esm-spec §4.7 "Sibling reads"). The rewrite sees one component,
// so it would leave the read on the subscripts of one column, which name no
// element of the lifted variable.
func refuseLiftedReads(component map[string]any, name string, lifted map[string]bool) error {
	if len(lifted) == 0 {
		return nil
	}
	fields := sortedKeys(rawExprFields)
	var visit func(map[string]any) error
	visit = func(system map[string]any) error {
		own, _ := system["subsystems"].(map[string]any)
		var walk func(any) error
		walk = func(raw any) error {
			switch value := raw.(type) {
			case string:
				other, _, scoped := strings.Cut(value, ".")
				if _, local := own[other]; scoped && !local && other != name && lifted[other] && !strings.ContainsFunc(value, unicode.IsSpace) {
					return newETErr(CodeLiftOverUnsupported, fmt.Sprintf(
						"model %q: `lift_over` cannot read %q of the lifted sibling %q by name; map it to a parameter with a `variable_map` (esm-spec §4.7)", name, value, other))
				}
			case []any:
				for _, item := range value {
					if err := walk(item); err != nil {
						return err
					}
				}
			case map[string]any:
				for _, field := range fields {
					if field == "bindings" {
						bindings, _ := value[field].(map[string]any)
						for _, key := range sortedKeys(bindings) {
							if err := walk(bindings[key]); err != nil {
								return err
							}
						}
					} else if err := walk(value[field]); err != nil {
						return err
					}
				}
				joins, _ := value["join"].([]any)
				for _, item := range joins {
					join, _ := item.(map[string]any)
					gate, _ := join["overlap"].(map[string]any)
					if err := walk([]any{join["on"], gate["src_env"], gate["tgt_env"]}); err != nil {
						return err
					}
				}
			}
			return nil
		}
		for _, field := range []string{"equations", "initialization_equations", "constraint_equations", "reactions"} {
			items, _ := system[field].([]any)
			for _, item := range items {
				eq, _ := item.(map[string]any)
				if err := walk([]any{eq["lhs"], eq["rhs"], eq["rate"]}); err != nil {
					return err
				}
			}
		}
		guesses, _ := system["guesses"].(map[string]any)
		for _, key := range sortedKeys(guesses) {
			if err := walk(guesses[key]); err != nil {
				return err
			}
		}
		variables, _ := system["variables"].(map[string]any)
		for _, key := range sortedKeys(variables) {
			v, _ := variables[key].(map[string]any)
			if err := walk([]any{v["lb"], v["ub"]}); err != nil {
				return err
			}
			rules, ok := v["update"].([]any)
			if !ok {
				rules = []any{v["update"]}
			}
			for _, item := range rules {
				rule, _ := item.(map[string]any)
				binding, _ := rule["from"].(map[string]any)
				conversion, _ := binding["unit_conversion"].(map[string]any)
				handler, _ := rule["handler"].(map[string]any)
				if err := walk([]any{rule["when"], rule["expression"], conversion, handler["read_vars"], handler["read_params"]}); err != nil {
					return err
				}
			}
		}
		for _, key := range sortedKeys(own) {
			if child, ok := own[key].(map[string]any); ok {
				if err := visit(child); err != nil {
					return err
				}
			}
		}
		return nil
	}
	return visit(component)
}

// refuseLiftedSiblingReads refuses a lifted component that reads the bare array
// of a component that is not lifted (esm-spec §4.7 "Sibling reads"): it would
// stand whole in an equation for one element. applyMountLiftOver refuses a read
// of a lifted one.
func refuseLiftedSiblingReads(models map[string]any, lifted map[string]bool) error {
	siblings := map[string]mountLiftVariables{}
	for _, name := range sortedKeys(lifted) {
		component, _ := models[name].(map[string]any)
		own, _ := component["subsystems"].(map[string]any)
		split := func(read string) (other, variable string, ok bool) {
			other, variable, scoped := strings.Cut(read, ".")
			_, subsystem := own[other]
			return other, variable, scoped && !subsystem && other != name && !strings.ContainsFunc(read, unicode.IsSpace)
		}
		refuse := func(format string, args ...any) error {
			return withETPath(newETErr(CodeLiftOverUnsupported, fmt.Sprintf("model %q: `lift_over` cannot read ", name)+
				fmt.Sprintf(format, args...)+" (esm-spec §4.7)"), "/models/"+name)
		}
		var equations []mountLiftEquation
		collectMountLift(component, "", mountLiftVariables{}, &equations)
		for _, eq := range equations {
			for _, read := range liftBareReads(eq.raw["rhs"], false) {
				other, variable, ok := split(read)
				sibling, found := models[other].(map[string]any)
				if !ok || !found {
					continue
				}
				if siblings[other] == nil {
					siblings[other] = siblingShapes(sibling)
				}
				if len(siblings[other][variable]) != 0 {
					return refuse("the whole array %q by its bare name; read it through `index`, or map it to a parameter with a `variable_map`", read)
				}
			}
		}
	}
	return nil
}

// liftBareReads lists the names an equation for one element reads without a
// subscript. `whole` says that the operator around raw reads it as an array.
func liftBareReads(raw any, whole bool) []string {
	if name, ok := raw.(string); ok {
		if whole {
			return nil
		}
		return []string{name}
	}
	node, _ := raw.(map[string]any)
	op, _ := node["op"].(string)
	var out []string
	switch op {
	case "":
	case "faq":
		for _, field := range liftFAQBodyFields {
			out = append(out, liftBareReads(node[field], false)...)
		}
	case "makearray":
		values, _ := node["values"].([]any)
		for _, value := range values {
			out = append(out, liftBareReads(value, whole)...)
		}
	default:
		args, _ := node["args"].([]any)
		for i, arg := range args {
			array := whole || op != "broadcast" && !isScalarOperator(op)
			if op == "index" {
				array = i == 0
			}
			out = append(out, liftBareReads(arg, array)...)
		}
	}
	return out
}

func (c mountLiftCell) readsComponent(raw any, bound map[string]bool) bool {
	switch node := raw.(type) {
	case string:
		_, ok := c.shapes.resolve(c.scope, node)
		return ok && !bound[node]
	case []any:
		return slices.ContainsFunc(node, func(item any) bool { return c.readsComponent(item, bound) })
	case map[string]any:
		inner := liftBound(node, bound)
		for _, field := range liftExpressionFields {
			if c.readsComponent(node[field], inner) {
				return true
			}
		}
	}
	return false
}

func (c mountLiftCell) rewriteIndex(node map[string]any, bound map[string]bool) (any, error) {
	args, _ := node["args"].([]any)
	if len(args) == 0 {
		return node, nil
	}
	base := args[0]
	lifted := ""
	if name, ok := base.(string); ok && !bound[name] {
		if key, local := c.shapes.resolve(c.scope, name); local && !c.foreign[name] {
			lifted = key
		}
	} else if c.readsComponent(base, bound) {
		faq, ok := base.(map[string]any)
		if !ok || len(args) == 1 || liftFAQRank(faq) != len(args)-1 {
			return nil, c.unsupported("cannot index an expression reading a component variable per cell")
		}
		rewritten, err := c.rewriteIndexedFAQ(faq, bound)
		if err != nil {
			return nil, err
		}
		base = rewritten
	}
	subs, err := c.rewrite(args[1:], bound)
	if err != nil {
		return nil, err
	}
	subscripts := subs.([]any)
	if lifted == operatorPlaceholderVar && c.placeholderRank > 0 && len(subscripts) == c.placeholderRank {
		for _, axis := range c.shapes[lifted][c.placeholderRank:] {
			loop, ok := c.at[axis]
			if !ok {
				return nil, c.unsupported("cannot read _var without a result loop over %q", axis)
			}
			subscripts = append(subscripts, loop)
		}
	}
	if lifted != "" {
		if subscripts, err = c.place(lifted, liftJSONStrings(c.outer), subscripts); err != nil {
			return nil, err
		}
	}
	out := maps.Clone(node)
	out["args"] = append([]any{base}, subscripts...)
	return out, nil
}

func (c mountLiftCell) rewriteFields(node map[string]any, bound map[string]bool, fields []string) (map[string]any, error) {
	out := maps.Clone(node)
	for _, field := range fields {
		if value, ok := node[field]; ok {
			rewritten, err := c.rewrite(value, bound)
			if err != nil {
				return nil, err
			}
			out[field] = rewritten
		}
	}
	return out, nil
}

func liftFAQRank(node map[string]any) int {
	if node["op"] != "faq" {
		return 0
	}
	outputs, _ := node["output_idx"].([]any)
	return len(outputs)
}

func (c mountLiftCell) rewriteFAQ(node map[string]any, bound map[string]bool) (map[string]any, error) {
	inner := liftBound(node, bound)
	out, err := c.rewriteFields(node, inner, liftFAQBodyFields)
	if err != nil {
		return nil, err
	}
	// A computed input denotes the same whole array as its index base in expr.
	// Named inputs stay names; their new host indices are in expr.
	if inputs, ok := node["args"].([]any); ok {
		rewritten := slices.Clone(inputs)
		for i, input := range inputs {
			if faq, ok := input.(map[string]any); ok && liftFAQRank(faq) > 0 {
				rewritten[i], err = c.rewriteIndexedFAQ(faq, inner)
				if err != nil {
					return nil, err
				}
			}
		}
		out["args"] = rewritten
	}
	return out, nil
}

// Record newly indexed component arrays in the computed operand's own scope.
func (c mountLiftCell) rewriteIndexedFAQ(node map[string]any, bound map[string]bool) (map[string]any, error) {
	out, err := c.rewriteFAQ(node, bound)
	if err != nil {
		return nil, err
	}
	inputs, _ := out["args"].([]any)
	var collect func(any)
	collect = func(value any) {
		switch expr := value.(type) {
		case []any:
			for _, child := range expr {
				collect(child)
			}
		case map[string]any:
			if expr["op"] == "faq" {
				return
			}
			if expr["op"] == "index" {
				args, _ := expr["args"].([]any)
				if len(args) > 1 {
					name, named := args[0].(string)
					if named && c.readsLifted(args) &&
						!slices.ContainsFunc(inputs, func(input any) bool { return input == name }) {
						inputs = append(inputs, name)
					}
				}
			}
			for _, field := range liftExpressionFields {
				collect(expr[field])
			}
		}
	}
	for _, field := range liftFAQBodyFields {
		collect(out[field])
	}
	if len(inputs) > 0 {
		out["args"] = inputs
	}
	return out, nil
}

func (c mountLiftCell) prependFAQ(node, liftRanges map[string]any) (map[string]any, error) {
	out, err := c.rewriteFAQ(node, nil)
	if err != nil {
		return nil, err
	}
	ranges := maps.Clone(liftRanges)
	orig, _ := node["ranges"].(map[string]any)
	maps.Copy(ranges, orig)
	out["ranges"] = ranges
	output, err := c.result(c.own)
	out["output_idx"] = liftJSONStrings(output)
	return out, err
}

// substituteLiftLoops respects nested faq binders and leaves structural axis
// names, operators, loop declarations, and output indices alone.
func substituteLiftLoops(raw any, replacements map[string]any) any {
	switch node := raw.(type) {
	case string:
		if value, found := replacements[node]; found {
			return value
		}
	case []any:
		out := make([]any, len(node))
		for i, item := range node {
			out[i] = substituteLiftLoops(item, replacements)
		}
		return out
	case map[string]any:
		if binders := exprBinderNames(node); len(binders) != 0 {
			replacements = maps.Clone(replacements)
			for _, loop := range binders {
				delete(replacements, loop)
			}
		}
		out := maps.Clone(node)
		for _, field := range liftExpressionFields {
			if value, ok := node[field]; ok {
				out[field] = substituteLiftLoops(value, replacements)
			}
		}
		return out
	}
	return raw
}

func (c mountLiftCell) gatherFAQ(node map[string]any, bound map[string]bool, replacements map[string]any) (any, error) {
	out := maps.Clone(node)
	ranges, _ := node["ranges"].(map[string]any)
	remaining := maps.Clone(ranges)
	for loop := range replacements {
		delete(remaining, loop)
	}
	for symbol, raw := range remaining {
		switch bounds := raw.(type) {
		case []any:
			remaining[symbol] = substituteLiftLoops(bounds, replacements)
		case map[string]any:
			parents := liftStrings(bounds["of"])
			if _, explicit := bounds["of"]; !explicit {
				axis, _ := bounds["from"].(string)
				decl, _ := c.indexSets[axis].(map[string]any)
				if decl["kind"] == "ragged" {
					parents = liftStrings(decl["of"])
				}
			}
			changed := false
			for i, parent := range parents {
				if replacement, ok := replacements[parent]; ok {
					name, ok := replacement.(string)
					if !ok {
						return nil, c.unsupported("a dependent range parent must resolve to a loop name")
					}
					parents[i] = name
					changed = changed || name != parent
				}
			}
			if changed {
				bounds = maps.Clone(bounds)
				bounds["of"] = liftJSONStrings(parents)
				remaining[symbol] = bounds
			}
		}
	}
	out["ranges"] = remaining
	out["output_idx"] = []any{}
	for _, field := range liftFAQFields {
		if value, ok := out[field]; ok {
			out[field] = substituteLiftLoops(value, replacements)
		}
	}
	// Substituted loop symbols are coordinates, even if a variable shares
	// a newly generated loop name.
	cellBound := make(map[string]bool, len(bound)+len(c.own))
	maps.Copy(cellBound, bound)
	for _, loop := range c.own {
		cellBound[loop] = true
	}
	if _, filtered := out["filter"]; len(remaining) == 0 && !filtered {
		return c.rewrite(out["expr"], cellBound)
	}
	return c.rewriteFAQ(out, cellBound)
}

func (c mountLiftCell) nestedFAQ(node map[string]any, bound map[string]bool) (any, error) {
	output := liftStrings(node["output_idx"])
	if len(output) == 0 {
		return c.rewriteFAQ(node, bound)
	}
	replacements := make(map[string]any, len(output))
	for i, loop := range output {
		axis := liftRangeAxis(node, loop)
		target := c.at[axis]
		if axis == "" && len(output) == len(c.own) {
			target = c.own[i]
		}
		if target == "" {
			return nil, c.unsupported("cannot read faq output loop %q at the result cell", loop)
		}
		replacements[loop] = target
		if axis == "" {
			coordinate, err := c.inlineCoordinate(node, loop, c.position(target), 1)
			if err != nil {
				return nil, err
			}
			replacements[loop] = coordinate
		}
	}
	return c.gatherFAQ(node, bound, replacements)
}

func (c mountLiftCell) position(loop string) any {
	ranges, _ := c.outputFAQ["ranges"].(map[string]any)
	bounds, _ := ranges[loop].([]any)
	if len(bounds) != 2 && len(bounds) != 3 {
		return loop
	}
	start, ok := asInt64Strict(bounds[0])
	if !ok {
		return loop
	}
	if len(bounds) == 3 {
		if step, ok := asInt64Strict(bounds[1]); ok && step != 1 {
			return liftAddOffset(liftOp("/", liftAddOffset(loop, -start), step), 1)
		}
	}
	return liftAddOffset(loop, 1-start)
}

func (c mountLiftCell) inlineCoordinate(node map[string]any, loop string, coordinate any, origin int64) (any, error) {
	ranges, _ := node["ranges"].(map[string]any)
	raw, present := ranges[loop]
	if !present || liftRangeAxis(node, loop) != "" {
		return liftAddOffset(coordinate, 1-origin), nil
	}
	bounds, _ := raw.([]any)
	if len(bounds) != 2 && len(bounds) != 3 {
		return nil, c.unsupported("unreadable range for faq output %q", loop)
	}
	start, startOK := asInt64Strict(bounds[0])
	step, stepOK := int64(1), true
	if len(bounds) == 3 {
		step, stepOK = asInt64Strict(bounds[1])
	}
	if !startOK || !stepOK {
		return nil, c.unsupported("unreadable range for faq output %q", loop)
	}
	if step == 1 {
		return liftAddOffset(coordinate, start-origin), nil
	}
	return liftAddOffset(liftOp("*", liftAddOffset(coordinate, -origin), step), start), nil
}

func (c mountLiftCell) nestedMakearray(node map[string]any, bound map[string]bool) (any, error) {
	regions, _ := node["regions"].([]any)
	values, _ := node["values"].([]any)
	if len(regions) != len(values) {
		return nil, c.unsupported("cannot lift a makearray with different numbers of regions and values")
	}
	coordinates := make([]any, len(c.own))
	for i, loop := range c.own {
		coordinates[i] = c.position(loop)
	}
	var result any = 0.0
	for i, raw := range regions {
		dims, _ := raw.([]any)
		if len(dims) != len(c.own) {
			return nil, c.unsupported("cannot read a nested makearray of rank %d at a result of rank %d", len(dims), len(c.own))
		}
		starts := make([]int64, len(dims))
		empty := false
		var test any
		for d, extent := range dims {
			pair, _ := extent.([]any)
			if len(pair) != 2 {
				return nil, c.unsupported("a nested makearray region must have two integer bounds")
			}
			low, lowOK := asInt64Strict(pair[0])
			high, highOK := asInt64Strict(pair[1])
			if !lowOK || !highOK {
				return nil, c.unsupported("a nested makearray region has a non-integer bound after folding")
			}
			starts[d] = low
			empty = empty || high < low
			member := liftOp("and", liftOp(">=", coordinates[d], low), liftOp("<=", coordinates[d], high))
			if test == nil {
				test = member
			} else {
				test = liftOp("and", test, member)
			}
		}
		if empty {
			continue // esm-spec §4.3.2: an empty region contributes nothing
		}
		value, err := c.nestedRegionValue(values[i], coordinates, starts, bound)
		if err != nil {
			return nil, err
		}
		// Later regions overwrite earlier ones wherever both contain the cell.
		if test != nil {
			result = liftOp("ifelse", test, value, result)
		} else {
			result = value
		}
	}
	return result, nil
}

func (c mountLiftCell) nestedRegionValue(raw any, coordinates []any, starts []int64, bound map[string]bool) (any, error) {
	node, _ := raw.(map[string]any)
	output := liftStrings(node["output_idx"])
	if node["op"] != "faq" || len(output) == 0 {
		return c.rewrite(raw, bound)
	}
	if len(output) != len(c.own) {
		return nil, c.unsupported("a nested makearray region value faq has %d outputs for a rank-%d result", len(output), len(c.own))
	}
	replace := make(map[string]any, len(output))
	for i, loop := range output {
		coordinate, err := c.inlineCoordinate(node, loop, coordinates[i], starts[i])
		if err != nil {
			return nil, err
		}
		replace[loop] = coordinate
	}
	return c.gatherFAQ(node, bound, replace)
}

func (c mountLiftCell) wholeMakearray(node, ranges map[string]any, seen map[string]bool) (any, error) {
	regions, _ := node["regions"].([]any)
	values, _ := node["values"].([]any)
	if len(regions) != len(values) {
		return nil, c.unsupported("cannot lift a makearray with different numbers of regions and values")
	}
	liftBounds := make([]any, len(c.axes))
	for i, axis := range c.axes {
		size := c.host.size(axis)
		if size == nil {
			return nil, c.unsupported("a makearray right-hand side needs the size of lift axis %q", axis)
		}
		liftBounds[i] = []any{1, size}
	}
	for _, loop := range c.outer {
		seen[loop] = true
	}
	regionLoops := liftRawLoops(seen, len(c.own))
	newRegions, newValues := make([]any, len(regions)), make([]any, len(values))
	for i, raw := range regions {
		dims, _ := raw.([]any)
		if len(dims) != len(c.own) {
			return nil, c.unsupported("a makearray region has rank %d for a rank-%d variable", len(dims), len(c.own))
		}
		region, err := c.place(c.target, liftBounds, dims)
		if err != nil {
			return nil, err
		}
		newRegions[i] = region
		if slices.ContainsFunc(dims, func(raw any) bool {
			pair, _ := raw.([]any)
			if len(pair) != 2 {
				return false
			}
			lo, loOK := asInt64Strict(pair[0])
			hi, hiOK := asInt64Strict(pair[1])
			return loOK && hiOK && hi < lo
		}) {
			newValues[i] = 0
			continue
		}
		newValues[i], err = c.wholeRegionValue(values[i], ranges, dims, regionLoops)
		if err != nil {
			return nil, err
		}
	}
	out := maps.Clone(node)
	out["regions"], out["values"] = newRegions, newValues
	return out, nil
}

func (c mountLiftCell) wholeRegionValue(raw any, ranges map[string]any, dims []any, regionLoops []string) (any, error) {
	if _, number := asNumber(raw); number {
		return raw, nil
	}
	node, _ := raw.(map[string]any)
	output := liftStrings(node["output_idx"])
	if node["op"] == "faq" && len(output) > 0 {
		if len(output) != len(c.own) {
			return nil, c.unsupported("a makearray region value faq needs one output per original variable axis")
		}
		node, output = freshenLiftOutputs(node, output, regionLoops)
		at := make(map[string]string, len(c.at))
		for axis, loop := range c.at {
			at[axis] = output[slices.Index(c.own, loop)]
		}
		c.at, c.own, c.outputFAQ = at, output, node
		return c.prependFAQ(node, ranges)
	}
	regionRanges := maps.Clone(ranges)
	for i, raw := range dims {
		pair, _ := raw.([]any)
		if len(pair) != 2 {
			return nil, c.unsupported("a scalar makearray region value requires singleton regions on the original axes")
		}
		first, firstOK := asInt64Strict(pair[0])
		last, lastOK := asInt64Strict(pair[1])
		if !firstOK || !lastOK || first != last {
			return nil, c.unsupported("a scalar makearray region value requires singleton regions on the original axes")
		}
		regionRanges[regionLoops[i]] = pair
	}
	c.at, c.own = nil, nil
	body, err := c.rewrite(raw, nil)
	if err != nil {
		return nil, err
	}
	output, err = c.result(regionLoops)
	return liftFAQ(regionRanges, output, body), err
}
