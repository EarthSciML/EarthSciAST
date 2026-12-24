package esm

// Coupling-library files and `coupling_import` role binding (esm-spec
// §10.9–§10.11).
//
// A *coupling-library file* is a document whose payload is a top-level
// `coupling_roles` map plus a role-scoped `coupling` array. An assembly reuses
// it with a `{ "type": "coupling_import", "ref", "bind" }` coupling entry: at
// flatten the import expands into concrete variable_map / couple /
// operator_compose / event edges by substituting the bound actual component for
// every role-named top-level segment (the §10.10.2 occurrence surface).
//
// Expansion runs *inside* flatten (esm-spec §10.10.3), after subsystem mounting
// (which happens at load) and before the coupling-rule step, so every `bind`
// target resolves against fully-mounted components. The `coupling_import`
// source entry is preserved for round-trip; only the flattened system carries
// the expanded edges. This mirrors the TypeScript reference
// (pkg/earthsci-ast-ts/src/coupling-imports.ts).

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"
)

// couplingLibraryForbiddenKeys are the payload keys a coupling-library file
// MUST NOT declare (esm-spec §10.9).
var couplingLibraryForbiddenKeys = []string{
	"models",
	"reaction_systems",
	"data_sources",
	"domain",
	"index_sets",
	"metaparameters",
	"operators",
}

// roleBearingTypes are the coupling-entry types a library edge MAY carry
// (esm-spec §10.9).
var roleBearingTypes = map[string]bool{
	"variable_map":     true,
	"couple":           true,
	"operator_compose": true,
	"event":            true,
}

// CouplingImportOptions controls how `coupling_import` refs are resolved at
// flatten (mirrors the TS CouplingImportOptions).
type CouplingImportOptions struct {
	// BasePath is the directory import `ref`s resolve against. Defaults to ".".
	BasePath string
	// LoadRef resolves a `ref` string to a parsed coupling-library document
	// (raw JSON view). Defaults to a filesystem reader. Tests may supply an
	// in-memory resolver.
	LoadRef func(ref, basePath string) (map[string]any, error)
}

// isCouplingLibraryDoc reports whether `raw` has the coupling-library-file FORM
// (top-level `coupling_roles`, esm-spec §10.9). Presence of that key is the
// sole positive identifier of the file kind; payload purity is checked separately.
func isCouplingLibraryDoc(raw map[string]any) bool {
	if raw == nil {
		return false
	}
	_, has := raw["coupling_roles"]
	return has
}

// ---------------------------------------------------------------------------
// Reference rewriting — the §10.10.2 occurrence surface
// ---------------------------------------------------------------------------

type refFn func(ref string) string

func headSegment(ref string) string {
	if i := strings.Index(ref, "."); i >= 0 {
		return ref[:i]
	}
	return ref
}

// rewriteScopedRef replaces the top-level segment of a scoped reference with
// its bound actual. `"Fuel.w_0"` under `{ Fuel: "FuelModelLookup" }` ->
// `"FuelModelLookup.w_0"`; a dotted bind value (`{ Fuel: "Parent.Child" }`) ->
// `"Parent.Child.w_0"`. A segment not in `bind` is returned unchanged (e.g.
// bare `"t"`, literals).
func rewriteScopedRef(ref string, bind map[string]string) string {
	head := ref
	tail := ""
	if i := strings.Index(ref, "."); i >= 0 {
		head = ref[:i]
		tail = ref[i:]
	}
	if actual, ok := bind[head]; ok {
		return actual + tail
	}
	return ref
}

// rewriteExprRaw rewrites/visits every scoped reference inside a raw Expression
// tree. Numbers and other non-string/non-object leaves pass through unchanged;
// `apply_operator` bindings VALUES are free-variable targets
// (esm-spec §10.10.2) — Expressions in their own right.
func rewriteExprRaw(expr any, fn refFn) any {
	switch e := expr.(type) {
	case string:
		return fn(e)
	case []any:
		for i, child := range e {
			e[i] = rewriteExprRaw(child, fn)
		}
	case map[string]any:
		for field := range rawExprFields {
			child, present := e[field]
			if !present {
				continue
			}
			if field == "bindings" {
				if bindings, ok := child.(map[string]any); ok {
					for name, value := range bindings {
						bindings[name] = rewriteExprRaw(value, fn)
					}
				}
			} else {
				e[field] = rewriteExprRaw(child, fn)
			}
		}
	}
	return expr
}

