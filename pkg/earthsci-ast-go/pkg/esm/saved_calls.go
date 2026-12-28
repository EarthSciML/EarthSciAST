package esm

import (
	"bytes"
	"encoding/json"
	"maps"
	"reflect"
	"slices"
	"strconv"
	"strings"
)

// Saving the operator calls of a loaded document (esm-spec §9.6.4 rule 5,
// "Load preservation"). The load expands every reference, and leaves with each
// expansion the call it came from: in the origin of an expansion that is an
// operator node, and at the holder of one that is a bare name or a literal,
// which can carry nothing itself (leafCalls). A save writes a call wherever
// expanding it against the definitions being saved gives exactly what the
// document holds there. An expansion that was edited is written as it stands,
// with the calls inside it that were not.

// leafCallsKey is the private key under which a JSON object that holds bare
// names or literals an application expanded to keeps their leafCalls.
const leafCallsKey = "__esm_leaf_calls"

// leafCalls is the call each bare name or literal was expanded from, by its
// position: the JSON pointer from its holder, without the leading "/".
type leafCalls map[string]string

// callText is the reference `node` as the JSON text a mark holds. It is text so
// that no edit of a loaded document can reach it.
func callText(node map[string]any) string {
	b, err := json.Marshal(node)
	if err != nil {
		return ""
	}
	return string(b)
}

// leafCallsOf is the leafCalls of `holder`, whose references are all expanded.
// The holder of a leaf is the operator node with it in a field that takes
// expressions, or outside any operator node the object it is a member of.
func (e *expander) leafCallsOf(holder map[string]any) leafCalls {
	if e.shapeEnv == nil || (e.inOperator > 0 && !isOperatorMap(holder)) {
		return nil
	}
	var out leafCalls
	var visit func(at string, v any)
	visit = func(at string, v any) {
		switch x := v.(type) {
		case []any:
			for i, item := range x {
				visit(at+"/"+strconv.Itoa(i), item)
			}
		case map[string]any:
			if hit := e.memo[reflect.ValueOf(x).Pointer()]; hit.leafCall != "" {
				if out == nil {
					out = leafCalls{}
				}
				out[at] = hit.leafCall
			}
		}
	}
	for k, v := range holder {
		if !isOperatorMap(holder) || slices.Contains(liftExpressionFields, k) {
			visit(escapeJSONPointerSegment(k), v)
		}
	}
	return out
}

// withoutMarks is a copy of the marked tree v without marks.
func withoutMarks(v any) any {
	switch x := v.(type) {
	case []any:
		out := make([]any, len(x))
		for i, item := range x {
			out[i] = withoutMarks(item)
		}
		return out
	case map[string]any:
		out := make(map[string]any, len(x))
		for k, item := range x {
			if k != templateOriginKey && k != leafCallsKey && k != templateArgumentKey && k != appliedNamesKey {
				out[k] = withoutMarks(item)
			}
		}
		return out
	}
	return v
}

// expansionHolder is a typed value with load provenance of its own: the origin
// of the expansion it is, and the calls of the leaves it holds.
type expansionHolder interface {
	expandedFrom() (*templateOrigin, leafCalls)
}

func (n ExprNode) expandedFrom() (*templateOrigin, leafCalls)            { return n.origin, n.leafCalls }
func (e Equation) expandedFrom() (*templateOrigin, leafCalls)            { return nil, e.leafCalls }
func (v VariableMapCoupling) expandedFrom() (*templateOrigin, leafCalls) { return nil, v.leafCalls }

// markMap puts the marks of the undecoded map `source` into its canonical copy
// `out`, in the form canonicalWalk.marks describes.
func (w canonicalWalk) markMap(out map[string]any, source reflect.Value) {
	marks := out
	if known, ok := w.raw[source.Pointer()]; ok {
		marks = known.marks
	}
	origin, _ := marks[templateOriginKey].(map[string]any)
	calls, _ := marks[leafCallsKey].(map[string]any)
	delete(out, templateOriginKey)
	delete(out, appliedNamesKey)
	delete(out, templateArgumentKey)
	delete(out, leafCallsKey)
	if call, ok := origin["call"].(string); ok {
		out[templateOriginKey] = call
	}
	if len(calls) > 0 {
		leaves := leafCalls{}
		for position, call := range calls {
			leaves[position], _ = call.(string)
		}
		out[leafCallsKey] = leaves
	}
}

