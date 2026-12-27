package esm

import (
	"encoding/json"
	"maps"
	"reflect"
	"slices"
	"strconv"
)

// Load provenance of a template expansion. The load expands every
// `apply_operator` reference, and the elementwise lift (esm-spec §9.6.11,
// flatten_elementwise.go) applies only to what came from one, so the load marks
// the root of each expansion. While the document is JSON the mark is a member
// under a private key. In a loaded file it is outside the document: in
// ExprNode.origin, ExprNode.argument and the `applied` members for a typed node, and in
// ESMFile.templateOrigins for a node of
// an inline subsystem, which stays a raw map.

// templateOriginKey is the private key a mark has in the JSON a load works on.
const templateOriginKey = "__esm_template_origin"

// templateArgumentKey is the private key that marks an array-valued `faq` that an
// argument put into an expansion.
const templateArgumentKey = "__esm_template_argument"

// markArgumentArrays is the binding arg of a reference with each array-valued
// `faq` in one of its value positions (itself, an operand of its elementwise
// operators, a subscript of an `index`, or the body or filter of a reduction)
// marked as an argument's. changed is false when arg has none. memo holds the
// answers so far: bindings share their subtrees.
func markArgumentArrays(arg any, memo expandMemo) (marked any, changed bool) {
	node, ok := arg.(map[string]any)
	if !ok || node[templateArgumentKey] != nil {
		return arg, false
	}
	key := reflect.ValueOf(node).Pointer()
	if hit, ok := memo[key]; ok {
		return hit.out, hit.changed
	}
	defer func() { memo[key] = expandMemoEntry{in: node, out: marked, changed: changed} }()
	op, _ := node["op"].(string)
	if outputs, _ := node["output_idx"].([]any); op == "faq" && isReduction(ExprNode{Op: op, OutputIdx: outputs}) {
		out := cloneMapAny(node)
		for _, part := range []string{"expr", "filter"} {
			if m, ch := markArgumentArrays(node[part], memo); ch {
				out[part], changed = m, true
			}
		}
		if !changed {
			return arg, false
		}
		return out, true
	}
	if op == "faq" {
		out := cloneMapAny(node)
		out[templateArgumentKey] = true
		return out, true
	}
	var fn *string
	if name, ok := node["fn"].(string); ok {
		fn = &name
	}
	args, _ := node["args"].([]any)
	if op != "index" && !isElementwiseNode(ExprNode{Op: op, Fn: fn}) || len(args) == 0 {
		return arg, false
	}
	operands := slices.Clone(args)
	for i, a := range args {
		if op == "index" && i == 0 {
			continue
		}
		if m, ch := markArgumentArrays(a, memo); ch {
			operands[i], changed = m, true
		}
	}
	if !changed {
		return arg, false
	}
	out := cloneMapAny(node)
	out["args"] = operands
	return out, true
}

// appliedNamesKey is the private key under which a JSON object that holds bare
// names an application expanded to keeps their appliedNames.
const appliedNamesKey = "__esm_applied_names"

// transformSourceKey is the private key under which a coupling entry whose
// transform was expanded keeps the transform as it was, for a save.
const transformSourceKey = "__esm_transform_source"

// transformSource is the reference form of an expanded transform.
type transformSource struct {
	to   string
	call json.RawMessage
	// The expansion and its origin as the load returned them. A transform that
	// differs was edited since, and is saved as it stands.
	expanded Expression
	applied  *templateOrigin
}

// expandTransform is the coupling entry with the references in its transform
// expanded against the registry `named` of the component that receives it, each
// expansion marked, and the transform as written under transformSourceKey.
func expandTransform(entry, named map[string]any, scope string, shapes map[string][]string) (map[string]any, error) {
	res, err := expandAllMarked(entry, named, scope, shapes)
	if err != nil {
		return nil, err
	}
	out := res.(map[string]any)
	var refs []string
	if collectApplyNames(&refs, entry["transform"]); shapes != nil && len(refs) > 0 {
		out[transformSourceKey] = entry["transform"]
	}
	return out, nil
}

// rememberTransforms records the expanded transforms as the load leaves them.
func (file *ESMFile) rememberTransforms() {
	for i, entry := range file.Coupling {
		if vm, ok := entry.(VariableMapCoupling); ok && vm.source != nil && vm.source.expanded == nil {
			source := *vm.source
			source.expanded, source.applied = cloneExpression(vm.Transform), vm.applied
			vm.source = &source
			file.Coupling[i] = vm
		}
	}
}

// cloneExpression is a copy of expr that shares no node, list or map with it.
func cloneExpression(expr Expression) Expression {
	switch e := expr.(type) {
	case ExprNode:
		return cloneTransformNode(e)
	case *ExprNode:
		if e == nil {
			return e
		}
		out := cloneTransformNode(*e)
		return &out
	case []any:
		out := cloneSlice(e)
		for i := range out {
			out[i] = cloneExpression(out[i])
		}
		return out
	case map[string]any:
		out := cloneMap(e)
		for k := range out {
			out[k] = cloneExpression(out[k])
		}
		return out
	}
	return expr
}