// mapStringArrayRaw applies fn to every string element of a raw array in place.
func mapStringArrayRaw(v any, fn refFn) any {
	arr, ok := v.([]any)
	if !ok {
		return v
	}
	for i, el := range arr {
		if s, ok := el.(string); ok {
			arr[i] = fn(s)
		}
	}
	return arr
}

// rewriteEntryInPlace applies structFn to every structural system/scoped
// reference of a coupling edge and exprFn to every string inside its
// Expression fields (esm-spec §10.10.2). Translate keys and values and event
// affect left sides get structFn only when scoped: a bare endpoint is not a
// role site. Mutates `entry` in place (callers pass a clone).
func rewriteEntryInPlace(entry map[string]any, structFn, exprFn refFn) {
	t, _ := entry["type"].(string)
	switch t {
	case "variable_map":
		if s, ok := entry["from"].(string); ok {
			entry["from"] = structFn(s)
		}
		if s, ok := entry["to"].(string); ok {
			entry["to"] = structFn(s)
		}
		// A legacy string transform ("param_to_var", ...) is left alone; only an
		// Expression (operator-node object) transform carries scoped references.
		if tr, ok := entry["transform"].(map[string]any); ok {
			entry["transform"] = rewriteExprRaw(tr, exprFn)
		}

	case "couple":
		if sys, ok := entry["systems"]; ok {
			entry["systems"] = mapStringArrayRaw(sys, structFn)
		}
		if conn, ok := entry["connector"].(map[string]any); ok {
			if eqs, ok := conn["equations"].([]any); ok {
				for _, e := range eqs {
					eq, ok := e.(map[string]any)
					if !ok {
						continue
					}
					if s, ok := eq["from"].(string); ok {
						eq["from"] = structFn(s)
					}
					if s, ok := eq["to"].(string); ok {
						eq["to"] = structFn(s)
					}
					if ex, ok := eq["expression"]; ok && ex != nil {
						eq["expression"] = rewriteExprRaw(ex, exprFn)
					}
				}
			}
		}

	case "operator_compose":
		if sys, ok := entry["systems"]; ok {
			entry["systems"] = mapStringArrayRaw(sys, structFn)
		}
		// A translate endpoint may be bare (`"O3"`, or the `_var` placeholder,
		// esm-spec §10.2); only a SCOPED one has a top-level role segment.
		endpointFn := scopedOnly(structFn)
		if tr, ok := entry["translate"].(map[string]any); ok {
			next := make(map[string]any, len(tr))
			for k, v := range tr {
				nk := endpointFn(k)
				switch vv := v.(type) {
				case string:
					next[nk] = endpointFn(vv)
				case map[string]any:
					m, _ := deepCopyJSON(vv).(map[string]any)
					if s, ok := m["var"].(string); ok {
						m["var"] = endpointFn(s)
					}
					next[nk] = m
				default:
					next[nk] = v
				}
			}
			entry["translate"] = next
		}

	case "event":
		if conds, ok := entry["conditions"].([]any); ok {
			for i, c := range conds {
				conds[i] = rewriteExprRaw(c, exprFn)
			}
		}
		// An affect's left side may be the bare `_var` placeholder, which names
		// no role; only a scoped left side has a role segment.
		lhsFn := scopedOnly(structFn)
		rewriteAffect := func(a any) any {
			am, ok := a.(map[string]any)
			if !ok {
				return a
			}
			if s, ok := am["lhs"].(string); ok {
				am["lhs"] = lhsFn(s)
			}
			if r, ok := am["rhs"]; ok && r != nil {
				am["rhs"] = rewriteExprRaw(r, exprFn)
			}
			return am
		}
		if aff, ok := entry["affects"].([]any); ok {
			for i := range aff {
				aff[i] = rewriteAffect(aff[i])
			}
		}
		if aff, ok := entry["affect_neg"].([]any); ok {
			for i := range aff {
				aff[i] = rewriteAffect(aff[i])
			}
		}
		if trig, ok := entry["trigger"].(map[string]any); ok {
			if tt, _ := trig["type"].(string); tt == "condition" {
				if ex, ok := trig["expression"]; ok && ex != nil {
					trig["expression"] = rewriteExprRaw(ex, exprFn)
				}
			}
		}
		// esm 1.0.0 removes the event `functional_affect` and its
		// `discrete_parameters` list: a coupling event affects UNKNOWNS only, and
		// a handler now lives on the parameter it writes (`update.handler`), where
		// it needs no write list at all. There is nothing left on an event entry
		// to role-substitute beyond its conditions, trigger and affects.
	}
}

