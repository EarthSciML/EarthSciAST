package esm

import (
	"encoding/json"
	"fmt"
	"maps"
	"math"
	"slices"
	"strconv"
	"strings"
)

// placeholder_axes.go implements esm-spec §6.4, "Axes of `_var`": the version
// gate and save floor of an operator model's `placeholder`, and the reading of
// the model's equations for one state. The state's axes that the model does not
// use are added to every intermediate, as `lift_over` adds axes to a mounted
// component, whose rewrite (mount_lift.go) is applied.

// Placeholder declares `_var`, the state an operator model's equations are
// written for (esm 2.8.0; esm-spec §6.4, "Axes of `_var`").
type Placeholder struct {
	// Shape is the index sets of `_var`, in order.
	Shape []string `json:"shape"`
	// Description has no meaning for the model.
	Description *string `json:"description,omitempty"`
}

// PlaceholderAxisMissingError reports that a state an operator model is composed
// onto lacks an index set that the model's `placeholder` declares (esm-spec
// §6.4, "Axes of `_var`").
type PlaceholderAxisMissingError struct {
	Operator, State string
	Shape           []string
	Missing         string
}

func (e *PlaceholderAxisMissingError) Error() string {
	return fmt.Sprintf("[%s] the operator model '%s' declares `_var` over the index set '%s', "+
		"which the state '%s' of shape %v does not have (esm-spec §6.4).",
		CodePlaceholderAxisMissing, e.Operator, e.Missing, e.State, e.Shape)
}

// DiagnosticCode returns the stable diagnostic code (DiagnosticError).
func (e *PlaceholderAxisMissingError) DiagnosticCode() string { return CodePlaceholderAxisMissing }

// anyRawPlaceholder reports whether any of the raw models, or of their
// subsystems at any depth, has a `placeholder`.
func anyRawPlaceholder(models any) bool {
	named, _ := models.(map[string]any)
	for _, raw := range named {
		model, _ := raw.(map[string]any)
		if _, has := model["placeholder"]; has || anyRawPlaceholder(model["subsystems"]) {
			return true
		}
	}
	return false
}

// rejectPlaceholderByVersion refuses a `placeholder` in a file declaring esm <
// 2.8.0, naming the first in document order. It reads the raw view before schema
// validation; text is the JSON view was decoded from.
func rejectPlaceholderByVersion(view map[string]any, text string) error {
	if view == nil || !esmVersionBelow(view, 2, 8) || !anyRawPlaceholder(view["models"]) {
		return nil
	}
	orders := extractTemplateOrders(text)
	var first func(models any, at, key string) string
	first = func(models any, at, key string) string {
		named, _ := models.(map[string]any)
		for _, name := range orderedKeysOf(named, orders[key]) {
			model, _ := named[name].(map[string]any)
			modelAt := at + "/" + escapeJSONPointerSegment(name)
			if _, has := model["placeholder"]; has {
				return modelAt + "/placeholder"
			}
			if hit := first(model["subsystems"], modelAt+"/subsystems", key+"/"+name+"/subsystems"); hit != "" {
				return hit
			}
		}
		return ""
	}
	return newETErr(CodePlaceholderVersionTooOld, fmt.Sprintf(
		"a model's `placeholder` arrives at esm 2.8.0; file declares %v (offending path: %s)",
		view["esm"], first(view["models"], "/models", "/models")))
}

// raisePlaceholderEsmFloor raises a document that contains a `placeholder` to
// esm 2.8.0, as raiseVariableBoundsEsmFloor does for bounds.
func raisePlaceholderEsmFloor(jsonStr string) string {
	declared, below := declaredEsmBelow(jsonStr, 2, 8)
	if !below || !strings.Contains(jsonStr, `"placeholder"`) {
		return jsonStr
	}
	view, err := decodeJSONView([]byte(jsonStr))
	if err != nil || !anyRawPlaceholder(view["models"]) {
		return jsonStr
	}
	return raiseEsmFloorTo(jsonStr, declared, "2.8.0")
}

