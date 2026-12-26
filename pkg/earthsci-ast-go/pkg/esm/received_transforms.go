package esm

import (
	"encoding/json"
	"fmt"
	"maps"
	"slices"
	"strings"
)

// receivedTransforms is what a component being mounted receives from the
// coupling of the documents that mount it (esm-spec §10.4). A nil value
// receives nothing.
type receivedTransforms struct {
	// transforms are the expression transforms the component resolves, in
	// place in their coupling entries.
	transforms []receivedTransform
	// library reports that a `coupling_import` binds the component, so a
	// transform not known yet may ask for any of its definitions.
	library bool
	// reads are the transforms an enclosing component receives. It resolves
	// them, against a registry this component's definitions join.
	reads []any
}

// receivedTransform is a coupling entry and its `to` below the receiver.
type receivedTransform struct {
	path  string
	entry map[string]any
}

// receivers gives what each component of a document receives, by name.
type receivers func(name string) *receivedTransforms

// receiversOf reads the raw view's `coupling`.
func receiversOf(view map[string]any) receivers {
	byName := map[string]*receivedTransforms{}
	at := func(name string) *receivedTransforms {
		if byName[name] == nil {
			byName[name] = &receivedTransforms{}
		}
		return byName[name]
	}
	coupling, _ := view["coupling"].([]any)
	for _, raw := range coupling {
		if entry, name, ok := expressionTransformEntry(raw); ok {
			r := at(name)
			path := strings.TrimPrefix(entry["to"].(string), name)
			r.transforms = append(r.transforms, receivedTransform{path: path, entry: entry})
		}
	}
	for name := range libraryBoundComponents(view) {
		at(name).library = true
	}
	return func(name string) *receivedTransforms { return byName[name] }
}

// expressionTransformEntry reports whether raw is a `variable_map` coupling
// entry with an expression transform, and gives it with its receiving
// component, the first segment of `to`.
func expressionTransformEntry(raw any) (entry map[string]any, receiver string, ok bool) {
	entry, _ = raw.(map[string]any)
	if entry["type"] != "variable_map" {
		return nil, "", false
	}
	if _, isExpr := entry["transform"].(map[string]any); !isExpr {
		return nil, "", false
	}
	to, _ := entry["to"].(string)
	receiver, _, _ = strings.Cut(to, ".")
	return entry, receiver, receiver != ""
}

// libraryBoundComponents gives the top-level components a `coupling_import`
// entry binds a role to. The library's edges are expanded at flatten and their
// transforms resolve there (esm-spec §10.4), so each such component keeps every
// definition it can be asked for.
func libraryBoundComponents(view map[string]any) map[string]bool {
	out := map[string]bool{}
	coupling, _ := view["coupling"].([]any)
	for _, raw := range coupling {
		entry, _ := raw.(map[string]any)
		if entry["type"] != "coupling_import" {
			continue
		}
		bind, _ := entry["bind"].(map[string]any)
		for _, actual := range bind {
			if s, ok := actual.(string); ok {
				name, _, _ := strings.Cut(s, ".")
				out[name] = true
			}
		}
	}
	return out
}

// awaitsMount reports whether the raw component is a `{ref}` mount or holds one
// as a subsystem at any depth. Its registry is complete only once that mount
// resolves, so the transforms it receives resolve then (esm-spec §10.4).
func awaitsMount(component map[string]any) bool {
	_, isRef := component["ref"].(string)
	return isRef || hasNestedSubsystemRef(component)
}

// expressions gives every transform that may read the component's definitions.
func (r *receivedTransforms) expressions() []any {
	if r == nil {
		return nil
	}
	out := slices.Clone(r.reads)
	for _, t := range r.transforms {
		out = append(out, t.entry["transform"])
	}
	return out
}

// below gives what each subsystem of the component receives, by name.
func (r *receivedTransforms) below() receivers {
	return func(name string) *receivedTransforms {
		if r == nil {
			return nil
		}
		sub := &receivedTransforms{library: r.library, reads: r.expressions()}
		for _, t := range r.transforms {
			if path, ok := strings.CutPrefix(t.path, "."+name+"."); ok {
				sub.transforms = append(sub.transforms, receivedTransform{path: "." + path, entry: t.entry})
			}
		}
		return sub
	}
}

// rename follows, in the transforms, the names the definitions of each
// subsystem path took in the component's registry.
func (r *receivedTransforms) rename(renames map[string]map[string]string) {
	if r == nil {
		return
	}
	for _, t := range r.transforms {
		if rn := renames[transformSubsystem(t.entry)]; len(rn) > 0 {
			t.entry["transform"] = renameApplyRefs(t.entry["transform"], rn)
		}
	}
}

