package esm

import (
	"fmt"
	"math"
	"regexp"
	"slices"
	"sort"
	"strings"
)

// Static checks on every inline test (esm-spec §6.6), decidable from the document
// alone and so owed by every binding, executing or not:
//
//   - an assertion `variable` that is a bare name (element suffix removed) the
//     asserting component does not declare is `undefined_variable` (§6.6.3); a
//     dotted target names a declaration elsewhere and is resolved by the runtime;
//   - an `initial_conditions` / `parameter_overrides` key that matches no
//     declared name under the §6.6.2 rules is `unknown_override_key`; skipped
//     when the document still holds an unresolved `{ref}` mount a key could name
//     into;
//   - an assertion whose form does not match the declared rank of its target is
//     `assertion_rank_mismatch` (§6.6.5), and `coords` that name no single cell
//     of a shaped target are `assertion_coords_invalid` (§6.6.5 convention 1);
//   - inline array data an override or initial condition gives a shaped target
//     that disagrees with its shape is `inline_array_shape_mismatch` (§6.6.2).

const referenceMentionsTimeMessage = "inline `reference` mentions `t`, which esm-spec §6.6.5 does not admit: a reference's free variables are the field's dimension names, and its other names are the model's parameters. A reference is evaluated at build time, where the independent variable has no value, so `t` would silently read 0 rather than the asserted time."

func referenceMentionsTime(expr Expression, independent string) bool {
	if name, ok := expr.(string); ok {
		return name == independent
	}
	node, ok := asExprNode(expr)
	if !ok {
		return false
	}
	if _, bound := node.Ranges[independent]; bound || node.Var != nil && *node.Var == independent {
		return false
	}
	for _, axis := range node.OutputIdx {
		if axis == independent {
			return false
		}
	}
	found := false
	_, _ = mapExprChildren(node, func(child Expression) (Expression, error) {
		found = found || referenceMentionsTime(child, independent)
		return child, nil
	})
	return found
}

var inlineTestElementSuffix = regexp.MustCompile(`^(.*?)\[[^\]]*\]$`)

// stripElementSuffix turns `u[1]` into ("u", true); a name without an element
// suffix is returned unchanged.
func stripElementSuffix(name string) (string, bool) {
	if m := inlineTestElementSuffix.FindStringSubmatch(name); m != nil {
		return m[1], true
	}
	return name, false
}

// jsonPointerToken escapes one JSON Pointer reference token (RFC 6901).
func jsonPointerToken(key string) string {
	return strings.ReplaceAll(strings.ReplaceAll(key, "~", "~0"), "/", "~1")
}

// declaredOverrideNames holds the document's declared names qualified as a
// flatten qualifies them (`<component>.<name>`, `<component>.<subsystem>.<name>`
// at any depth), the component and subsystem names §6.6.2 rule 2 validates a
// key's leading segments against, and whether every mount is resolved.
type declaredOverrideNames struct {
	names      map[string]bool
	namespaces map[string]bool
	complete   bool
}

func (d *declaredOverrideNames) addRaw(prefix string, raw any) {
	component, ok := raw.(map[string]any)
	if !ok {
		d.complete = false
		return
	}
	if _, isRef := component["ref"]; isRef {
		d.complete = false
		return
	}
	d.namespaces[prefix[strings.LastIndex(prefix, ".")+1:]] = true
	for _, field := range []string{"variables", "species", "parameters"} {
		if decls, ok := component[field].(map[string]any); ok {
			for name := range decls {
				d.names[prefix+"."+name] = true
			}
		}
	}
	if subs, ok := component["subsystems"].(map[string]any); ok {
		for subName, sub := range subs {
			d.addRaw(prefix+"."+subName, sub)
		}
	}
}

func collectDeclaredOverrideNames(file *ESMFile) *declaredOverrideNames {
	d := &declaredOverrideNames{names: map[string]bool{}, namespaces: map[string]bool{}, complete: true}
	if len(file.topLevelRefs) > 0 {
		d.complete = false
	}
	for name, model := range file.Models {
		d.namespaces[name] = true
		for v := range model.Variables {
			d.names[name+"."+v] = true
		}
		for subName, sub := range model.Subsystems {
			d.addRaw(name+"."+subName, sub)
		}
	}
	for name, system := range file.ReactionSystems {
		d.namespaces[name] = true
		for sp := range system.Species {
			d.names[name+"."+sp] = true
		}
		for p := range system.Parameters {
			d.names[name+"."+p] = true
		}
		for subName, sub := range system.Subsystems {
			d.addRaw(name+"."+subName, sub)
		}
	}
	return d
}

