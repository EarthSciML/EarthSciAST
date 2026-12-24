package esm

import (
	"bytes"
	"encoding/json"
	"fmt"
	"path/filepath"
	"sort"
	"strings"
)

// ---------------------------------------------------------------------------
// Import-graph resolution (esm-spec §9.7.2 / §9.7.4 / §9.7.5)
// ---------------------------------------------------------------------------

// templateScope is everything one template-library file exports after
// resolution in its OWN scope: its effective template sequence (imports
// depth-first post-order, then own declarations; esm-spec §9.7.4), its
// instantiated `index_sets`, and its still-open metaparameter declarations
// (re-exported to the importer, esm-spec §9.7.6 binding site 2). All three
// maps preserve insertion order — the effective declaration order is
// normative for the §9.6.3 tie-break.
type templateScope struct {
	templates  *orderedMap
	indexSets  *orderedMap
	metaparams *orderedMap
}

func newTemplateScope() *templateScope {
	return &templateScope{
		templates:  newOrderedMap(),
		indexSets:  newOrderedMap(),
		metaparams: newOrderedMap(),
	}
}

func mergeNamed(dst *orderedMap, name string, decl any, code, what, origin string) error {
	if dst.has(name) {
		// Deep-equal redeclaration (a diamond import) dedups at first
		// occurrence; a non-equal collision is a conflict (§9.7.4/§9.7.5).
		same := jsonEqual(dst.get(name), decl)
		if code == CodeTemplateImportIndexSetConflict {
			same = rawIndexSetEqual(dst.get(name), decl)
		}
		if same {
			return nil
		}
		return newETErr(code,
			fmt.Sprintf("%s: %s '%s' collides with a non-deep-equal existing definition (esm-spec §9.7.4/§9.7.5)", origin, what, name))
	}
	dst.set(name, decl)
	return nil
}

// rawIndexSetEqual is mergeNamed's deep equality for two raw index-set
// declarations: jsonEqual, except that `"records": false` and an absent
// `records` are one declaration (esm-spec §8.5.1).
func rawIndexSetEqual(a, b any) bool {
	strip := func(v any) any {
		m, ok := v.(map[string]any)
		if !ok {
			return v
		}
		if r, ok := m["records"].(bool); !ok || r {
			return v
		}
		out := make(map[string]any, len(m))
		for k, x := range m {
			if k != "records" {
				out[k] = x
			}
		}
		return out
	}
	return jsonEqual(strip(a), strip(b))
}

func mergeScope(dst, src *templateScope, origin string) error {
	for _, n := range src.templates.keys {
		if err := mergeNamed(dst.templates, n, src.templates.get(n),
			CodeTemplateImportNameConflict, "template", origin); err != nil {
			return err
		}
	}
	for _, n := range src.indexSets.keys {
		if err := mergeNamed(dst.indexSets, n, src.indexSets.get(n),
			CodeTemplateImportIndexSetConflict, "index set", origin); err != nil {
			return err
		}
	}
	for _, n := range src.metaparams.keys {
		if err := mergeNamed(dst.metaparams, n, src.metaparams.get(n),
			CodeTemplateImportNameConflict, "metaparameter", origin); err != nil {
			return err
		}
	}
	return nil
}

// resolveImportsInto resolves each `operator_imports` entry of a
// document/component (depth-first post-order, esm-spec §9.7.2) and merges the
// resulting exported scope into `scope`. `imports` is the raw entries value (a
// nil / non-list value is a no-op). Relative refs resolve against baseDir; the
// cycle stack is threaded by value. This is the shared "resolve imports →
// mergeScope" head of processLibrary and the root/per-component branches of
// resolveTemplateMachinery.
func resolveImportsInto(scope *templateScope, imports any, baseDir string, stack []string, origin string) error {
	list, ok := imports.([]any)
	if !ok {
		return nil
	}
	for _, entry := range list {
		sub, err := resolveImportEntry(entry, baseDir, stack, origin)
		if err != nil {
			return err
		}
		if err := mergeScope(scope, sub, origin); err != nil {
			return err
		}
	}
	return nil
}

// mergeOwnTemplates validates a raw `operators` block and merges its
// entries — in declaration order, honouring `order` — into scope.templates
// (esm-spec §9.7.4). A nil block is a no-op. Shared "validate + merge own
// templates" step of processLibrary and resolveTemplateMachinery.
func mergeOwnTemplates(scope *templateScope, tpl map[string]any, order []string, origin string) error {
	if tpl == nil {
		return nil
	}
	if err := validateTemplates(tpl, origin); err != nil {
		return err
	}
	for _, n := range orderedKeysOf(tpl, order) {
		if err := mergeNamed(scope.templates, n, tpl[n],
			CodeTemplateImportNameConflict, "template", origin); err != nil {
			return err
		}
	}
	return nil
}

// mergeScopeExports merges an import scope's exported index sets and re-exported
// still-open metaparameters into the document-level registries docIsets /
// docMeta (esm-spec §9.7.5 / §9.7.6). Templates stay in the scope (published per
// component, or as the root library block). Shared by the root-library and the
// per-component import branches of resolveTemplateMachinery.
func mergeScopeExports(docIsets, docMeta *orderedMap, scope *templateScope, origin string) error {
	for _, n := range scope.indexSets.keys {
		if err := mergeNamed(docIsets, n, scope.indexSets.get(n),
			CodeTemplateImportIndexSetConflict, "index set", origin); err != nil {
			return err
		}
	}
	for _, n := range scope.metaparams.keys {
		if err := mergeNamed(docMeta, n, scope.metaparams.get(n),
			CodeTemplateImportNameConflict, "metaparameter", origin); err != nil {
			return err
		}
	}
	return nil
}

// instantiateScope performs per-edge metaparameter instantiation (esm-spec
// §9.7.6 binding site 1): substitute the bound names throughout the exported
// templates and index sets, then fold the structural sites that are now closed.
// A bound VALUE is a metaparameter expression (usually an integer literal, but
// possibly a symbolic `NX*NY` over the importer's still-open metaparameters);
// foldStructuralSites / foldIndexSetSizes leave any site still carrying a free
// name symbolic for the importer's own metaparameter close.
func instantiateScope(scope *templateScope, values map[string]any, ctx string) error {
	newT := newOrderedMap()
	for _, n := range scope.templates.keys {
		nd := substituteMetaparamsDecl(scope.templates.get(n), values)
		if err := foldStructuralSites(nd, ctx); err != nil {
			return err
		}
		newT.set(n, nd)
	}
	scope.templates = newT
	newIS := newOrderedMap()
	for _, n := range scope.indexSets.keys {
		newIS.set(n, substituteMetaparams(scope.indexSets.get(n), values))
	}
	if err := foldIndexSetSizes(newIS, ctx, false); err != nil {
		return err
	}
	scope.indexSets = newIS
	return nil
}