// scopedOnly applies fn to a scoped (dotted) reference and returns a bare name
// unchanged. A bare name has no top-level system segment, so it is not a role
// occurrence (esm-spec §10.10.2): it is neither checked against the declared
// roles nor substituted, and it does not count as a use of a role.
func scopedOnly(fn refFn) refFn {
	return func(ref string) string {
		if strings.Contains(ref, ".") {
			return fn(ref)
		}
		return ref
	}
}

// collectRoleSegments collects the top-level role segments a library edge
// references. `systems[]` entries and variable_map/connector `from`/`to`
// always name a role. Translate keys and values, event affect left sides and
// Expression strings name a role only when they are scoped references (contain
// a dot): a bare translate endpoint (`"O3"`), the `_var` placeholder and a bare
// Expression operand like `"t"` are not role sites (esm-spec §10.10.2).
func collectRoleSegments(edge map[string]any) map[string]bool {
	seen := map[string]bool{}
	clone, _ := deepCopyJSON(edge).(map[string]any)
	structFn := func(ref string) string {
		seen[headSegment(ref)] = true
		return ref
	}
	rewriteEntryInPlace(clone, structFn, scopedOnly(structFn))
	return seen
}

// ---------------------------------------------------------------------------
// Ref loading (mirrors the §9.7 template resolver)
// ---------------------------------------------------------------------------

func defaultLoadCouplingRef(ref, basePath string) (map[string]any, error) {
	// loadRefBytes unifies the http(s)-vs-local branch (isRemoteRef + stat/read);
	// a coupling library never has nested refs, so its base dir is discarded. The
	// plain error is re-wrapped in this loader's own diagnostic code.
	data, _, err := loadRefBytes(ref, basePath)
	if err != nil {
		if kept, ok := keptRefusal(err); ok {
			return nil, kept
		}
		return nil, newETErr(CodeCouplingImportUnresolved,
			fmt.Sprintf("coupling_import ref '%s' failed to load: %v", ref, err))
	}
	return parseCouplingRefView(ref, data)
}

func parseCouplingRefView(where string, data []byte) (map[string]any, error) {
	view, err := decodeJSONView(data)
	if err != nil {
		return nil, newETErr(CodeCouplingImportUnresolved,
			fmt.Sprintf("coupling-library ref '%s' is not valid JSON: %v", where, err))
	}
	return view, nil
}

// ---------------------------------------------------------------------------
// Library validation + expansion
// ---------------------------------------------------------------------------

// rejectImpureCouplingLibrary enforces top-level payload purity at load and import.
func rejectImpureCouplingLibrary(lib map[string]any, ref string) error {
	if !isCouplingLibraryDoc(lib) {
		return nil
	}
	for _, k := range couplingLibraryForbiddenKeys {
		if _, has := lib[k]; has {
			return newETErr(CodeCouplingLibraryIllegalPayload,
				fmt.Sprintf("coupling-library '%s' declares `%s` — a coupling library is nothing but roles + wiring (esm-spec §10.9)", ref, k))
		}
	}
	return nil
}