// takeLeafCalls takes out of the raw component comp each leafCalls whose holder
// has no place for it once decoded: every one but those of operator nodes and
// equations, and those of the subsystems, which stay raw. They are by the JSON
// pointer of the holder in comp.
func takeLeafCalls(comp map[string]any) map[string]leafCalls {
	out := map[string]leafCalls{}
	var take func(at string, v any)
	take = func(at string, v any) {
		switch x := v.(type) {
		case []any:
			for i, item := range x {
				take(at+"/"+strconv.Itoa(i), item)
			}
		case map[string]any:
			if isOperatorMap(x) {
				return
			}
			if calls, ok := x[leafCallsKey].(leafCalls); ok {
				out[at] = calls
				delete(x, leafCallsKey)
			}
			for k, item := range x {
				take(at+"/"+escapeJSONPointerSegment(k), item)
			}
		}
	}
	for k, v := range comp {
		switch k {
		case "subsystems", "equations", "initialization_equations", "constraint_equations":
		default:
			take("/"+escapeJSONPointerSegment(k), v)
		}
	}
	return out
}

// valueAt is the value `position` (a key of leafCalls) names in the raw tree
// `holder`, and set replaces it. Neither exists where an edit removed the place.
func valueAt(holder any, position string) (value any, set func(any), ok bool) {
	value = holder
	for segment := range strings.SplitSeq(position, "/") {
		switch at := value.(type) {
		case map[string]any:
			key := strings.ReplaceAll(strings.ReplaceAll(segment, "~1", "/"), "~0", "~")
			value, ok = at[key]
			set = func(v any) { at[key] = v }
		case []any:
			i, err := strconv.Atoi(segment)
			if ok = err == nil && i < len(at); ok {
				value = at[i]
				set = func(v any) { at[i] = v }
			}
		default:
			ok = false
		}
		if !ok {
			return nil, nil, false
		}
	}
	return value, set, true
}

// callRestorer writes the calls of one component's expressions back, against
// the registry `named` the component is saved with.
type callRestorer struct {
	named   map[string]any
	enums   map[string]map[string]int
	renames map[string]string
	images  map[callImageKey]*callImage
}

type callImageKey struct {
	call string
	raw  bool
}

// callImage is the expansion of a call as a marked tree (canonicalWalk.marks),
// and the call to save for it.
type callImage struct {
	tree any
	call any
}

// renameDefinitions records that the definitions of a component are now named
// as `renames` gives them, by their names so far.
func (file *ESMFile) renameDefinitions(component string, renames map[string]string) {
	if len(renames) == 0 {
		return
	}
	known := file.definitionRenames[component]
	merged := maps.Clone(renames)
	for original, current := range known {
		if name, ok := renames[current]; ok {
			current = name
		}
		merged[original] = current
	}
	if file.definitionRenames == nil {
		file.definitionRenames = map[string]map[string]string{}
	}
	file.definitionRenames[component] = merged
}

// callRestorer is the callRestorer of the component keyed as in
// componentTemplates.
func (file *ESMFile) callRestorer(component string) *callRestorer {
	r := &callRestorer{
		enums:   file.Enums,
		renames: file.definitionRenames[component],
		images:  map[callImageKey]*callImage{},
	}
	if block := file.componentTemplates[component]; block != nil {
		r.named = block.m
	}
	return r
}