// addDeclaredAxes adds to out the declared shape of `_var` in the operator model
// at path and in each of its subsystems, by path. A subsystem that declares none
// has around, the one of the model around it.
func addDeclaredAxes(out map[string][]string, model Model, path string, around []string) {
	shape := around
	if model.Placeholder != nil {
		shape = model.Placeholder.Shape
	}
	if shape != nil {
		out[path] = shape
	}
	for name, raw := range model.Subsystems {
		if sub, ok := decodeSubsystemAs[Model](raw); ok {
			addDeclaredAxes(out, sub, path+"."+name, shape)
		}
	}
}

// placeholderUse is how the equations of an operator model use axes.
type placeholderUse struct {
	// axes is the index sets a loop runs over.
	axes map[string]bool
	// rank is the most axes the equations give `_var` without a declaration: the
	// subscripts of a gather of it, or the axes of an array that is the right
	// side of its derivative, or an operand there.
	rank int
}

func placeholderUseOf(equations []FlattenedEquation, indexSets map[string]IndexSet) placeholderUse {
	use := placeholderUse{axes: map[string]bool{}}
	add := func(raw any) {
		var name string
		switch v := raw.(type) {
		case string:
			name = v
		case *string:
			if v != nil {
				name = *v
			}
		}
		if _, ok := indexSets[name]; ok {
			use.axes[name] = true
		}
	}
	for _, eq := range equations {
		for _, side := range []Expression{eq.LHS, eq.RHS} {
			walkOperatorNodes(side, func(node ExprNode) {
				for _, spec := range node.Ranges {
					add(rangeFromName(spec))
				}
				switch node.Op {
				case "integral":
					add(node.Var)
					add(node.Lower)
					add(node.Upper)
				case "index":
					if len(node.Args) > 0 && node.Args[0] == operatorPlaceholderVar {
						use.rank = max(use.rank, len(node.Args)-1)
					}
				}
			})
		}
		lhs, _ := asExprNode(eq.LHS)
		if lhs.Op == "D" && len(lhs.Args) > 0 && lhs.Args[0] == operatorPlaceholderVar {
			use.rank = max(use.rank, authoredArrayRank(eq.RHS))
		}
	}
	return use
}

func authoredArrayRank(expr Expression) int {
	node, ok := asExprNode(expr)
	rank := 0
	switch {
	case !ok:
	case node.Op == "makearray":
		for _, region := range node.Regions {
			rank = max(rank, len(region))
		}
	case node.Op == "faq":
		rank = len(node.OutputIdx)
	case isScalarOperator(node.Op) || node.Op == "broadcast":
		for _, arg := range node.Args {
			rank = max(rank, authoredArrayRank(arg))
		}
	}
	return rank
}

// scalarPlaceholderState is a scalar state, and the index sets its operator
// model declares for `_var`: its grid is known only after the pointwise lift.
type scalarPlaceholderState struct {
	operator, state string
	axes            []string
}

// operatorModels is the operator models of a document's `operator_compose`
// entries, and what esm-spec §6.4 says of them before any instance is made.
type operatorModels struct {
	file       *ESMFile
	components map[string]*componentSystem
	// names is the operator models in the order of the entries, and targets the
	// systems each is composed onto.
	names   []string
	targets map[string]map[string]bool
	// dependent is the unknowns that depend on `_var`, by operator model, and
	// repeated those that have one instance per state.
	dependent map[string][]string
	repeated  map[string]bool
	// declared is the declared shape of `_var`, by the path of a model or
	// subsystem; used the index sets an operator model uses; rank the axes it
	// gives `_var` when it declares none.
	declared map[string][]string
	used     map[string]map[string]bool
	rank     map[string]int
	// shapes and definitions are those of the dependent unknowns, as authored.
	shapes      map[string][]string
	definitions map[string]Expression
	scalars     *[]scalarPlaceholderState
}