func cloneTransformNode(node ExprNode) ExprNode {
	out, _ := mapExprChildren(node, func(e Expression) (Expression, error) {
		return cloneExpression(e), nil
	})
	// mapExprChildren leaves literal payloads and operator metadata untouched.
	out.Value = cloneExpression(node.Value)
	out.Axis = cloneExpression(node.Axis)
	out.Shape = cloneExpression(node.Shape).([]any)
	out.Perm = cloneExpression(node.Perm).([]any)
	out.OutputIdx = cloneExpression(node.OutputIdx).([]any)
	out.Wrt, out.Dim = clonePtr(node.Wrt), clonePtr(node.Dim)
	out.Fn, out.Var = clonePtr(node.Fn), clonePtr(node.Var)
	out.Name, out.Units = clonePtr(node.Name), clonePtr(node.Units)
	out.Reduce, out.Semiring = clonePtr(node.Reduce), clonePtr(node.Semiring)
	out.Distinct = clonePtr(node.Distinct)
	out.ID, out.ExpectCadence = clonePtr(node.ID), clonePtr(node.ExpectCadence)
	return out
}

func clonePtr[T any](p *T) *T {
	if p == nil {
		return nil
	}
	v := *p
	return &v
}

// savedTransform is the transform to save for v: the call it was expanded from,
// or, for a bare name that is an expansion, the name in expression form, since a
// string there is a named transform. It is nil when v.Transform is saved as it
// stands. fromCall reports the first case.
func (v VariableMapCoupling) savedTransform() (transform any, fromCall bool) {
	s := v.source
	if s != nil && v.To == s.to && reflect.DeepEqual(v.applied, s.applied) && reflect.DeepEqual(v.Transform, s.expanded) {
		return s.call, true
	}
	if name, ok := v.Transform.(string); ok && v.applied != nil {
		return map[string]any{"op": "+", "args": []any{name}}, false
	}
	return nil, false
}

// appliedNames is the origin of each bare name an application expanded to, by
// the position its holder has it at: an operand's index in an operator node, or
// the member's name in an equation or a coupling entry. A bare name has no
// place for a mark of its own.
type appliedNames map[string]*templateOrigin

// operand is the origin of the i-th operand, nil when no application expanded to it.
func (a appliedNames) operand(i int) *templateOrigin {
	if a == nil {
		return nil
	}
	return a[strconv.Itoa(i)]
}

// templateOrigin says that a node is the root of a definition's expansion, or
// that a bare name is one (appliedNames).
type templateOrigin struct {
	Name string `json:"name"`
	// Dead holds the declared shape of each shaped variable that the dropped
	// binding of an unread parameter reads in a value position. The lift reads
	// such a binding at the cell too (esm-spec §9.6.11).
	Dead [][]string `json:"dead,omitempty"`
}

// originOf is the origin of the expansion of the reference node.
func originOf(node, named map[string]any, shapeEnv map[string][]string) templateOrigin {
	name, _ := node["name"].(string)
	origin := templateOrigin{Name: name}
	decl, _ := named[name].(map[string]any)
	bindings, _ := node["bindings"].(map[string]any)
	for _, param := range unreadParamNames(decl) {
		visitValuePositions(bindings[param], nil, 1, func(r valueRead) {
			if shape := shapeEnv[r.name]; len(shape) > 0 {
				origin.Dead = append(origin.Dead, shape)
			}
		}, nil)
	}
	return origin
}

// markedMaps is the marked nodes of a loaded file's inline subsystems, by map
// identity. Each entry holds its map, so the address is not reused.
type markedMaps map[uintptr]markedMap

type markedMap struct {
	node  map[string]any
	marks map[string]any
}

// takeTemplateOrigins moves the marks in the inline subsystems of file from the
// maps into file.templateOrigins.
func (file *ESMFile) takeTemplateOrigins() {
	var take func(v any)
	take = func(v any) {
		switch x := v.(type) {
		case []any:
			for _, e := range x {
				take(e)
			}
		case map[string]any:
			marks := map[string]any{}
			for _, key := range []string{templateOriginKey, templateArgumentKey, appliedNamesKey} {
				if mark, ok := x[key]; ok {
					marks[key] = mark
					delete(x, key)
				}
			}
			if len(marks) > 0 {
				if file.templateOrigins == nil {
					file.templateOrigins = markedMaps{}
				}
				file.templateOrigins[reflect.ValueOf(x).Pointer()] = markedMap{node: x, marks: marks}
			}
			for _, e := range x {
				take(e)
			}
		}
	}
	for _, model := range file.Models {
		take(model.Subsystems)
	}
	for _, system := range file.ReactionSystems {
		take(system.Subsystems)
	}
}

// withTemplateOrigins is file with the marks of its inline subsystems back in
// the maps, for Flatten to decode. file itself is not changed.
func (file *ESMFile) withTemplateOrigins() *ESMFile {
	if len(file.templateOrigins) == 0 {
		return file
	}
	var mark func(v any) any
	mark = func(v any) any {
		switch x := v.(type) {
		case []any:
			out := make([]any, len(x))
			for i, e := range x {
				out[i] = mark(e)
			}
			return out
		case map[string]any:
			out := make(map[string]any, len(x)+1)
			for k, e := range x {
				out[k] = mark(e)
			}
			maps.Copy(out, file.templateOrigins[reflect.ValueOf(x).Pointer()].marks)
			return out
		}
		return v
	}
	marked := *file
	marked.Models = maps.Clone(file.Models)
	for name, model := range marked.Models {
		if model.Subsystems != nil {
			model.Subsystems = mark(model.Subsystems).(map[string]any)
			marked.Models[name] = model
		}
	}
	marked.ReactionSystems = maps.Clone(file.ReactionSystems)
	for name, system := range marked.ReactionSystems {
		if system.Subsystems != nil {
			system.Subsystems = mark(system.Subsystems).(map[string]any)
			marked.ReactionSystems[name] = system
		}
	}
	return &marked
}