// uniqueTarget resolves an override spelling whose declaration is unambiguous.
func (d *declaredOverrideNames) uniqueTarget(owner, key string) string {
	for _, exact := range []string{owner + "." + key, key} {
		if d.names[exact] {
			return exact
		}
	}
	parts := strings.Split(key, ".")
	for i := 1; i < len(parts); i++ {
		suffix := strings.Join(parts[i:], ".")
		if d.names[suffix] && namespacesContainAll(parts[:i], d.namespaces) {
			return suffix
		}
	}
	var target string
	for name := range d.names {
		if strings.HasSuffix(name, "."+key) {
			if target != "" {
				return ""
			}
			target = name
		}
	}
	return target
}

func namespacesContainAll(parts []string, namespaces map[string]bool) bool {
	for _, part := range parts {
		if !namespaces[part] {
			return false
		}
	}
	return true
}

// matches reports whether key reaches a declared name under §6.6.2 rules 1-3: an
// exact hit; a dotted suffix of the key that is a name, every dropped leading
// segment naming a component or subsystem; or the key a dotted suffix of some
// name. Ambiguity is a runtime diagnostic, so one match suffices.
func (d *declaredOverrideNames) matches(key string) bool {
	if d.names[key] {
		return true
	}
	parts := strings.Split(key, ".")
	for i := 1; i < len(parts); i++ {
		if !d.names[strings.Join(parts[i:], ".")] {
			continue
		}
		qualified := true
		for _, p := range parts[:i] {
			if !d.namespaces[p] {
				qualified = false
				break
			}
		}
		if qualified {
			return true
		}
	}
	tail := "." + key
	for name := range d.names {
		if strings.HasSuffix(name, tail) {
			return true
		}
	}
	return false
}

// validateInlineTests runs the static inline-test checks over every top-level
// component, in sorted order so the findings do not depend on map iteration.
func (s *structuralScan) validateInlineTests() {
	if s.file == nil {
		return
	}
	declared := collectDeclaredOverrideNames(s.file)
	for _, name := range sortedKeys(s.file.Models) {
		model := s.file.Models[name]
		shapes := map[string][]string{}
		for v, decl := range model.Variables {
			shapes[v] = nil
			if decl.Shape != nil {
				shapes[v] = *decl.Shape
			}
		}
		s.checkInlineTests(model.Tests, "/models/"+name, name, shapes, declared)
	}
	for _, name := range sortedKeys(s.file.ReactionSystems) {
		system := s.file.ReactionSystems[name]
		shapes := map[string][]string{}
		for sp := range system.Species {
			shapes[sp] = nil
		}
		for p, decl := range system.Parameters {
			shapes[p] = nil
			if decl.Shape != nil {
				shapes[p] = *decl.Shape
			}
		}
		s.checkInlineTests(system.Tests, "/reaction_systems/"+name, name, shapes, declared)
	}
}