func operatorModelsOf(file *ESMFile, components map[string]*componentSystem, composes []OperatorComposeCoupling) operatorModels {
	ops := operatorModels{
		file: file, components: components, targets: map[string]map[string]bool{},
		declared: map[string][]string{}, used: map[string]map[string]bool{}, rank: map[string]int{},
		scalars: new([]scalarPlaceholderState),
	}
	for _, entry := range composes {
		a, b := entry.Systems[0], entry.Systems[1]
		if components[a] == nil || components[b] == nil {
			continue
		}
		if ops.targets[b] == nil {
			ops.names = append(ops.names, b)
			ops.targets[b] = map[string]bool{}
		}
		ops.targets[b][a] = true
	}
	for _, name := range ops.names {
		b := components[name]
		use := placeholderUseOf(b.equations, file.IndexSets)
		declared := map[string][]string{}
		addDeclaredAxes(declared, file.Models[name], name, nil)
		if len(declared) == 0 {
			ops.rank[name] = use.rank
		}
		maps.Copy(ops.declared, declared)
		for _, shape := range declared {
			for _, axis := range shape {
				use.axes[axis] = true
			}
		}
		for _, table := range []*varTable{b.stateVars, b.parameters, b.observed} {
			for _, v := range table.slice() {
				for _, axis := range v.Shape {
					use.axes[axis] = true
				}
			}
		}
		ops.used[name] = use.axes
	}
	ops.findDependent()
	return ops
}

// peers is the other operator models composed onto a system that name is
// composed onto.
func (ops operatorModels) peers(name string) []string {
	var out []string
	for _, other := range ops.names {
		if other == name {
			continue
		}
		for target := range ops.targets[other] {
			if ops.targets[name][target] {
				out = append(out, other)
				break
			}
		}
	}
	return out
}

// findDependent finds the unknowns that depend on `_var`. One of an operator
// model does too when it reads one of another model composed onto the same
// system.
func (ops *operatorModels) findDependent() {
	found := map[string][]string{}
	for {
		now := map[string][]string{}
		for _, name := range ops.names {
			var others []string
			for _, other := range ops.peers(name) {
				others = append(others, found[other]...)
			}
			if names := placeholderUnknowns(ops.components[name], others); len(names) > 0 {
				now[name] = names
			}
		}
		if maps.EqualFunc(now, found, slices.Equal[[]string]) {
			break
		}
		found = now
	}
	ops.dependent, ops.repeated = found, map[string]bool{}
	ops.shapes, ops.definitions = map[string][]string{}, map[string]Expression{}
	for operator, names := range found {
		b := ops.components[operator]
		for _, name := range names {
			v, observed := b.observed.m[name]
			if observed {
				ops.repeated[name] = true
			} else {
				v = b.stateVars.m[name]
			}
			ops.shapes[name] = v.Shape
		}
		for _, eq := range b.equations {
			if name, bare := eq.LHS.(string); bare && slices.Contains(names, name) {
				ops.definitions[name] = eq.RHS
			}
		}
	}
}

// joins reports whether entry feeds a parameter of an operator model from an
// intermediate of another one composed onto the same system.
func (ops operatorModels) joins(entry VariableMapCoupling) bool {
	target := scopeRoot(entry.To)
	if ops.targets[target] == nil || !ops.components[target].parameters.has(entry.To) {
		return false
	}
	names := namesRead(entry.From)
	if entry.TransformIsExpression() {
		addNamesRead(entry.Transform, names)
	}
	for _, other := range ops.peers(target) {
		if slices.ContainsFunc(ops.dependent[other], func(name string) bool { return names[name] }) {
			return true
		}
	}
	return false
}

