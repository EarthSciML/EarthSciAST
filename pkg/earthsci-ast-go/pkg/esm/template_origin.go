package esm

import (
	"maps"
	"reflect"
)

// Load provenance of a template expansion. The load expands every
// `apply_operator` reference, and the elementwise lift (esm-spec §9.6.11,
// flatten_elementwise.go) applies only to what came from one, so the load marks
// the root of each expansion. While the document is JSON the mark is a member
// under a private key. In a loaded file it is outside the document: in
// ExprNode.origin for a typed node, and in ESMFile.templateOrigins for a node of
// an inline subsystem, which stays a raw map.

// templateOriginKey is the private key a mark has in the JSON a load works on.
const templateOriginKey = "__esm_template_origin"

// templateOrigin says that a node is the root of a definition's expansion. An
// expansion that is a bare name or a number has no node to mark; it holds
// nothing to lift.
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
	node   map[string]any
	origin any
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
			if origin, ok := x[templateOriginKey]; ok {
				delete(x, templateOriginKey)
				if file.templateOrigins == nil {
					file.templateOrigins = markedMaps{}
				}
				file.templateOrigins[reflect.ValueOf(x).Pointer()] = markedMap{node: x, origin: origin}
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
			if m, ok := file.templateOrigins[reflect.ValueOf(x).Pointer()]; ok {
				out[templateOriginKey] = m.origin
			}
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