func (s *structuralScan) checkInlineTests(tests []Test, componentPath, owner string,
	shapes map[string][]string, declared *declaredOverrideNames) {
	for ti, test := range tests {
		base := fmt.Sprintf("%s/tests/%d", componentPath, ti)
		if declared.complete {
			for _, field := range []struct {
				name, label string
				keys        map[string]any
			}{
				{"initial_conditions", "Initial condition", test.InitialConditions},
				{"parameter_overrides", "Override", test.ParameterOverrides},
			} {
				keys := make([]string, 0, len(field.keys))
				for k := range field.keys {
					keys = append(keys, k)
				}
				sort.Strings(keys)
				for _, key := range keys {
					bareKey, isElement := stripElementSuffix(key)
					path := fmt.Sprintf("%s/%s/%s", base, field.name, jsonPointerToken(key))
					if !declared.matches(bareKey) {
						s.addErr(StructuralError{
							Path:    path,
							Code:    ErrorUnknownOverrideKey,
							Message: fmt.Sprintf("Override key %q in %s matches no declared name", key, field.name),
							Details: map[string]any{"key": key, "field": field.name},
						})
					} else if value, isArray := field.keys[key].([]any); isArray {
						target := declared.uniqueTarget(owner, bareKey)
						if _, exact := field.keys[target]; exact && key == bareKey && key != target {
							continue
						}
						axes, found := declaredShapeOf(s.file, target)
						switch {
						case !found:
						case len(axes) == 0:
							s.addErr(StructuralError{
								Path:    path,
								Code:    ErrorArrayOverrideWithoutShape,
								Message: fmt.Sprintf("Inline array override %q in %s requires a non-empty shape", key, field.name),
								Details: map[string]any{"key": key, "field": field.name},
							})
						case !isElement:
							s.checkInlineArrayShape(value, axes, key, fmt.Sprintf("%s '%s' for variable '%s'", field.label, key, target), path, "§6.6.2")
						}
					}
				}
			}
		}
		for ai, assertion := range test.Assertions {
			if assertion.Expression != nil {
				continue
			}
			bare, isElement := stripElementSuffix(assertion.Variable)
			pointer := fmt.Sprintf("%s/assertions/%d", base, ai)
			qualified := s.qualifiedName(owner, bare)
			if referenceMentionsTime(assertion.Reference, s.indep) {
				axes, found := declaredShapeOf(s.file, owner+"."+bare)
				if !found && strings.Contains(bare, ".") {
					axes, found = declaredShapeOf(s.file, bare)
				}
				if found && !slices.Contains(axes, s.indep) {
					s.addErr(StructuralError{
						Path:    pointer + "/reference",
						Code:    ErrorReferenceMentionsTime,
						Message: strings.ReplaceAll(referenceMentionsTimeMessage, "`t`", "`"+s.indep+"`"),
						Details: map[string]any{"variable": s.indep},
					})
				}
			}
			if strings.Contains(bare, ".") {
				continue
			}
			shape, ok := shapes[bare]
			if !ok {
				s.addErr(StructuralError{
					Path:    pointer + "/variable",
					Code:    ErrorUndefinedVariable,
					Message: fmt.Sprintf("Variable %q referenced in assertion variable but not declared", qualified),
					Details: map[string]any{"variable": bare},
				})
				continue
			}
			if isElement {
				continue
			}
			selects := assertion.Coords != nil || assertion.Reduce != ""
			switch {
			case len(shape) > 0 && !selects:
				s.addErr(StructuralError{
					Path:    pointer,
					Code:    ErrorAssertionRankMismatch,
					Message: fmt.Sprintf("Assertion on shaped variable %q selects no scalar (give coords, reduce, or an element name)", qualified),
					Details: map[string]any{"variable": bare, "shape": shape},
				})
			case len(shape) == 0 && selects:
				s.addErr(StructuralError{
					Path:    pointer,
					Code:    ErrorAssertionRankMismatch,
					Message: fmt.Sprintf("Assertion on scalar variable %q carries coords or reduce", qualified),
					Details: map[string]any{"variable": bare, "shape": []string{}},
				})
			case len(shape) > 0 && assertion.Coords != nil:
				s.checkAssertionCoords(assertion.Coords, shape, bare, qualified, pointer)
			}
		}
	}
}

// loadTimeExtent is the extent of the index set axis when it is known at load
// (esm-spec §6.3): an `interval` whose `size` folded to an integer at the §9.7.6
// close and is not bound by a data source's `extent` (§8.9.4), or a
// `categorical` set (its member count). Any other axis — `derived`, `ragged`, an
// `extent`-sized interval, an undeclared name — has its extent only at build,
// and ok is false.
func (s *structuralScan) loadTimeExtent(axis string) (extent int, ok bool) {
	set, declared := s.file.IndexSets[axis]
	switch {
	case !declared:
		return 0, false
	case set.Kind == "interval" && set.Size != nil && !s.file.extentSizedSets[axis]:
		return *set.Size, true
	case set.Kind == "categorical":
		return len(set.Members), true
	}
	return 0, false
}

// loadTimeExtents is loadTimeExtent for every axis of shape; ok is false when
// any axis has no load-time extent.
func (s *structuralScan) loadTimeExtents(shape []string) ([]int, bool) {
	extents := make([]int, len(shape))
	for i, axis := range shape {
		extent, ok := s.loadTimeExtent(axis)
		if !ok {
			return nil, false
		}
		extents[i] = extent
	}
	return extents, true
}