// declareObserved counts the parameter name, which an Expression transform
// turned into an observed, among the declared unknowns, at its place in the
// document.
func (ops operatorModels) declareObserved(name string) {
	comp := ops.components[scopeRoot(name)]
	if comp == nil || !comp.observed.has(name) {
		return
	}
	var order []string
	var collect func(model Model, path, pointer string)
	collect = func(model Model, path, pointer string) {
		for _, key := range orderedKeys(model.Variables, ops.file.declarationOrder(pointer+"/variables")) {
			order = append(order, path+"."+key)
		}
		for _, key := range orderedKeys(model.Subsystems, ops.file.declarationOrder(pointer+"/subsystems")) {
			if sub, ok := decodeSubsystemAs[Model](model.Subsystems[key]); ok {
				collect(sub, path+"."+key, pointer+"/subsystems/"+key)
			}
		}
	}
	collect(ops.file.Models[comp.name], comp.name, "/models/"+comp.name)
	inOrder := func(names []string) []string {
		var out []string
		for _, declared := range order {
			if slices.Contains(names, declared) {
				addName(&out, declared)
			}
		}
		for _, name := range names {
			addName(&out, name)
		}
		return out
	}
	comp.declaredUnknowns = inOrder(append(slices.Clone(comp.declaredUnknowns), name))
	comp.observed.keys = inOrder(comp.observed.keys)
}

// added is the axes of a state of shape that operator does not use: none when it
// is written for more axes than it names.
func (ops operatorModels) added(operator string, shape []string) []string {
	added := []string{}
	for _, axis := range shape {
		if !ops.used[operator][axis] {
			added = append(added, axis)
		}
	}
	if ops.rank[operator] > len(shape)-len(added) {
		return []string{}
	}
	return added
}

// declaredAt is the declared shape of `_var` in the model or subsystem at path.
func (ops operatorModels) declaredAt(path string) []string {
	for {
		if shape := ops.declared[path]; shape != nil {
			return shape
		}
		last := strings.LastIndexByte(path, '.')
		if last < 0 {
			return nil
		}
		path = path[:last]
	}
}

// frame is how the equations of b are read for state, a state of a; nil when
// they are read as authored. It refuses a state that lacks a declared axis.
func (ops operatorModels) frame(a, b *componentSystem, state string) (*stateFrame, error) {
	shape := a.stateVars.m[state].Shape
	var axes []string
	reordered := false
	for _, path := range sortedKeys(ops.declared) {
		if path != b.name && !strings.HasPrefix(path, b.name+".") {
			continue
		}
		declared := ops.declared[path]
		for _, axis := range declared {
			addName(&axes, axis)
		}
		reordered = reordered || !slices.Equal(declared, shape)
	}
	if len(shape) == 0 {
		if len(axes) > 0 {
			*ops.scalars = append(*ops.scalars, scalarPlaceholderState{b.name, state, axes})
		}
		return nil, nil
	}
	if err := missingPlaceholderAxis(b.name, state, axes, shape); err != nil {
		return nil, err
	}
	added := ops.added(b.name, shape)
	if len(added) == 0 && !reordered {
		return nil, nil
	}

	frame := &stateFrame{
		mountLift: mountLift{
			host: mountLiftHost{typed: ops.file.IndexSets}, axes: added, indexSets: map[string]any{},
			label:  fmt.Sprintf("operator_compose(%s + %s), the state '%s' of shape %v", a.name, b.name, state, shape),
			stored: map[string][]string{operatorPlaceholderVar: shape}, foreign: map[string]bool{},
		},
		state: shape,
	}
	for name, set := range ops.file.IndexSets {
		frame.indexSets[name] = jsonTree(set)
	}
	// The axes that every name has, and the unknowns that declare none. An axis
	// that a dependent unknown gains comes after its own.
	gained := map[string][]string{}
	full := mountLiftVariables{operatorPlaceholderVar: shape}
	var undeclared []mountLiftEquation
	define := func(name string, rhs Expression) {
		full[name] = nil
		undeclared = append(undeclared, mountLiftEquation{raw: map[string]any{"lhs": name, "rhs": rawExpression(rhs)}})
	}
	for _, operator := range append([]string{b.name}, ops.peers(b.name)...) {
		for _, name := range ops.dependent[operator] {
			gained[name] = ops.added(operator, shape)
			if own := ops.shapes[name]; own != nil {
				full[name] = slices.Concat(own, gained[name])
			} else if rhs, ok := ops.definitions[name]; ok {
				define(name, rhs)
			} else {
				full[name] = gained[name]
			}
		}
	}
	for _, component := range sortedKeys(ops.components) {
		comp := ops.components[component]
		for _, table := range []*varTable{comp.stateVars, comp.parameters, comp.observed} {
			for _, v := range table.slice() {
				if gained[v.Name] == nil {
					full[v.Name] = append([]string{}, v.Shape...)
				}
			}
		}
		for _, eq := range comp.equations {
			name, bare := eq.LHS.(string)
			if v, ok := comp.observed.m[name]; bare && ok && v.Shape == nil && gained[name] == nil {
				define(name, eq.RHS)
			}
		}
	}
	mountLift{shapes: full}.inferShapes(undeclared)
	for _, eq := range undeclared {
		name, _ := eq.raw["lhs"].(string)
		if full[name] == nil {
			full[name] = []string{} // a cycle spans nothing
		}
		if axes, dependent := gained[name]; dependent {
			own := slices.DeleteFunc(slices.Clone(full[name]), func(axis string) bool { return slices.Contains(axes, axis) })
			full[name] = slices.Concat(own, axes)
		}
	}
	frame.shapes = mountLiftVariables{}
	for name, axes := range full {
		own := slices.DeleteFunc(append([]string{}, axes...), func(axis string) bool { return slices.Contains(added, axis) })
		frame.shapes[name] = own
		if gained[name] != nil {
			frame.stored[name] = axes
		} else if name != operatorPlaceholderVar && len(own) < len(axes) {
			// An array of another component that has an added axis is read at the cell.
			frame.stored[name], frame.foreign[name] = axes, true
		}
	}
	return frame, nil
}