// expandCouplingImportEntry validates a resolved coupling-library document and
// expands one `coupling_import` entry into its concrete edges, bound to `bind`.
// Raises the esm-spec §10.11 diagnostics.
func expandCouplingImportEntry(lib map[string]any, ref string, bind map[string]string, file *ESMFile) ([]CouplingEntry, error) {
	if !isCouplingLibraryDoc(lib) {
		return nil, newETErr(CodeCouplingImportNotLibrary,
			fmt.Sprintf("coupling_import ref '%s' lacks top-level `coupling_roles` — not a coupling-library file (esm-spec §10.9)", ref))
	}

	if err := rejectImpureCouplingLibrary(lib, ref); err != nil {
		return nil, err
	}

	rolesMap, _ := lib["coupling_roles"].(map[string]any)
	roleNames := sortedKeys(rolesMap)
	if len(roleNames) == 0 {
		return nil, newETErr(CodeCouplingLibraryIllegalPayload,
			fmt.Sprintf("coupling-library '%s' declares no roles (esm-spec §10.9: `coupling_roles` is required, non-empty)", ref))
	}
	edges, _ := lib["coupling"].([]any)
	if len(edges) == 0 {
		return nil, newETErr(CodeCouplingLibraryIllegalPayload,
			fmt.Sprintf("coupling-library '%s' has an empty `coupling` array (esm-spec §10.9: required, non-empty)", ref))
	}

	roleSet := make(map[string]bool, len(roleNames))
	for _, r := range roleNames {
		roleSet[r] = true
	}

	// Edge-type + role-scope checks over the declared roles.
	usedRoles := map[string]bool{}
	for _, e := range edges {
		edge, ok := e.(map[string]any)
		if !ok {
			continue
		}
		et, _ := edge["type"].(string)
		if et == "coupling_import" {
			return nil, newETErr(CodeCouplingLibraryNestedImport,
				fmt.Sprintf("coupling-library '%s' contains a nested coupling_import (v1 forbids layering, esm-spec §10.9)", ref))
		}
		if _, hasImports := edge["operator_imports"]; et == "callback" || hasImports {
			return nil, newETErr(CodeCouplingLibraryIllegalPayload,
				fmt.Sprintf("coupling-library '%s' edge of type '%s' is not role-substitutable (no callback entries or edge-level operator_imports, esm-spec §10.9)", ref, et))
		}
		if !roleBearingTypes[et] {
			return nil, newETErr(CodeCouplingLibraryIllegalPayload,
				fmt.Sprintf("coupling-library '%s' contains an unsupported edge type '%s' (esm-spec §10.9)", ref, et))
		}
		segs := collectRoleSegments(edge)
		for _, seg := range sortedKeys(segs) {
			if !roleSet[seg] {
				return nil, newETErr(CodeCouplingEdgeUnknownRole,
					fmt.Sprintf("coupling-library '%s': edge references '%s', which is not a declared role (esm-spec §10.9)", ref, seg))
			}
			usedRoles[seg] = true
		}
	}
	for _, role := range roleNames {
		if !usedRoles[role] {
			return nil, newETErr(CodeCouplingRoleUnused,
				fmt.Sprintf("coupling-library '%s': role '%s' is declared but referenced by no edge (esm-spec §10.9)", ref, role))
		}
	}

	// Binding — total and checked (esm-spec §10.10.1).
	for _, key := range sortedKeys(bind) {
		if !roleSet[key] {
			return nil, newETErr(CodeCouplingImportUnknownRole,
				fmt.Sprintf("coupling_import ref '%s': bind key '%s' is not a declared role (esm-spec §10.10.1)", ref, key))
		}
	}
	for _, role := range roleNames {
		actual, ok := bind[role]
		if !ok {
			return nil, newETErr(CodeCouplingImportRoleUnbound,
				fmt.Sprintf("coupling_import ref '%s': role '%s' has no bind entry (binding is total, esm-spec §10.10.1)", ref, role))
		}
		if !resolvesToComponent(file, actual) {
			return nil, newETErr(CodeCouplingImportBindNotAComponent,
				fmt.Sprintf("coupling_import ref '%s': bind '%s' -> '%s' does not resolve to a component (esm-spec §10.10.1)", ref, role, actual))
		}
	}

	// Expand: substitute bound actuals for role names, one simultaneous rewrite.
	rw := func(r string) string { return rewriteScopedRef(r, bind) }
	registries, shapes := transformScope(file)
	expanded := make([]CouplingEntry, 0, len(edges))
	for i, e := range edges {
		edge, ok := e.(map[string]any)
		if !ok {
			continue
		}
		clone, _ := deepCopyJSON(edge).(map[string]any)
		rewriteEntryInPlace(clone, rw, scopedOnly(rw))
		// The load expanded the references in the transforms the document wrote;
		// the ones a library brings are expanded here.
		if named := transformRegistry(clone, registries); named != nil {
			res, err := expandAllMarked(clone, named, fmt.Sprintf("%s: coupling[%d].transform", ref, i), shapes)
			if err != nil {
				return nil, err
			}
			clone, _ = res.(map[string]any)
		}
		ce, err := rawEdgeToCouplingEntry(clone)
		if err != nil {
			return nil, err
		}
		expanded = append(expanded, ce)
	}
	return expanded, nil
}

// transformScope is what the references in a `variable_map` transform of `file`
// are read against: each component's operator registry, and every shaped
// variable's shape by scoped name.
func transformScope(file *ESMFile) (map[[2]string]map[string]any, map[string][]string) {
	registries := map[[2]string]map[string]any{}
	shapes := map[string][]string{}
	if file == nil {
		return registries, shapes
	}
	for key, block := range file.componentTemplates {
		kind, name, _ := strings.Cut(key, ".")
		named := make(map[string]any, len(block.keys))
		for _, def := range block.keys {
			named[def] = block.get(def)
		}
		registries[[2]string{kind, name}] = named
	}
	for name, model := range file.Models {
		for v, decl := range model.Variables {
			if dims := decl.Dims(); len(dims) > 0 {
				shapes[name+"."+v] = dims
			}
		}
	}
	return registries, shapes
}