// restore is the marked tree `node` with each unchanged expansion replaced by
// its call, and without marks. raw says the tree is of a subsystem, which a
// load leaves undecoded. Below a marked node, copy before
// editing so a shared operand remains intact for later comparisons.
func (r *callRestorer) restore(node any, raw, shared bool) any {
	switch x := node.(type) {
	case []any:
		if shared {
			x = slices.Clone(x)
		}
		for i, item := range x {
			x[i] = r.restore(item, raw, shared)
		}
		return x
	case map[string]any:
		if call, ok := x[templateOriginKey].(string); ok {
			if saved := r.callFor(call, x, raw); saved != nil {
				return saved
			}
			shared = true
		}
		if shared {
			x = maps.Clone(x)
		}
		leaves, _ := x[leafCallsKey].(leafCalls)
		delete(x, templateOriginKey)
		delete(x, leafCallsKey)
		for k, item := range x {
			if isOperatorMap(x) && !slices.Contains(liftExpressionFields, k) {
				// No call may stand there: a range bound, a `reshape` extent.
				x[k] = withoutMarks(item)
				continue
			}
			x[k] = r.restore(item, raw || k == "subsystems", shared)
		}
		for _, position := range slices.Sorted(maps.Keys(leaves)) {
			value, set, ok := valueAt(x, position)
			if !ok {
				continue
			}
			if saved := r.callFor(leaves[position], value, raw); saved != nil {
				set(saved)
			}
		}
		return x
	}
	return node
}

// callFor is the call to save where the document holds `current`, a marked
// tree that was expanded from `call`; nil when it no longer is that expansion.
func (r *callRestorer) callFor(call string, current any, raw bool) any {
	key := callImageKey{call, raw}
	images, known := r.images[key]
	if !known {
		images = r.imageOf(call, raw)
		r.images[key] = images
	}
	// DeepEqual remembers visited map and slice pairs on the two DAGs.
	if images == nil || !reflect.DeepEqual(images.tree, current) {
		return nil
	}
	return images.call
}

// imageOf expands `call` as the load did; nil when it does not expand against
// the registry.
func (r *callRestorer) imageOf(call string, raw bool) *callImage {
	dec := json.NewDecoder(strings.NewReader(call))
	dec.UseNumber()
	var ref any
	if err := dec.Decode(&ref); err != nil {
		return nil
	}
	ref = renameApplyRefs(ref, r.renames)
	expanded, err := expandAllMarked(ref, r.named, "", map[string][]string{})
	if err != nil {
		return nil
	}
	if !raw && len(r.enums) > 0 {
		ref, err = lowerRawEnumOps(ref, r.enums, nil)
		if err != nil {
			return nil
		}
	}
	tree, err := r.markedImage(expanded, raw, make(map[uintptr]any))
	if err != nil {
		return nil
	}
	return &callImage{tree: tree, call: canonicalNumbers(withoutMarks(ref))}
}

// markedImage projects the expansion directly into the marked save tree.
// Repeated operands share their map, just as they do in the expander.
func (r *callRestorer) markedImage(v any, raw bool, seen map[uintptr]any) (any, error) {
	switch x := v.(type) {
	case map[string]any:
		key := reflect.ValueOf(x).Pointer()
		if known, ok := seen[key]; ok {
			return known, nil
		}
		out := make(map[string]any, len(x))
		seen[key] = out
		if !raw && len(r.enums) > 0 && x["op"] == OpEnum {
			args, _ := x["args"].([]any)
			lowered, err := lowerExprNodeEnums(ExprNode{Op: OpEnum, Args: args}, r.enums)
			if err != nil {
				return nil, err
			}
			out["op"], out["args"], out["value"] = OpConst, []any{}, lowered.(ExprNode).Value
		} else {
			typed := !raw && isOperatorMap(x)
			for k, child := range x {
				switch k {
				case templateOriginKey, templateArgumentKey, appliedNamesKey, leafCallsKey:
					continue
				}
				if typed {
					// Match ExprNode's omitempty fields and the structural slots
					// that normalizeExprNode leaves as json.Number tokens.
					switch k {
					case "attrs", "bindings", "regions", "values", "shape", "perm", "join":
						if child == nil || isEmptyValue(reflect.ValueOf(child)) {
							continue
						}
					}
					switch k {
					case "shape", "perm", "axis", "output_idx":
						out[k] = child
						continue
					}
				}
				value, err := r.markedImage(child, raw, seen)
				if err != nil {
					return nil, err
				}
				out[k] = value
			}
			if leaves, ok := x[leafCallsKey].(leafCalls); ok && len(leaves) > 0 {
				out[leafCallsKey] = leaves
			}
		}
		if origin, ok := x[templateOriginKey].(templateOrigin); ok && origin.Call != "" {
			out[templateOriginKey] = origin.Call
		}
		return out, nil
	case []any:
		out := make([]any, len(x))
		for i, child := range x {
			value, err := r.markedImage(child, raw, seen)
			if err != nil {
				return nil, err
			}
			out[i] = value
		}
		return out, nil
	case json.Number:
		if raw {
			f, err := x.Float64()
			if err != nil {
				return nil, err
			}
			return canonicalizeForJSON(f)
		}
		return canonicalizeForJSON(normalizeJSONNumber(x))
	case int, int64, float64:
		// A number a metaparameter or an edit gave is read as one written.
		text, err := json.Marshal(x)
		if err != nil {
			return nil, err
		}
		return r.markedImage(json.Number(text), raw, seen)
	default:
		return canonicalizeForJSON(v)
	}
}