func missingPlaceholderAxis(operator, state string, axes, shape []string) error {
	for _, axis := range axes {
		if !slices.Contains(shape, axis) {
			return &PlaceholderAxisMissingError{Operator: operator, State: state, Shape: shape, Missing: axis}
		}
	}
	return nil
}

// checkLiftedAxes refuses a scalar state that is lifted onto a grid without an
// index set its operator model declares for `_var` (esm-spec §6.4, "Axes of
// `_var`").
func (ops operatorModels) checkLiftedAxes(flat *FlattenedSystem) error {
	for _, scalar := range *ops.scalars {
		state := scalar.state
		if survivor, ok := flat.Metadata.MergedVariableRenames[state]; ok {
			state = survivor
		}
		for _, v := range flat.StateVariables {
			if v.Name != state || len(v.Shape) == 0 {
				continue
			}
			if err := missingPlaceholderAxis(scalar.operator, state, scalar.axes, v.Shape); err != nil {
				return err
			}
		}
	}
	return nil
}

// stateFrame reads the equations of an operator model for one state of shape
// state. A nil frame reads them as authored.
type stateFrame struct {
	mountLift
	state []string
}

// lift is the equation lhs = rhs for the state, with the names as authored.
// placeholder is the declared shape of `_var` where the equation stands.
func (f *stateFrame) lift(lhs, rhs Expression, placeholder []string) (Expression, Expression, error) {
	if f == nil {
		return lhs, rhs, nil
	}
	l := f.mountLift
	if placeholder != nil {
		if len(l.axes) == 0 && slices.Equal(placeholder, f.state) {
			return lhs, rhs, nil
		}
		l.shapes = maps.Clone(l.shapes)
		l.placeholderRank = len(placeholder)
		order := slices.Clone(placeholder)
		for _, axis := range l.shapes[operatorPlaceholderVar] {
			if !slices.Contains(placeholder, axis) {
				order = append(order, axis)
			}
		}
		l.shapes[operatorPlaceholderVar] = order
	} else if len(l.axes) == 0 {
		return lhs, rhs, nil
	}
	left, right := rawExpression(lhs), rawExpression(rhs)
	eq := map[string]any{"lhs": left, "rhs": right}
	node, _ := left.(map[string]any)
	switch node["op"] {
	case "D":
		// Whatever the document calls time.
		eq["lhs"] = map[string]any{"op": "D", "args": node["args"], "wrt": "t"}
	case "faq":
		target, ok := derivativeAtCell(node)
		if !ok {
			break
		}
		eq["lhs"] = map[string]any{"op": "D", "args": []any{target}, "wrt": "t"}
		query, _ := right.(map[string]any)
		if liftFAQRank(query) == 0 {
			query = maps.Clone(node)
			query["expr"] = right
			eq["rhs"] = query
		} else if !sameLoops(node, query) {
			return nil, nil, l.unsupported("requires the loops of the left side of a derivative written per cell on its right side")
		}
	}
	if err := l.equation(eq, ""); err != nil {
		return nil, nil, err
	}
	if node["op"] != "D" {
		if derivative, ok := node["expr"].(map[string]any); ok && derivative["wrt"] != nil {
			if lifted, ok := eq["lhs"].(map[string]any); ok {
				lifted["expr"].(map[string]any)["wrt"] = derivative["wrt"]
			}
		}
		lhs = rawToExpression(eq["lhs"])
	}
	return lhs, rawToExpression(eq["rhs"]), nil
}