// canonicalImportRef returns the canonical (absolute) form of a local import
// ref used as the cycle-detection identity (esm-spec §4.7 path-scoped cycles):
// `${VAR}` tokens are expanded (expandRefEnv), then a relative ref is joined
// onto baseDir and made absolute. A remote (http/https) ref is its own
// canonical form, returned unchanged.
//
// Expanding HERE is what keeps the identity of `${LIB_ROOT}/grid.esm` and of
// the plain path it expands to one and the same key, so a document reached
// under both spellings is visited once and a cycle through an expanded ref is
// still detected.
//
// A standard-library ref (esm-spec §4.7) is identified by its
// `esm:std/<file>.esm` string.
func canonicalImportRef(ref, baseDir string) string {
	if identity, _, isStd := classifyStdRef(ref, baseDir); isStd {
		return identity
	}
	return canonicalRefPath(expandRefEnv(ref), baseDir)
}

// canonicalRefPath is canonicalImportRef for a ref whose `${VAR}` tokens are
// ALREADY expanded — the form loadRefBytes needs, which expands once on entry
// and must not expand a second time over a value that itself reads `${…}`.
func canonicalRefPath(ref, baseDir string) string {
	if isRemoteRef(ref) {
		return ref
	}
	p := ref
	if !filepath.IsAbs(p) {
		p = filepath.Join(baseDir, p)
	}
	abs, err := filepath.Abs(p)
	if err != nil {
		return p
	}
	return abs
}

// loadImportBytes loads a template-library `ref` (URL or path relative to
// baseDir) via the shared loadRefBytes loader, returning the raw bytes and the
// directory anchoring the target's own relative refs. A load failure (bad URL,
// missing/unreadable file) is wrapped in the `operator_import_unresolved`
// diagnostic; a relative ref inside a remote library has no resolvable base and
// fails as unresolved when encountered.
func loadImportBytes(ref, baseDir, origin string) ([]byte, string, error) {
	data, dir, err := loadRefBytes(ref, baseDir)
	if err != nil {
		if kept, ok := keptRefusal(err); ok {
			return nil, "", kept
		}
		return nil, "", newETErr(CodeTemplateImportUnresolved,
			fmt.Sprintf("%s: could not load template-library ref '%s': %v", origin, ref, err))
	}
	return data, dir, nil
}

// decodeJSONView decodes raw JSON bytes into an untyped map view, preserving
// numeric tokens as json.Number (via UseNumber) so the int/float wire
// distinction the metaparameter arithmetic depends on survives (esm-spec
// §5.4.1). Returns the decode error unwrapped; callers attach a diagnostic code.
func decodeJSONView(data []byte) (map[string]any, error) {
	var view map[string]any
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.UseNumber()
	if err := dec.Decode(&view); err != nil {
		return nil, err
	}
	return view, nil
}