// canonicalNumbers is a copy of the raw JSON tree v with its number tokens as a
// save spells them.
func canonicalNumbers(v any) any {
	switch x := v.(type) {
	case []any:
		out := make([]any, len(x))
		for i, item := range x {
			out[i] = canonicalNumbers(item)
		}
		return out
	case map[string]any:
		out := make(map[string]any, len(x))
		for k, item := range x {
			out[k] = canonicalNumbers(item)
		}
		return out
	case json.Number:
		if n, err := canonicalizeForJSON(normalizeJSONNumber(x)); err == nil {
			return n
		}
	}
	return v
}

// restoreCalls turns `root`, the marked tree of file, into the tree to save:
// each component with its unchanged expansions as calls and with the
// definitions the load kept for it, each coupling transform the same way
// against the component that receives it (esm-spec §10.4).
func restoreCalls(root map[string]any, file *ESMFile) {
	restorers := map[string]*callRestorer{}
	for _, kind := range templateComponentKinds {
		comps, _ := root[kind].(map[string]any)
		for name, raw := range comps {
			comp, ok := raw.(map[string]any)
			if !ok {
				continue
			}
			key := kind + "." + name
			r := file.callRestorer(key)
			restorers[key] = r
			prefix := kind + "/" + escapeJSONPointerSegment(name)
			for pointer, calls := range file.leafCalls[key] {
				if holder, _, ok := valueAt(root, prefix+pointer); ok {
					if at, ok := holder.(map[string]any); ok {
						at[leafCallsKey] = calls
					}
				}
			}
			r.restore(comp, false, false)
			if block := file.componentTemplates[key]; block != nil {
				comp["operators"] = orderedJSON{block}
			}
		}
	}
	coupling, _ := root["coupling"].([]any)
	for i, raw := range coupling {
		entry, ok := raw.(map[string]any)
		if !ok || i >= len(file.Coupling) {
			continue
		}
		r := &callRestorer{images: map[callImageKey]*callImage{}}
		vm, isMap := file.Coupling[i].(VariableMapCoupling)
		if isMap {
			owner, _, _ := strings.Cut(vm.To, ".")
			for _, kind := range templateComponentKinds {
				if known := restorers[kind+"."+owner]; known != nil {
					r = known
					break
				}
			}
		}
		r.restore(entry, false, false)
		if name, ok := entry["transform"].(string); ok && isMap && vm.applied != nil {
			// A string there is a named transform.
			entry["transform"] = map[string]any{"op": "+", "args": []any{name}}
		}
	}
}

// orderedJSON writes an operators block with its entries in their own order
// (esm-spec §9.6.4 rule 5).
type orderedJSON struct{ block *orderedMap }

func (o orderedJSON) MarshalJSON() ([]byte, error) {
	var b bytes.Buffer
	b.WriteByte('{')
	for i, k := range o.block.keys {
		if i > 0 {
			b.WriteByte(',')
		}
		key, err := json.Marshal(k)
		if err != nil {
			return nil, err
		}
		value, err := json.Marshal(canonicalNumbers(o.block.m[k]))
		if err != nil {
			return nil, err
		}
		b.Write(key)
		b.WriteByte(':')
		b.Write(value)
	}
	b.WriteByte('}')
	return b.Bytes(), nil
}