// lowerLeaf lowers the mounted leaf view with the transforms its component
// `name` receives as entries of its `coupling`, each left in the mounting
// document as that lowering wrote it. The leaf's own coupling is not its
// component's to resolve.
func (r *receivedTransforms) lowerLeaf(view map[string]any, name string, orders map[string][]string) error {
	if r == nil || len(r.transforms) == 0 || !hasTemplateMachinery(view) {
		return lowerExpressionTemplatesOrdered(view, orders)
	}
	entries := make([]any, len(r.transforms))
	for i, t := range r.transforms {
		entries[i] = map[string]any{"type": "variable_map", "to": name + t.path, "transform": t.entry["transform"]}
	}
	own, declared := view["coupling"]
	view["coupling"] = entries
	if err := lowerExpressionTemplatesOrdered(view, orders); err != nil {
		return err
	}
	for i, t := range r.transforms {
		t.entry["transform"] = entries[i].(map[string]any)["transform"]
	}
	if declared {
		view["coupling"] = own
	} else {
		delete(view, "coupling")
	}
	return nil
}

// mountedComponentName gives the component of the leaf view the edge mounts:
// the one its selector names, else the leaf's only one. It is empty when the
// edge names none, which the mount form refuses.
func mountedComponentName(view, edge map[string]any, form mountForm) string {
	if name, ok := edge[form.selector].(string); ok {
		return name
	}
	var names []string
	for _, kind := range templateComponentKinds {
		comps, _ := view[kind].(map[string]any)
		names = append(names, sortedKeys(comps)...)
	}
	if len(names) != 1 {
		return ""
	}
	return names[0]
}

// receivedByMounts gives what the still-unresolved mounts of the typed file
// receive, and a function that expands the transforms once those mounts have
// resolved and writes them back to file.Coupling. The typed file is this
// binding's expanded image, so no reference stays in it.
func (file *ESMFile) receivedByMounts() (receivers, func() error, error) {
	none := func(string) *receivedTransforms { return nil }
	noop := func() error { return nil }
	if len(file.Coupling) == 0 || (len(file.topLevelRefs) == 0 && !hasUnmountedRefs(file)) {
		return none, noop, nil
	}
	data, err := json.Marshal(map[string]any{"coupling": file.Coupling})
	if err != nil {
		return nil, nil, err
	}
	view, err := decodeJSONView(data)
	if err != nil {
		return nil, nil, err
	}
	awaits := map[string]bool{}
	for _, edges := range file.topLevelRefs {
		for name := range edges {
			awaits[name] = true
		}
	}
	for name, model := range file.Models {
		awaits[name] = awaits[name] || hasNestedSubsystemRef(map[string]any{"subsystems": model.Subsystems})
	}
	for name, rs := range file.ReactionSystems {
		awaits[name] = awaits[name] || hasNestedSubsystemRef(map[string]any{"subsystems": rs.Subsystems})
	}
	finish := func() error {
		coupling, _ := view["coupling"].([]any)
		for i, raw := range coupling {
			entry, receiver, ok := expressionTransformEntry(raw)
			// The load expanded the transforms of every other receiver.
			if !ok || !awaits[receiver] {
				continue
			}
			if err := file.expandTransformReferences(entry, i); err != nil {
				return err
			}
			if file.Coupling[i], err = rawEdgeToCouplingEntry(entry); err != nil {
				return err
			}
		}
		file.rememberTransforms()
		return nil
	}
	return receiversOf(view), finish, nil
}

// expandTransformReferences expands the definitions the transform of the raw
// coupling entry references against the registry of the component that owns its
// `to` (esm-spec §10.4). `index` is the entry's position in the coupling.
func (file *ESMFile) expandTransformReferences(entry map[string]any, index int) error {
	entry, owner, ok := expressionTransformEntry(entry)
	if !ok {
		return nil
	}
	kind := "models"
	if _, isModel := file.Models[owner]; !isModel {
		kind = "reaction_systems"
	}
	definitions := map[string]any{}
	if block := file.componentTemplates[kind+"."+owner]; block != nil {
		for _, n := range block.keys {
			definitions[n] = block.get(n)
		}
	}
	scope := fmt.Sprintf("coupling[%d].transform", index)
	beside := file.namesDeclaredBeside(entry["to"].(string))
	if err := newCalledBodies(definitions, kind+"."+owner).check(entry["transform"], beside, scope); err != nil {
		return err
	}
	expanded, err := expandTransform(entry, definitions, scope, file.scopedShapes())
	if err != nil {
		return err
	}
	maps.Copy(entry, expanded)
	return nil
}

// scopedShapes is the declared shape of each shaped variable by scoped name, as
// addScopedShapes gives it for a raw component.
func (file *ESMFile) scopedShapes() map[string][]string {
	shapes := map[string][]string{}
	for name, model := range file.Models {
		for v, decl := range model.Variables {
			if dims := decl.Dims(); len(dims) > 0 {
				shapes[name+"."+v] = dims
			}
		}
		addScopedShapes(shapes, name+".", map[string]any{"subsystems": model.Subsystems})
	}
	for name, rs := range file.ReactionSystems {
		addScopedShapes(shapes, name+".", map[string]any{"subsystems": rs.Subsystems})
	}
	return shapes
}