// resolveImportEntry resolves ONE `operator_imports` entry
// (esm-spec §9.7.2): load the target (path-scoped cycle detection over
// canonical refs, as §4.7), verify library purity, resolve the target
// recursively in its own scope, instantiate at this edge's `bindings`, apply
// `only` visibility filtering, then apply the edge's `prefix`/`rename`/`rebind`
// (esm-spec §9.7.7).
//
// `stack` is the cycle-detection path of canonical refs, passed BY VALUE: the
// recursive descent extends its own copy with append(stack, canonical), so the
// caller's slice needs no pop and sibling edges cannot see each other's frame.
func resolveImportEntry(entry any, baseDir string, stack []string, origin string) (*templateScope, error) {
	entryObj, ok := entry.(map[string]any)
	if !ok {
		return nil, newETErr(CodeTemplateImportUnresolved,
			fmt.Sprintf("%s: operator_imports entries must be objects with a `ref` field", origin))
	}
	ref, ok := entryObj["ref"].(string)
	if !ok || ref == "" {
		return nil, newETErr(CodeTemplateImportUnresolved,
			fmt.Sprintf("%s: operator_imports entry requires a non-empty string `ref`", origin))
	}
	canonical := canonicalImportRef(ref, baseDir)
	for i, s := range stack {
		if s == canonical {
			cyc := append(append([]string{}, stack[i:]...), canonical)
			return nil, newETErr(CodeTemplateImportCycle,
				fmt.Sprintf("%s: import-graph cycle detected: %s (esm-spec §9.7.2)", origin, strings.Join(cyc, " -> ")))
		}
	}

	data, targetDir, err := loadImportBytes(ref, baseDir, origin)
	if err != nil {
		return nil, err
	}
	view, err := decodeJSONView(data)
	if err != nil {
		return nil, newETErr(CodeTemplateImportUnresolved,
			fmt.Sprintf("%s: template-library ref '%s' is not valid JSON: %v", origin, ref, err))
	}
	// Version gates on the target, judged against the library's own `esm`
	// (esm-spec §9.6.5, §4.7 "Each file is held to its own declared `esm`
	// version"): the template-machinery constructs, and declared `units` on an
	// expression node in a template body (§4.8.5 item 6).
	if err := RejectExpressionTemplatesPreV04(view); err != nil {
		return nil, err
	}
	if err := RejectTemplateImportsPreV08(view); err != nil {
		return nil, err
	}
	if err := rejectConstUnitsPreV12(view); err != nil {
		return nil, err
	}

	// Library purity (esm-spec §9.7.1): the reference mechanisms are disjoint —
	// a component/subsystem file, and a coupling-library file, are not
	// importable as a template library.
	if isCouplingLibraryDoc(view) {
		return nil, newETErr(CodeTemplateImportIsCouplingLibrary,
			fmt.Sprintf("%s: import target '%s' is a coupling-library file (has `coupling_roles`), not a template library (esm-spec §10.9)", origin, ref))
	}
	if !isTemplateLibraryDoc(view) {
		return nil, newETErr(CodeTemplateImportNotLibrary,
			fmt.Sprintf("%s: import target '%s' lacks top-level `operators` — not a template-library file (esm-spec §9.7.1)", origin, ref))
	}
	for _, k := range libraryForbiddenKeys {
		if _, has := view[k]; has {
			return nil, newETErr(CodeTemplateImportNotLibrary,
				fmt.Sprintf("%s: import target '%s' declares `%s` — not a pure template-library file (esm-spec §9.7.1)", origin, ref, k))
		}
	}
	schemaRes, err := validateJSONSchema(string(data))
	if err != nil {
		return nil, newETErr(CodeTemplateImportUnresolved,
			fmt.Sprintf("%s: import target '%s' failed schema validation: %v", origin, ref, err))
	}
	if !schemaRes.IsValid {
		msg := "schema invalid"
		if len(schemaRes.SchemaErrors) > 0 {
			msg = schemaRes.SchemaErrors[0].Message
		}
		return nil, newETErr(CodeTemplateImportUnresolved,
			fmt.Sprintf("%s: import target '%s' failed schema validation: %s", origin, ref, msg))
	}

	scope, err := processLibrary(view, extractTemplateOrders(string(data)),
		targetDir, append(stack, canonical), origin+" -> "+ref)
	if err != nil {
		return nil, err
	}

	// Edge metaparameter bindings (esm-spec §9.7.6 binding site 1). A binding
	// VALUE may be a metaparameter expression over the importer's metaparameters
	// (e.g. `NX*NY`); at an import edge the importer's names are not yet closed
	// (innermost-first), so the value is carried SYMBOLICALLY into the child and
	// folds when the importing document closes (§9.7.6 binding value flow).
	values := map[string]any{}
	if bindingsRaw, ok := entryObj["bindings"].(map[string]any); ok {
		for _, name := range sortedKeys(bindingsRaw) {
			if !scope.metaparams.has(name) {
				return nil, newETErr(CodeTemplateImportUnknownName,
					fmt.Sprintf("%s: import of '%s' binds metaparameter '%s', which the target neither declares nor re-exports (esm-spec §9.7.6)", origin, ref, name))
			}
			v, err := requireMetaExpr(bindingsRaw[name],
				fmt.Sprintf("%s: import of '%s', binding '%s'", origin, ref, name))
			if err != nil {
				return nil, err
			}
			// Carry the value symbolically into the child (its free names are the
			// importer's still-open metaparameters, folded at the importer's
			// close). Normalize numeric leaves to int64 so the child's structural
			// folds accept them; names stay symbolic.
			values[name] = coerceMetaExprInts(v)
		}
	}
	if len(values) > 0 {
		if err := instantiateScope(scope, values, origin+" -> "+ref); err != nil {
			return nil, err
		}
		for name := range values {
			scope.metaparams.delete(name)
		}
	}

	// `only` visibility filtering (esm-spec §9.7.2) — after the target's own
	// internal wiring resolved in its own scope.
	if onlyRaw, ok := entryObj["only"].([]any); ok {
		keep := map[string]bool{}
		for _, nRaw := range onlyRaw {
			n, ok := nRaw.(string)
			if !ok {
				return nil, newETErr(CodeTemplateImportUnknownName,
					fmt.Sprintf("%s: import of '%s' has an `only` entry %#v that is not a template-name string (esm-spec §9.7.2)", origin, ref, nRaw))
			}
			if !scope.templates.has(n) {
				return nil, newETErr(CodeTemplateImportUnknownName,
					fmt.Sprintf("%s: `only` names template '%s', which '%s' does not declare (esm-spec §9.7.2)", origin, n, ref))
			}
			keep[n] = true
		}
		// esm-spec §9.7.2 / §9.6.4 rule 5 (Option B): `only` filters the
		// importer's EXPLICIT visibility, but the kept templates' bodies may
		// reference other "internal-wiring" templates that resolved in the
		// target's own scope (a BC rule referencing an interior stencil). With
		// bodies no longer inlined (§9.7.3), those referenced templates must be
		// carried along as the transitive reference closure, or the surviving
		// references would dangle. `only` is respected automatically —
		// materialization is by reference closure.
		closure := map[string]bool{}
		var stack []string
		for n := range keep {
			if decl, ok := scope.templates.get(n).(map[string]any); ok {
				collectApplyNames(&stack, decl["body"])
			}
		}
		for len(stack) > 0 {
			r := stack[len(stack)-1]
			stack = stack[:len(stack)-1]
			if keep[r] || closure[r] || !scope.templates.has(r) {
				continue
			}
			closure[r] = true
			if decl, ok := scope.templates.get(r).(map[string]any); ok {
				collectApplyNames(&stack, decl["body"])
			}
		}
		filtered := newOrderedMap()
		for _, n := range scope.templates.keys {
			if keep[n] || closure[n] {
				filtered.set(n, scope.templates.get(n))
			}
		}
		scope.templates = filtered
	}

	// Import-edge renaming / namespacing + free-name rebinding (esm-spec
	// §9.7.7) — after `bindings` instantiation and `only` filtering, before
	// the §9.7.4/§9.7.5 merge, so dedup/conflict checks see post-rename names.
	return applyEdgeRenames(scope, entryObj, origin, ref)
}

// processLibrary resolves a template-library document in its OWN scope: its
// imports (depth-first post-order), then its own templates / index sets /
// metaparameters appended in declaration order (esm-spec §9.7.4), then §9.7.3
// body composition — so a BC-layer body reference to an imported interior
// stencil closes here, before any `only` filtering by a downstream importer.
func processLibrary(view map[string]any, fileOrders map[string][]string,
	dir string, stack []string, origin string) (*templateScope, error) {
	scope := newTemplateScope()
	if err := resolveImportsInto(scope, view["operator_imports"], dir, stack, origin); err != nil {
		return nil, err
	}

	tpl, _ := view["operators"].(map[string]any)
	if err := lowerLibraryTemplateEnums(view, tpl, origin); err != nil {
		return nil, err
	}
	if err := mergeOwnTemplates(scope, tpl, fileOrders["/operators"], origin); err != nil {
		return nil, err
	}

	if isets, ok := view["index_sets"].(map[string]any); ok {
		for _, n := range orderedKeysOf(isets, fileOrders["/index_sets"]) {
			if err := mergeNamed(scope.indexSets, n, isets[n],
				CodeTemplateImportIndexSetConflict, "index set", origin); err != nil {
				return nil, err
			}
		}
	}

	mps, err := collectMetaparamDecls(view, origin, fileOrders["/metaparameters"])
	if err != nil {
		return nil, err
	}
	for _, n := range mps.keys {
		if err := mergeNamed(scope.metaparams, n, mps.get(n),
			CodeTemplateImportNameConflict, "metaparameter", origin); err != nil {
			return nil, err
		}
	}

	// §9.7.3 body composition in the library's own scope (decl objects are
	// mutated in place, so scope.templates sees the closed bodies).
	if err := composeTemplateBodies(scope.templates.m, origin); err != nil {
		return nil, err
	}
	if err := expandLibraryEnumCalls(view, scope.templates, tpl, origin); err != nil {
		return nil, err
	}
	// In the library's own scope, before an importing edge's `bindings`
	// instantiate the templates and consume the names it closes.
	if err := checkMetaparamLoopSymbols(scope.metaparams.keys, origin, scope.templates.m); err != nil {
		return nil, err
	}
	return scope, nil
}