// declaration is the declaration v of an unknown with the added axes.
func (f *stateFrame) declaration(v FlattenedVariable) (FlattenedVariable, error) {
	if f == nil || len(f.axes) == 0 {
		return v, nil
	}
	name := v.Name
	v.Shape = slices.Clone(f.stored[name])
	var replicate func(value any, depth int) (any, error)
	replicate = func(value any, depth int) (any, error) {
		items, ok := value.([]any)
		if depth == 0 || !ok {
			return f.replicate(value, name)
		}
		out := make([]any, len(items))
		for i, item := range items {
			var err error
			if out[i], err = replicate(item, depth-1); err != nil {
				return nil, err
			}
		}
		return out, nil
	}
	if _, array := v.Default.([]any); array {
		var err error
		if v.Default, err = replicate(v.Default, len(v.Shape)-len(f.axes)); err != nil {
			return v, err
		}
	}
	return v, nil
}

// derivativeAtCell is the name x of the left side `faq(D(index(x, i…)); i…)`.
func derivativeAtCell(lhs map[string]any) (string, bool) {
	body, _ := lhs["expr"].(map[string]any)
	args, _ := body["args"].([]any)
	if body["op"] != "D" || len(args) != 1 {
		return "", false
	}
	target, _ := args[0].(map[string]any)
	read, _ := target["args"].([]any)
	output, _ := lhs["output_idx"].([]any)
	if target["op"] != "index" || len(read) == 0 || !slices.Equal(read[1:], output) {
		return "", false
	}
	name, ok := read[0].(string)
	return name, ok
}

// sameLoops reports whether the output loops of two `faq`s have the same ranges.
func sameLoops(left, right map[string]any) bool {
	outputs, others := liftStrings(left["output_idx"]), liftStrings(right["output_idx"])
	leftRanges, _ := left["ranges"].(map[string]any)
	rightRanges, _ := right["ranges"].(map[string]any)
	return slices.EqualFunc(outputs, others, func(a, b string) bool {
		x, errX := json.Marshal(leftRanges[a])
		y, errY := json.Marshal(rightRanges[b])
		return errX == nil && errY == nil && string(x) == string(y)
	})
}

// rawExpression is expr as decoded JSON, a float with an integer value kept a
// float. rawToExpression is the inverse.
func rawExpression(expr Expression) any {
	var keep func(v Expression) (Expression, error)
	keep = func(v Expression) (Expression, error) {
		switch n := v.(type) {
		case float64:
			if n == math.Trunc(n) && !math.IsInf(n, 0) {
				return json.Number(strconv.FormatFloat(n, 'e', -1, 64)), nil
			}
		case []any:
			out := make([]any, len(n))
			for i, item := range n {
				out[i], _ = keep(item)
			}
			return out, nil
		case ExprNode, *ExprNode:
			node, _ := asExprNode(n)
			out, err := mapExprChildren(node, keep)
			if err == nil && out.Value != nil {
				out.Value, _ = keep(out.Value)
			}
			return out, err
		}
		return v, nil
	}
	kept, err := keep(expr)
	if err != nil {
		kept = expr
	}
	return jsonTree(kept)
}