// rawEdgeToCouplingEntry re-materializes a rewritten raw edge map into a typed
// CouplingEntry via the shared coupling-entry unmarshaler.
func rawEdgeToCouplingEntry(edge map[string]any) (CouplingEntry, error) {
	data, err := json.Marshal(edge)
	if err != nil {
		return nil, newETErr(CodeCouplingImportUnresolved,
			fmt.Sprintf("failed to re-encode expanded coupling edge: %v", err))
	}
	ce, err := UnmarshalCouplingEntry(data)
	if err != nil {
		return nil, newETErr(CodeCouplingImportUnresolved,
			fmt.Sprintf("failed to decode expanded coupling edge: %v", err))
	}
	return ce, nil
}

// resolvesToComponent resolves a `bind` value as a component path (esm-spec
// §10.10.1), walking models/reaction_systems then nested `subsystems`, never
// terminating on a variable. A `data_sources` entry is NOT a component from esm
// 1.0.0 and is deliberately not consulted: it cannot be a coupling endpoint, so
// binding a role to one must fail.
func resolvesToComponent(file *ESMFile, value string) bool {
	if file == nil {
		return false
	}
	segs := strings.Split(value, ".")
	top := segs[0]

	var subs map[string]any
	found := false
	if m, ok := file.Models[top]; ok {
		found = true
		subs = m.Subsystems
	} else if rs, ok := file.ReactionSystems[top]; ok {
		found = true
		subs = rs.Subsystems
	}
	if !found {
		return false
	}
	for i := 1; i < len(segs); i++ {
		if subs == nil {
			return false
		}
		node, ok := subs[segs[i]]
		if !ok {
			return false
		}
		nodeMap, ok := node.(map[string]any)
		if !ok {
			return false
		}
		subs, _ = nodeMap["subsystems"].(map[string]any)
	}
	return true
}

// expandCouplingImports expands every `coupling_import` entry in `file.Coupling`
// into concrete edges, splicing them in the position of the import entry
// (esm-spec §10.10.3). Returns the effective coupling slice, or nil if the file
// has no `coupling` block. Non-import entries pass through untouched; a file
// with no `coupling_import` entries needs no options and returns `file.Coupling`
// verbatim.
func expandCouplingImports(file *ESMFile, opts CouplingImportOptions) ([]CouplingEntry, error) {
	if file == nil {
		return nil, nil
	}
	coupling := file.Coupling
	if coupling == nil {
		return nil, nil
	}

	hasImport := false
	for _, e := range coupling {
		if e != nil && e.CouplingType() == "coupling_import" {
			hasImport = true
			break
		}
	}
	if !hasImport {
		return coupling, nil
	}

	loadRef := opts.LoadRef
	if loadRef == nil {
		loadRef = defaultLoadCouplingRef
	}
	// A document loaded from a known location resolves its relative imports
	// against that location (esm-spec §10.10 -> §4.7); the option is the base for
	// a document that carries none (built in memory, or loaded without a base).
	basePath := file.couplingImportBase
	if basePath == "" {
		basePath = opts.BasePath
	}
	if basePath == "" {
		basePath = "."
	}

	out := make([]CouplingEntry, 0, len(coupling))
	for _, e := range coupling {
		var imp CouplingImport
		switch v := e.(type) {
		case CouplingImport:
			imp = v
		case *CouplingImport:
			imp = *v
		default:
			out = append(out, e)
			continue
		}
		if imp.Type != "coupling_import" {
			out = append(out, e)
			continue
		}

		lib, err := loadRef(imp.Ref, basePath)
		if err != nil {
			var etErr *ExpressionTemplateError
			if errors.As(err, &etErr) {
				return nil, err
			}
			if kept, ok := keptRefusal(err); ok {
				return nil, kept
			}
			return nil, newETErr(CodeCouplingImportUnresolved,
				fmt.Sprintf("coupling_import ref '%s' failed to load: %v", imp.Ref, err))
		}

		// imp.Bind is only read downstream (validated + used as the rewrite
		// table), so pass it directly instead of a defensive copy.
		expanded, err := expandCouplingImportEntry(lib, imp.Ref, imp.Bind, file)
		if err != nil {
			return nil, err
		}
		out = append(out, expanded...)
	}
	return out, nil
}