// lowerLibraryTemplateEnums lowers the `enum` ops in a template library's OWN
// template bodies (tpl, IN PLACE) against the library's `enums` block
// (esm-spec §9.3), before the templates reach an importer whose block is a
// different one. An op spelled with one of a template's `params` stays open and
// resolves at the call site.
func lowerLibraryTemplateEnums(library, tpl map[string]any, origin string) error {
	if tpl == nil {
		return nil
	}
	if err := validateTemplates(tpl, origin); err != nil {
		return err
	}
	for _, name := range sortedKeys(tpl) {
		decl, ok := tpl[name].(map[string]any)
		if !ok {
			continue
		}
		body, has := decl["body"]
		if !has {
			continue
		}
		lowered, err := lowerLibraryTemplateBody(library, name, decl, body, origin)
		if err != nil {
			return err
		}
		decl["body"] = lowered
	}
	return nil
}

// lowerLibraryTemplateBody lowers the `enum` ops in body, a body of the
// library's template name (decl), against the library's `enums` block. An op
// spelled with one of decl's `params` stays open.
func lowerLibraryTemplateBody(library map[string]any, name string, decl map[string]any, body any, origin string) (any, error) {
	open := map[string]bool{}
	if params, ok := decl["params"].([]any); ok {
		for _, p := range params {
			if s, ok := p.(string); ok {
				open[s] = true
			}
		}
	}
	lowered, err := lowerEnumOpsForFile(library, body, open)
	if err != nil {
		if le, ok := err.(*EnumLoweringError); ok {
			return nil, newETErr(le.Code, fmt.Sprintf("%s: template '%s': %s — an `enum` op in a template library resolves against that library's own `enums` block (esm-spec §9.3)", origin, name, le.Message))
		}
		return nil, err
	}
	return lowered, nil
}

