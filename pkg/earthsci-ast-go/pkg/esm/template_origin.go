package esm

import (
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
// ESMFile.templateOrigins for a node of an inline subsystem, which stays a raw
// map. The marks also hold what a save needs to write each expansion back as
// its call (saved_calls.go).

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
	// Call is the JSON text of the reference the node was expanded from, which
	// a save writes while the node is still its expansion (saved_calls.go).
	Call string `json:"call,omitempty"`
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
			for _, key := range []string{templateOriginKey, templateArgumentKey, appliedNamesKey, leafCallsKey} {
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