// nestedArrayDims is the extents of a nested array read along its first
// elements, and whether the array is regular: every array at depth k holds
// dims[k] entries and every entry at depth len(dims) is a number.
func nestedArrayDims(value []any) (dims []int, regular bool) {
	for v := any(value); ; {
		arr, isArray := v.([]any)
		if !isArray {
			break
		}
		dims = append(dims, len(arr))
		if len(arr) == 0 {
			break
		}
		v = arr[0]
	}
	var check func(v any, depth int) bool
	check = func(v any, depth int) bool {
		if depth == len(dims) {
			_, isNumber := asNumber(v)
			return isNumber
		}
		arr, isArray := v.([]any)
		if !isArray || len(arr) != dims[depth] {
			return false
		}
		for _, el := range arr {
			if !check(el, depth+1) {
				return false
			}
		}
		return true
	}
	return dims, check(value, 0)
}

// checkInlineArrayShape reports `inline_array_shape_mismatch` at pointer when
// the inline array data value disagrees with the declared shape (esm-spec §6.3,
// §6.6.2): a ragged array, a wrong rank, or a wrong extent. It decides only when
// every axis of shape has a load-time extent; otherwise the build does. label
// names the value in the message ("Variable 'p'", "Override 'p'").
func (s *structuralScan) checkInlineArrayShape(value []any, shape []string, variable, label, pointer, section string) {
	extents, ok := s.loadTimeExtents(shape)
	if !ok {
		return
	}
	shapeText := "[" + strings.Join(shape, ", ") + "]"
	extentsText := strings.Join(strings.Fields(fmt.Sprint(extents)), ", ")
	dims, regular := nestedArrayDims(value)
	var fault string
	switch {
	case !regular:
		fault = fmt.Sprintf("inline array data is ragged; it does not match the declared shape %s with extents %s",
			shapeText, extentsText)
	case len(dims) != len(shape):
		fault = fmt.Sprintf("inline array data has rank %d but the declared shape %s has rank %d",
			len(dims), shapeText, len(shape))
	default:
		for k, extent := range extents {
			if dims[k] != extent {
				fault = fmt.Sprintf("inline array data has extent %d on axis '%s' but the declared extent is %d",
					dims[k], shape[k], extent)
				break
			}
		}
	}
	if fault == "" {
		return
	}
	s.addErr(StructuralError{
		Path:    pointer,
		Code:    ErrorInlineArrayShapeMismatch,
		Message: fmt.Sprintf("%s: %s (esm-spec %s)", label, fault, section),
		Details: map[string]any{"variable": variable, "shape": shape, "extents": extents},
	})
}

// checkAssertionCoords reports `assertion_coords_invalid` at pointer for the
// first fault of an assertion's `coords` on a shaped target (esm-spec §6.6.5
// convention 1): a key that is not an index set of shape (always decided), or —
// when that axis has a load-time extent — a position whose resolved index
// ceil(c − 1/2) lies outside 1..size, or an unpinned axis of extent > 1.
func (s *structuralScan) checkAssertionCoords(coords map[string]float64, shape []string, variable, qualified, pointer string) {
	report := func(axis, fault string) {
		s.addErr(StructuralError{
			Path:    pointer,
			Code:    ErrorAssertionCoordsInvalid,
			Message: fmt.Sprintf("Assertion on %q: %s (esm-spec §6.6.5)", qualified, fault),
			Details: map[string]any{"variable": variable, "shape": shape, "axis": axis},
		})
	}
	for _, key := range sortedKeys(coords) {
		if !slices.Contains(shape, key) {
			report(key, fmt.Sprintf("coords key '%s' is not an index set of its shape [%s]", key, strings.Join(shape, ", ")))
			return
		}
	}
	for _, axis := range shape {
		extent, known := s.loadTimeExtent(axis)
		if !known {
			continue
		}
		c, pinned := coords[axis]
		if !pinned {
			if extent > 1 {
				report(axis, fmt.Sprintf("coords leave axis '%s' (extent %d) unpinned", axis, extent))
				return
			}
			continue
		}
		if idx := math.Ceil(c - 0.5); idx < 1 || idx > float64(extent) {
			report(axis, fmt.Sprintf("coords %s = %g resolves to index %g, outside 1..%d", axis, c, idx, extent))
			return
		}
	}
}