// expandLibraryEnumCalls resolves the `enum` symbols a template library binds
// in its OWN calls (esm-spec §9.3, §9.7.5). After lowerLibraryTemplateEnums,
// the only `enum` ops left in the library's scope are spelled with a template
// parameter. A call that binds such a parameter to a symbol is an instance
// (esm-spec §9.6.4 rule 3: the instance includes the symbols the call binds):
// the called template's body is lowered against the library's block for that
// instance, without expanding the call, and the call is re-pointed to the
// lowered body, registered as `<name>.variant<k>`. The authored template keeps
// its body: the importer may still call it with a symbol of its own, which
// resolves at the importer's call site. Instances follow the reference DAG (a
// call that forwards a bound symbol into another call lowers that one too). An
// op the lowering leaves spelled with the calling template's own parameter
// stays open for the importer's binding. Runs after composeTemplateBodies, so
// the reference DAG is acyclic. Mirrors the Julia `_expand_library_enum_calls!`.
func expandLibraryEnumCalls(library map[string]any, named *orderedMap, own map[string]any, origin string) error {
	if len(own) == 0 {
		return nil
	}
	bearing := templateOpBearing(named.m, func(op string) bool { return op == OpEnum })
	type instKey struct{ name, lits string }
	type inst struct {
		body any
		refs map[uintptr]libRef
	}
	insts := map[instKey]*inst{}
	var instOrder []instKey

	// boundSymbols is the symbols a reference n binds to the parameters of its
	// template, as literals or through lits (the enclosing instance's symbols).
	boundSymbols := func(n map[string]any, callerParams map[string]bool, lits map[string]string) (string, map[string]string, bool) {
		nm, ok := n["name"].(string)
		if !ok || !bearing[nm] {
			return "", nil, false
		}
		b, ok := n["bindings"].(map[string]any)
		if !ok {
			return "", nil, false
		}
		syms := map[string]string{}
		for k, v := range b {
			vs, ok := v.(string)
			if !ok {
				continue
			}
			if callerParams[vs] {
				if l, has := lits[vs]; has {
					syms[k] = l
				}
			} else {
				syms[k] = vs
			}
		}
		if len(syms) == 0 {
			return "", nil, false
		}
		return nm, syms, true
	}

	var instance func(name string, syms map[string]string) (instKey, error)
	repoint := func(body any, callerParams map[string]bool, lits map[string]string) (any, map[uintptr]libRef, error) {
		refs := map[uintptr]libRef{}
		memo := map[uintptr]any{}
		var walk func(x any) (any, bool, error)
		walk = func(x any) (any, bool, error) {
			switch v := x.(type) {
			case []any:
				var out []any
				for i, c := range v {
					nc, ch, err := walk(c)
					if err != nil {
						return nil, false, err
					}
					if ch && out == nil {
						out = make([]any, len(v))
						copy(out, v[:i])
					}
					if out != nil {
						out[i] = nc
					}
				}
				if out == nil {
					return v, false, nil
				}
				return out, true, nil
			case map[string]any:
				key := mapPtr(v)
				if r, hit := memo[key]; hit {
					rm, _ := r.(map[string]any)
					return r, rm == nil || mapPtr(rm) != key, nil
				}
				var out map[string]any
				apply := isApplyMap(v)
				for _, k := range sortedKeys(v) {
					if apply && k == "name" {
						continue
					}
					nv, ch, err := walk(v[k])
					if err != nil {
						return nil, false, err
					}
					if ch {
						if out == nil {
							out = cloneMapAny(v)
						}
						out[k] = nv
					}
				}
				if apply {
					if nm, syms, ok := boundSymbols(v, callerParams, lits); ok {
						ik, err := instance(nm, syms)
						if err != nil {
							return nil, false, err
						}
						if out == nil {
							out = cloneMapAny(v)
						}
						refs[mapPtr(out)] = libRef{node: out, key: ik.name + "\x1f" + ik.lits}
					}
				}
				if out == nil {
					memo[key] = v
					return v, false, nil
				}
				memo[key] = out
				return out, true, nil
			}
			return x, false, nil
		}
		out, _, err := walk(body)
		return out, refs, err
	}
	instance = func(name string, syms map[string]string) (instKey, error) {
		decl, _ := named.get(name).(map[string]any)
		params := templateParams(decl)
		lits := map[string]string{}
		litsAny := map[string]any{}
		for _, p := range params {
			if v, ok := syms[p]; ok {
				lits[p] = v
				litsAny[p] = v
			}
		}
		key := instKey{name, canonicalCompact(litsAny)}
		if _, ok := insts[key]; ok {
			return key, nil
		}
		body := decl["body"]
		// The bound symbols, written into the `enum` ops that spell them.
		subst := substituteEnumArgs(body, lits)
		var openParams []any
		callerParams := map[string]bool{}
		for _, p := range params {
			callerParams[p] = true
			if _, ok := lits[p]; !ok {
				openParams = append(openParams, p)
			}
		}
		openDecl := map[string]any{"params": openParams, "body": subst}
		lowered, err := lowerLibraryTemplateBody(library, name, openDecl, subst, origin)
		if err != nil {
			return key, err
		}
		lowered, refs, err := repoint(lowered, callerParams, lits)
		if err != nil {
			return key, err
		}
		insts[key] = &inst{body: lowered, refs: refs}
		instOrder = append(instOrder, key)
		return key, nil
	}

	type ownEntry struct {
		name string
		body any
		refs map[uintptr]libRef
	}
	var ownRefs []ownEntry
	for _, name := range sortedKeys(own) {
		decl, ok := named.get(name).(map[string]any)
		if !ok {
			continue
		}
		body, has := decl["body"]
		if !has {
			continue
		}
		var refnames []string
		collectApplyNames(&refnames, body)
		calls := false
		for _, r := range refnames {
			if bearing[r] {
				calls = true
				break
			}
		}
		if !calls {
			continue
		}
		callerParams := map[string]bool{}
		for _, p := range templateParams(decl) {
			callerParams[p] = true
		}
		rb, refs, err := repoint(body, callerParams, map[string]string{})
		if err != nil {
			return err
		}
		ownRefs = append(ownRefs, ownEntry{name, rb, refs})
	}
	if len(insts) == 0 {
		return nil
	}
	// Name the instances children first: a template after every template its
	// instances' bodies reference; each distinct lowered body of a template is
	// `<name>.variant<k>`, k in the order of the bodies' canonical bytes.
	final := map[string]string{}
	rename := func(body any, refs map[uintptr]libRef) any {
		irefs := make(map[uintptr]instRef, len(refs))
		for p, r := range refs {
			irefs[p] = instRef(r)
		}
		return repointRefs(body, irefs, final)
	}
	var tnames []string
	byName := map[string][]instKey{}
	for _, k := range instOrder {
		if _, ok := byName[k.name]; !ok {
			tnames = append(tnames, k.name)
		}
		byName[k.name] = append(byName[k.name], k)
	}
	done := map[string]bool{}
	var nameTemplate func(t string)
	nameTemplate = func(t string) {
		if done[t] {
			return
		}
		done[t] = true
		for _, k := range byName[t] {
			for _, r := range insts[k].refs {
				nameTemplate(strings.SplitN(r.key, "\x1f", 2)[0])
			}
		}
		bodies := make([]any, len(byName[t]))
		canon := make([]string, len(byName[t]))
		for i, k := range byName[t] {
			bodies[i] = rename(insts[k].body, insts[k].refs)
			canon[i] = canonicalCompact(bodies[i])
		}
		seen := map[string]bool{}
		var distinct []string
		for _, c := range canon {
			if !seen[c] {
				seen[c] = true
				distinct = append(distinct, c)
			}
		}
		sort.Strings(distinct)
		names := map[string]string{}
		for i, c := range distinct {
			vn := fmt.Sprintf("%s.variant%d", t, i+1)
			for named.has(vn) {
				vn += "_"
			}
			nd := cloneMapAny(named.get(t).(map[string]any))
			for j := range canon {
				if canon[j] == c {
					nd["body"] = bodies[j]
					break
				}
			}
			named.set(vn, nd)
			names[c] = vn
		}
		for i, k := range byName[t] {
			final[k.name+"\x1f"+k.lits] = names[canon[i]]
		}
	}
	for _, t := range tnames {
		nameTemplate(t)
	}
	for _, e := range ownRefs {
		decl := cloneMapAny(named.get(e.name).(map[string]any))
		decl["body"] = rename(e.body, e.refs)
		named.set(e.name, decl)
	}
	return nil
}

// libRef is one re-pointed reference of the library-edge `enum` lowering: the
// reference node (held by identity) and the instance key it names.
type libRef struct {
	node map[string]any
	key  string
}

// substituteEnumArgs is body with each `enum` op argument that names a key of
// lits replaced by its symbol. Identity-preserving where nothing changes.
func substituteEnumArgs(body any, lits map[string]string) any {
	var walk func(x any) (any, bool)
	walk = func(x any) (any, bool) {
		switch v := x.(type) {
		case []any:
			var out []any
			for i, c := range v {
				nc, ch := walk(c)
				if ch && out == nil {
					out = make([]any, len(v))
					copy(out, v[:i])
				}
				if out != nil {
					out[i] = nc
				}
			}
			if out == nil {
				return v, false
			}
			return out, true
		case map[string]any:
			if op, _ := v["op"].(string); op == OpEnum {
				args, ok := v["args"].([]any)
				if !ok {
					return v, false
				}
				var na []any
				for i, a := range args {
					if s, ok := a.(string); ok {
						if l, has := lits[s]; has {
							if na == nil {
								na = append([]any(nil), args...)
							}
							na[i] = l
						}
					}
				}
				if na == nil {
					return v, false
				}
				n2 := cloneMapAny(v)
				n2["args"] = na
				return n2, true
			}
			var out map[string]any
			for _, k := range sortedKeys(v) {
				nv, ch := walk(v[k])
				if ch {
					if out == nil {
						out = cloneMapAny(v)
					}
					out[k] = nv
				}
			}
			if out == nil {
				return v, false
			}
			return out, true
		}
		return x, false
	}
	out, _ := walk(body)
	return out
}

// ---------------------------------------------------------------------------
// Root-document resolution (the load-time entry point)
// ---------------------------------------------------------------------------

// hasImportMachinery reports whether view carries any esm-spec §9.7 construct
// that resolveTemplateMachinery must process: a top-level `operators`
// / `metaparameters` / `operator_imports` block, or a per-component
// `operator_imports`. A document with none takes the legacy fast path.
func hasImportMachinery(view map[string]any) bool {
	if view == nil {
		return false
	}
	if _, has := view["operators"]; has {
		return true
	}
	if _, has := view["metaparameters"]; has {
		return true
	}
	if _, has := view["operator_imports"]; has {
		return true
	}
	for _, kind := range templateComponentKinds {
		comps, ok := view[kind].(map[string]any)
		if !ok {
			continue
		}
		for _, compRaw := range comps {
			if compObj, ok := compRaw.(map[string]any); ok {
				if _, has := compObj["operator_imports"]; has {
					return true
				}
			}
		}
	}
	return false
}

// resolveOpts is the esm-spec §4.7 mount context a resolveTemplateMachinery call
// runs under. The zero value is a ROOT document: nothing mounted is known, and
// this scope is the last that can close a name.
type resolveOpts struct {
	// mountDeclared widens the §9.7.6 site-4 check to the metaparameter names
	// declared by the documents this one mounts — see
	// collectMountDeclaredMetaparameters.
	mountDeclared map[string]bool
	// mountedLeaf says this call IS a §4.7 mount edge, so index-set sizes this
	// scope cannot close stay symbolic for the mounting registry to close
	// (§9.7.6 site 5).
	mountedLeaf bool
}

// resolveTemplateMachinery resolves every esm-spec §9.7 construct of the ROOT
// document `view`, IN PLACE (relative import refs resolve against `baseDir`):
// imports recursively with per-edge instantiation, `index_sets` merge,
// metaparameter close (`metaparameters` is the loader-API binding site 4;
// already-closed edge bindings win, then API bindings, then defaults) and
// fold, expression-position substitution, and — for a root library file —
// §9.7.3 body composition.
//
// `orders` is the path → key-order map recovered from the raw JSON
// (extractTemplateOrders); the resolver reads the root's declaration orders
// from it and WRITES each component's effective template sequence back into
// it, so the subsequent lowerExpressionTemplatesOrdered pass breaks
// declaration-order ties by the §9.7.4 effective sequence.
//
// After resolution no `operator_imports` key remains — that IS an
// import edge, consumed by the fixpoint (esm-spec §9.7.6). But the top-level
// `operators` registry and `metaparameters` block are DECLARATIONS,
// peers of `index_sets`, and they are restored VERBATIM from a pre-resolution
// snapshot: Option A expands CALL SITES; it does not delete DECLARATIONS
// (§9.6.4 rule 5). Returns false when the document carries no §9.7 machinery
// (the legacy fast path).
func resolveTemplateMachinery(view map[string]any, orders map[string][]string,
	baseDir string, metaparameters map[string]int64, opts resolveOpts) (bool, error) {
	if !hasImportMachinery(view) {
		// A binding naming something a MOUNTED document declares is meaningful
		// even here: this document has no §9.7 machinery of its own, and the
		// mount edge forwards the name into the leaf's own close. Only a name no
		// document in the assembly declares is the typo this refuses.
		var unknown []string
		for k := range metaparameters {
			if !opts.mountDeclared[k] {
				unknown = append(unknown, k)
			}
		}
		if len(unknown) > 0 {
			sort.Strings(unknown)
			return false, newETErr(CodeTemplateImportUnknownName,
				fmt.Sprintf("loader API binds metaparameter(s) %s which neither this document nor any document it mounts declares (esm-spec §9.7.6)", strings.Join(unknown, ", ")))
		}
		// A root document has no enclosing scope to close an axis it cannot size,
		// so a `size` naming a metaparameter nothing declares is refused here too
		// (§4.7, §9.7.6). A mounted leaf's stays symbolic for its host to close.
		if isets, ok := view["index_sets"].(map[string]any); ok && !opts.mountedLeaf {
			sizes := newOrderedMap()
			for _, n := range orderedKeysOf(isets, orders["/index_sets"]) {
				sizes.set(n, isets[n])
			}
			if err := foldIndexSetSizes(sizes, "document", true); err != nil {
				return false, err
			}
		}
		return false, nil
	}
	if orders == nil {
		orders = map[string][]string{}
	}
	stack := []string{}

	// Snapshot the §9.7.1 DECLARATIONS exactly as authored, BEFORE any phase
	// below composes a body, folds a metaparameter, or otherwise mutates the
	// working copies. Restored verbatim at the end (esm-spec §9.6.4 rule 5).
	// Deep copies, because a Go map is a reference: the working copies alias
	// these same sub-objects, and composeTemplateBodies / the folding phases
	// would otherwise rewrite the "snapshot" in place and emit a library's
	// EXPANDED form rather than the library itself.
	origTemplates, hasTemplates := view["operators"]
	if hasTemplates {
		origTemplates = deepCopyJSON(origTemplates)
	}
	origMetaparams, hasMetaparams := view["metaparameters"]
	if hasMetaparams {
		origMetaparams = deepCopyJSON(origMetaparams)
	}

	docMeta, err := collectMetaparamDecls(view, "document", orders["/metaparameters"])
	if err != nil {
		return false, err
	}
	docIsets := newOrderedMap()
	if isets, ok := view["index_sets"].(map[string]any); ok {
		for _, n := range orderedKeysOf(isets, orders["/index_sets"]) {
			docIsets.set(n, isets[n])
		}
	}

	// --- top-level templates + imports (root template-library file, §9.7.4) ---
	_, isLibrary := view["operators"]
	topTemplates := newOrderedMap()
	if isLibrary {
		topTemplates, err = resolveRootLibraryImports(view, orders, baseDir, stack, docIsets, docMeta)
		if err != nil {
			return false, err
		}
	}

	// --- per-component imports (models / reaction systems, §9.7.2) ---
	if err := resolveComponentImports(view, orders, baseDir, stack, docIsets, docMeta); err != nil {
		return false, err
	}

	// --- close this document's metaparameters (§9.7.6 sites 4-5) ---
	values, err := closeDocumentMetaparams(docMeta, metaparameters, opts.mountDeclared)
	if err != nil {
		return false, err
	}

	// --- §9.7.6 name-collision check: no shadowing of visible names ---
	if err := checkMetaparamNameCollisions(view, topTemplates, docMeta, docIsets); err != nil {
		return false, err
	}

	if isLibrary {
		// Without loader-API bindings the load is generic: the library's
		// metaparameters stay open (§9.7.6), and a size that names one is not
		// checked until it folds at a binding site.
		var env map[string]int64
		if len(metaparameters) > 0 {
			env = values
		}
		closed := make(map[string]any, docIsets.len())
		for n, d := range docIsets.m {
			closed[n] = foldMountContribution(d, env)
		}
		if err := rejectNegativeIndexSetSizes(closed); err != nil {
			return false, err
		}
	}

	// --- expression-position substitution of the closed values ---
	substituteClosedMetaparams(view, topTemplates, docIsets, values)

	// --- fold structural sites on the closed document ---
	// `mountedLeaf` says a MOUNTING document's registry will receive these index
	// sets and close them (§4.7 "Index-set merge"), so an axis this scope cannot
	// size stays symbolic instead of being `metaparameter_unbound` here. Without
	// it, whether a mounted leaf accepts an assembler-scoped axis turned on
	// hasImportMachinery — a whole-document boolean — so adding an
	// `operator_imports` entry for a library the leaf never calls
	// changed whether the leaf's shape resolved.
	if err := foldClosedDocument(view, topTemplates, docIsets, !opts.mountedLeaf); err != nil {
		return false, err
	}

	// --- root library file: compose bodies (VALIDATION only) ---
	if isLibrary {
		if err := composeTemplateBodies(topTemplates.m, "document"); err != nil {
			return false, err
		}
	}

	// esm-spec §9.6.4 rule 5: OPTION A EXPANDS CALL SITES; IT DOES NOT DELETE
	// DECLARATIONS.
	//
	// `operator_imports` IS an import edge — a directive consumed by
	// the fixpoint — and correctly does not survive `parse → emit`. But a
	// top-level `operators` registry and a top-level `metaparameters`
	// block (§9.7.1) are DECLARATIONS, peers of `index_sets`. Both survive
	// `parse → emit` VERBATIM, and a template-library file MUST round-trip to
	// ITSELF (§9.7.6 "Ordering within load").
	//
	// This code deleted both, reading "no §9.7 construct survives parse → emit"
	// — a retracted revision — as covering the declarations too. A pure library
	// file then emitted as `{esm, metadata, index_sets}`, carrying NONE of the
	// five top-level payload keys, which the schema's top-level `anyOf` rejects:
	// a conforming library was legal on disk and illegal the instant it was
	// loaded and re-emitted.
	//
	// The SNAPSHOTS are restored, not the working copies: topTemplates has had
	// its bodies composed and its metaparameters substituted, and emitting that
	// would round-trip a library to a DIFFERENT (expanded) library. Verbatim
	// means verbatim.
	delete(view, "operator_imports")
	if hasTemplates {
		view["operators"] = origTemplates
	}
	if hasMetaparams {
		view["metaparameters"] = origMetaparams
	}
	if docIsets.len() > 0 {
		view["index_sets"] = docIsets.m
	}
	return true, nil
}

// resolveRootLibraryImports resolves the ROOT document's own template-library
// imports and top-level `operators` (esm-spec §9.7.4, root-library
// case): imports merge depth-first post-order, then the declared templates, into
// a fresh scope; the scope's index sets and re-exported metaparameters flow into
// the document registries docIsets / docMeta. Returns the effective top-level
// template sequence.
func resolveRootLibraryImports(view map[string]any, orders map[string][]string,
	baseDir string, stack []string, docIsets, docMeta *orderedMap) (*orderedMap, error) {
	topscope := newTemplateScope()
	if err := resolveImportsInto(topscope, view["operator_imports"], baseDir, stack, "document"); err != nil {
		return nil, err
	}
	tpl, _ := view["operators"].(map[string]any)
	if err := mergeOwnTemplates(topscope, tpl, orders["/operators"], "document"); err != nil {
		return nil, err
	}
	if err := mergeScopeExports(docIsets, docMeta, topscope, "document"); err != nil {
		return nil, err
	}
	return topscope.templates, nil
}

// resolveComponentImports resolves each model / reaction-system component's own
// `operator_imports` (esm-spec §9.7.2) IN PLACE: imports merge
// depth-first post-order, then the component's own templates, into a fresh
// scope; the scope's index sets and metaparameters flow into docIsets / docMeta.
// The effective sequence (imports depth-first post-order, then local
// declarations) becomes the component's `operators` block — its
// published key order IS the §9.6.3 declaration order, written back into
// `orders` — and the consumed `operator_imports` key is stripped.
func resolveComponentImports(view map[string]any, orders map[string][]string,
	baseDir string, stack []string, docIsets, docMeta *orderedMap) error {
	for _, kind := range templateComponentKinds {
		comps, ok := view[kind].(map[string]any)
		if !ok {
			continue
		}
		for _, cname := range orderedKeysOf(comps, orders["/"+kind]) {
			comp, ok := comps[cname].(map[string]any)
			if !ok {
				continue
			}
			importsRaw, present := comp["operator_imports"]
			if !present || importsRaw == nil {
				continue
			}
			corigin := kind + "." + cname
			cscope := newTemplateScope()
			if err := resolveImportsInto(cscope, importsRaw, baseDir, stack, corigin); err != nil {
				return err
			}
			tplPath := "/" + kind + "/" + cname + "/operators"
			tpl, _ := comp["operators"].(map[string]any)
			if err := mergeOwnTemplates(cscope, tpl, orders[tplPath], corigin); err != nil {
				return err
			}
			if err := mergeScopeExports(docIsets, docMeta, cscope, corigin); err != nil {
				return err
			}
			comp["operators"] = cscope.templates.m
			orders[tplPath] = cscope.templates.keys
			delete(comp, "operator_imports")
		}
	}
	return nil
}

// closeDocumentMetaparams closes the document's metaparameters to concrete int64
// values (esm-spec §9.7.6 sites 4-5): a loader-API binding wins, else the
// declared `default`. A loader-API name the document does not declare is
// `operator_import_unknown_name`; a metaparameter still open after bindings and
// defaults is `metaparameter_unbound`.
//
// `mountDeclared` is the set of metaparameter names declared by the documents
// this one MOUNTS (esm-spec §4.7, either mount form, transitively). A loader-API
// binding may name one of those: it is meaningful even though this document does
// not declare it, because the mount edge forwards it into the leaf's own close
// for the names the leaf declares. Such a name is accepted and CONSUMED here —
// it closes nothing in this scope, so it is absent from the returned map. A name
// in NEITHER set is still a typo and still raises
// `operator_import_unknown_name`: bindings never invent metaparameters.
func closeDocumentMetaparams(docMeta *orderedMap, metaparameters map[string]int64,
	mountDeclared map[string]bool) (map[string]int64, error) {
	apiNames := make([]string, 0, len(metaparameters))
	for k := range metaparameters {
		apiNames = append(apiNames, k)
	}
	sort.Strings(apiNames)
	for _, k := range apiNames {
		if !docMeta.has(k) && !mountDeclared[k] {
			return nil, newETErr(CodeTemplateImportUnknownName,
				fmt.Sprintf("loader API binds metaparameter '%s', which neither this document nor any document it mounts declares (esm-spec §9.7.6)", k))
		}
	}
	values := map[string]int64{}
	var openNames []string
	for _, name := range docMeta.keys {
		if v, ok := metaparameters[name]; ok {
			values[name] = v
			continue
		}
		decl, _ := docMeta.get(name).(map[string]any)
		d, has := decl["default"]
		if !has || d == nil {
			openNames = append(openNames, name)
			continue
		}
		dv, err := metaparamInt(d, fmt.Sprintf("metaparameters.%s default", name))
		if err != nil {
			return nil, err
		}
		values[name] = dv
	}
	if len(openNames) > 0 {
		return nil, newETErr(CodeMetaparamUnbound,
			fmt.Sprintf("metaparameter(s) %s still open after edge bindings, loader-API bindings, and defaults (esm-spec §9.7.6)", strings.Join(openNames, ", ")))
	}
	return values, nil
}

// checkMetaparamLoopSymbols enforces esm-spec §9.7.6 for loop symbols: a
// metaparameter name must not spell a `ranges` key or `output_idx` entry of an
// Expression node anywhere in trees. Substitution rewrites every bare string that
// spells a bound metaparameter, and inside the node that binds it a loop symbol
// is exactly such a string, so no field rule can tell the two apart.
func checkMetaparamLoopSymbols(names []string, origin string, trees ...any) error {
	if len(names) == 0 {
		return nil
	}
	bound := map[string]struct{}{}
	for _, t := range trees {
		collectBoundSyms(bound, t)
	}
	for _, name := range names {
		if _, ok := bound[name]; ok {
			return newETErr(CodeMetaparamNameConflict,
				fmt.Sprintf("%s: metaparameter '%s' collides with a loop symbol (a `ranges` key or `output_idx` entry) (esm-spec §9.7.6)", origin, name))
		}
	}
	return nil
}

// checkMetaparamNameCollisions enforces esm-spec §9.7.6: a declared
// metaparameter name must not shadow any visible index-set / variable / species
// / parameter name, nor any loop symbol. A collision is
// `metaparameter_name_conflict`. No-op when the document declares no
// metaparameters.
func checkMetaparamNameCollisions(view map[string]any, topTemplates, docMeta, docIsets *orderedMap) error {
	if docMeta.len() == 0 {
		return nil
	}
	visible := map[string]bool{}
	for _, n := range docIsets.keys {
		visible[n] = true
	}
	for _, kind := range templateComponentKinds {
		comps, ok := view[kind].(map[string]any)
		if !ok {
			continue
		}
		for _, compRaw := range comps {
			compObj, ok := compRaw.(map[string]any)
			if !ok {
				continue
			}
			for _, blk := range []string{"variables", "species", "parameters"} {
				if b, ok := compObj[blk].(map[string]any); ok {
					for vn := range b {
						visible[vn] = true
					}
				}
			}
		}
	}
	for _, name := range docMeta.keys {
		if visible[name] {
			return newETErr(CodeMetaparamNameConflict,
				fmt.Sprintf("metaparameter '%s' collides with a visible variable/parameter/species/index-set name (esm-spec §9.7.6)", name))
		}
	}
	// Components carry their imported templates by now; topTemplates is a root
	// library's effective top-level sequence, imports included.
	return checkMetaparamLoopSymbols(docMeta.keys, "document", view, topTemplates.m)
}

// substituteClosedMetaparams substitutes the closed metaparameter values into
// every expression position of the document — component fields (template decls
// via substituteMetaparamsDecl, everything else via substituteMetaparams), the
// root library templates, and the document index sets (esm-spec §9.7.6). No-op
// when there are no closed values.
func substituteClosedMetaparams(view map[string]any, topTemplates, docIsets *orderedMap, values map[string]int64) {
	if len(values) == 0 {
		return
	}
	// The document close binds every metaparameter to a concrete integer;
	// substituteMetaparams takes a metaparameter-expression map (the same shape
	// an import edge carries symbolically), so lift the int64 close environment
	// into it.
	substVals := make(map[string]any, len(values))
	for k, v := range values {
		substVals[k] = v
	}
	for _, kind := range templateComponentKinds {
		comps, ok := view[kind].(map[string]any)
		if !ok {
			continue
		}
		for _, compRaw := range comps {
			comp, ok := compRaw.(map[string]any)
			if !ok {
				continue
			}
			for _, k := range sortedKeys(comp) {
				if k == "operators" {
					if tpl, ok := comp[k].(map[string]any); ok {
						for tn, td := range tpl {
							tpl[tn] = substituteMetaparamsDecl(td, substVals)
						}
						continue
					}
				}
				comp[k] = substituteMetaparamsField(k, comp[k], substVals)
			}
		}
	}
	for _, tn := range topTemplates.keys {
		topTemplates.m[tn] = substituteMetaparamsDecl(topTemplates.get(tn), substVals)
	}
	for _, n := range docIsets.keys {
		docIsets.m[n] = substituteMetaparams(docIsets.get(n), substVals)
	}
}

// foldClosedDocument folds the structural integer sites (aggregate ranges,
// makearray region bounds) of the closed document and the interval index-set
// sizes (esm-spec §9.7.6): components, then the root library templates, then the
// document index sets.
//
// `strict` says whether this document is the LAST scope that could close a name.
// At a ROOT document it is, so a still-open `size` is `metaparameter_unbound`.
// At a §4.7 mount edge it is NOT: the leaf resolves in its own scope, but its
// `index_sets` then merge into the MOUNTING document's registry (§4.7
// "Index-set merge") and close there, so a name the leaf cannot bind stays
// symbolic and travels up rather than failing here. That is §9.7.6 site 5's "a
// metaparameter an edge leaves unbound ... is closed at some enclosing
// document's close", applied to the axis the name sizes.
func foldClosedDocument(view map[string]any, topTemplates, docIsets *orderedMap, strict bool) error {
	for _, kind := range templateComponentKinds {
		comps, ok := view[kind].(map[string]any)
		if !ok {
			continue
		}
		for _, cname := range sortedKeys(comps) {
			if comp, ok := comps[cname].(map[string]any); ok {
				if err := foldStructuralSites(comp, kind+"."+cname); err != nil {
					return err
				}
			}
		}
	}
	for _, tn := range topTemplates.keys {
		if err := foldStructuralSites(topTemplates.get(tn), "document.operators."+tn); err != nil {
			return err
		}
	}
	return foldIndexSetSizes(docIsets, "document", strict)
}
