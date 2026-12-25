package esm

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"net/http"
	"path/filepath"
	"strings"
)

// ResolveSubsystemRefs walks all subsystem maps in models and reaction systems,
// resolving any entries that contain a "ref" field by loading and inlining the
// referenced ESM file content.
//
// Resolution rules:
//   - If ref starts with http:// or https://, fetch the file over HTTP.
//   - Otherwise, the ref is resolved as a local file path relative to basePath.
//   - Referenced files are parsed recursively, so nested refs are resolved.
//   - Circular references are detected and reported as errors.
//
// The function modifies file in-place, replacing reference objects with the
// resolved model or reaction system content.
func ResolveSubsystemRefs(file *ESMFile, basePath string) error {
	return resolveSubsystemRefsWithMeta(file, basePath, nil, nil)
}

// resolveSubsystemRefsWithMeta is ResolveSubsystemRefs threaded with the
// MOUNTING document's already-closed metaparameter environment (esm-spec §9.7.6
// binding site 3). A §4.7 subsystem ref is resolved as a complete document and
// folded to concrete integers at the mount, so each edge binding VALUE (a
// metaparameter expression, e.g. `NTGT = NX*NY`) folds IMMEDIATELY against this
// environment — unlike an import edge, whose values are carried symbolically.
// Load computes the root document's environment (declared defaults overlaid
// with the loader-API bindings) and passes it here BEFORE the root's
// metaparameters are consumed by the template-machinery resolver. Direct
// callers (which have no mounting metaparameters) pass nil.
//
// `apiMeta` is a DIFFERENT thing from `parentMeta` and the two must not be
// confused: it is the raw loader-API binding map (esm-spec §9.7.6 binding site
// 4) exactly as the caller supplied it, threaded down to seed each mount edge's
// close for the names the LEAF declares (§4.7 "Two mount forms, one mechanism").
// `parentMeta` is the mounting document's own closed environment — its declared
// defaults included — and forwarding THAT into a leaf would let an assembler's
// unrelated metaparameter silently resize a leaf axis the edge never bound.
func resolveSubsystemRefsWithMeta(file *ESMFile, basePath string, parentMeta, apiMeta map[string]int64) error {
	visited := make(map[string]bool)
	// The importing document's index_sets registry (esm-spec §4.7): a mounted
	// subsystem file's top-level index_sets merge into it, so a mounted mesh's
	// axes join the importer and a size disagreement fails loudly. Initialize an
	// empty registry so a mount can bring axes into a host that declares none.
	if file.IndexSets == nil {
		file.IndexSets = map[string]IndexSet{}
	}
	// `parentMeta` at the ROOT is the root document's closed environment, and the
	// registry it owns is the one every §4.7 contribution merges into — so the
	// two travel together down the walk, `rootEnv` staying fixed while
	// `parentMeta` narrows to each nested scope.
	// esm-spec §4.7 "Working precision crosses a mount": the root's effective
	// precision is its own declaration, else the default.
	precision := omittedPrecision(file.ESM)
	if file.Domain != nil && file.Domain.ElementType != nil {
		precision = *file.Domain.ElementType
	}
	// esm-spec §4.7 "A mounted document's data sources": what the mounts
	// contribute collects here and merges into the root's own registry, the
	// root's own entry winning a clash.
	mounted := newMountedSources(file.DataSources)
	received, finishTransforms, err := file.receivedByMounts()
	if err != nil {
		return err
	}
	if err := resolveSubsystemRefsInternal(file, basePath, visited, newIndexSetRegistry(file.IndexSets), mounted, parentMeta, apiMeta, parentMeta, precision, received); err != nil {
		return err
	}
	if err := finishTransforms(); err != nil {
		return err
	}
	return mergeMountedDataSourcesTyped(file, mounted)
}

// resolveSubsystemRefsInternal is the recursive implementation that tracks
// visited paths for circular reference detection and threads the importing
// document's index_sets registry (esm-spec §4.7 index-set merge) and its closed
// metaparameter environment (esm-spec §9.7.6 binding site 3).
func resolveSubsystemRefsInternal(file *ESMFile, basePath string, visited map[string]bool, registry *indexSetRegistry, sources *mountedSources, parentMeta, apiMeta, rootEnv map[string]int64, precision string, received receivers) error {
	// Top-level `models.<k>` / `reaction_systems.<k>` mount edges FIRST: the
	// component each one splices in may itself carry `subsystems`, and the walk
	// below is what resolves those.
	host := mountLiftHost{typed: maps.Clone(file.IndexSets), meta: parentMeta}
	lifted := map[string]bool{}
	for name, edge := range file.topLevelRefs[topLevelModelMount.section] {
		if edge["lift_over"] != nil {
			lifted[name] = true
		}
	}
	host.lifted = map[string]bool{}
	for _, edges := range file.topLevelRefs {
		for name, edge := range edges {
			if _, ok := edge["lift_over"]; ok {
				host.lifted[name] = true
			}
		}
	}
	if err := inlineTopLevelRefs(file, basePath, visited, registry, sources, host, apiMeta, rootEnv, precision, received); err != nil {
		return err
	}

	// Resolve subsystems in models. model.Subsystems is a map (reference type)
	// that resolveSubsystemMap mutates in place, so no write-back of the Model
	// struct into file.Models is needed. Each mounted component's authored key
	// orders land in file.keyOrders at the entry's pointer, as an inline
	// subsystem's do.
	for modelName, model := range file.Models {
		prefix := fmt.Sprintf("/models/%s/subsystems", modelName)
		landed := map[string]map[string][]string{}
		if err := resolveSubsystemMap(model.Subsystems, basePath, visited, registry, sources, host, apiMeta, nil, rootEnv, prefix, subsystemMount, precision, landed, received(modelName).below()); err != nil {
			return fmt.Errorf("model %q subsystems: %w", modelName, err)
		}
		file.graftMountedOrders(prefix, landed)
		// esm-spec §9.6.4 rule 1: the mounted leaves' definitions join the
		// model's registry.
		if err := file.mergeTypedMountedTemplates("models", modelName, model.Subsystems, received(modelName)); err != nil {
			return fmt.Errorf("model %q subsystems: %w", modelName, err)
		}
	}

	// Resolve subsystems in reaction systems (rs.Subsystems is likewise mutated
	// in place).
	for rsName, rs := range file.ReactionSystems {
		prefix := fmt.Sprintf("/reaction_systems/%s/subsystems", rsName)
		landed := map[string]map[string][]string{}
		if err := resolveSubsystemMap(rs.Subsystems, basePath, visited, registry, sources, host, apiMeta, nil, rootEnv, prefix, subsystemMount, precision, landed, received(rsName).below()); err != nil {
			return fmt.Errorf("reaction_system %q subsystems: %w", rsName, err)
		}
		file.graftMountedOrders(prefix, landed)
		if err := file.mergeTypedMountedTemplates("reaction_systems", rsName, rs.Subsystems, received(rsName)); err != nil {
			return fmt.Errorf("reaction_system %q subsystems: %w", rsName, err)
		}
	}
	file.takeTemplateOrigins()

	return refuseResolvedSiblingReads(file, lifted)
}

func refuseResolvedSiblingReads(file *ESMFile, lifted map[string]bool) error {
	if len(lifted) == 0 {
		return nil
	}
	b, err := json.Marshal(file.Models)
	if err != nil {
		return err
	}
	models, err := decodeJSONView(b)
	if err != nil {
		return err
	}
	return refuseLiftedSiblingReads(models, lifted)
}

// graftMountedOrders records, for each component resolveSubsystemMap mounted
// into the map at `holder`, that component's authored key orders under
// `holder/<key>` (see graftOrders). `landed` is resolveSubsystemMap's report.
func (esm *ESMFile) graftMountedOrders(holder string, landed map[string]map[string][]string) {
	if len(landed) == 0 {
		return
	}
	if esm.keyOrders == nil {
		esm.keyOrders = map[string][]string{}
	}
	for key, rel := range landed {
		graftOrders(esm.keyOrders, holder+"/"+key, rel)
	}
}

// extractTopLevelRefEdges snapshots every top-level `models.<k>` and
// `reaction_systems.<k>` MOUNT EDGE out of a document's JSON text, keyed by
// block and then by mount name.
//
// An entry is a mount edge when it carries a `ref` STRING and no inline
// `variables` (a model) or `species` (a reaction system) — the same test Rust
// and Python apply to the `oneOf [component, SubsystemRef]` union the schema
// gives each entry. A component that merely happens to carry a `ref`-named
// field is not a mount.
//
// Returns nil for the common document with no such mount, so the resolver's
// fast path is a nil-map length check.
func extractTopLevelRefEdges(jsonStr string) map[string]map[string]map[string]any {
	view, err := decodeJSONView([]byte(jsonStr))
	if err != nil {
		return nil
	}
	var out map[string]map[string]map[string]any
	for _, mount := range topLevelMounts {
		block, _ := view[mount.form.section].(map[string]any)
		var edges map[string]map[string]any
		for name, raw := range block {
			if entry, ok := topLevelRefEdge(raw, mount.form); ok {
				if edges == nil {
					edges = map[string]map[string]any{}
				}
				edges[name] = entry
			}
		}
		if len(edges) == 0 {
			continue
		}
		if out == nil {
			out = map[string]map[string]map[string]any{}
		}
		out[mount.form.section] = edges
	}
	return out
}

// topLevelRefEdge reports whether `raw`, one entry of a top-level
// `form.section` block, is a bare `{ref}` mount edge — an object with a `ref`
// string and no `form.inlineKey` — and returns it as an object if so.
func topLevelRefEdge(raw any, form mountForm) (map[string]any, bool) {
	entry, ok := raw.(map[string]any)
	if !ok {
		return nil, false
	}
	if _, isString := entry["ref"].(string); !isString {
		return nil, false
	}
	if _, inline := entry[form.inlineKey]; inline {
		return nil, false
	}
	return entry, true
}

// topLevelRefEntries returns the raw view's `form.section` block and the
// entries of it that are bare `{ref}` mount edges (topLevelRefEdge), keyed by
// name. `edges` is nil when there are none; `block` is nil when the view has
// no such block.
func topLevelRefEntries(view map[string]any, form mountForm) (block, edges map[string]any) {
	block, _ = view[form.section].(map[string]any)
	for name, raw := range block {
		if entry, ok := topLevelRefEdge(raw, form); ok {
			if edges == nil {
				edges = map[string]any{}
			}
			edges[name] = entry
		}
	}
	return block, edges
}

// markUnresolvedTopLevelMounts marks the EMPTY component each still-unresolved
// top-level `{ref}` mount edge decoded to (Model.unresolvedMountRef,
// ReactionSystem.unresolvedMountRef). esm-spec §9.6.6: loading such an entry as
// an empty component would be silently wrong, so Flatten, Validate and
// DeriveODEs read the mark and report `unresolved_subsystem_ref`
// (unresolvedTopLevelMountError). Resolution replaces the entry outright, which
// clears the mark.
func markUnresolvedTopLevelMounts(file *ESMFile) {
	for name, edge := range file.topLevelRefs[topLevelModelMount.section] {
		if m, ok := file.Models[name]; ok {
			m.unresolvedMountRef, _ = edge["ref"].(string)
			file.Models[name] = m
		}
	}
	for name, edge := range file.topLevelRefs[topLevelReactionSystemMount.section] {
		if rs, ok := file.ReactionSystems[name]; ok {
			rs.unresolvedMountRef, _ = edge["ref"].(string)
			file.ReactionSystems[name] = rs
		}
	}
}

// unresolvedTopLevelMountError is the `unresolved_subsystem_ref` a consumer
// raises on reaching a top-level `<section>.<name>` entry that is still an
// unresolved `{ref}` mount edge (see markUnresolvedTopLevelMounts).
func unresolvedTopLevelMountError(section, name, ref string) error {
	return withETPath(newETErr(CodeUnresolvedSubsystemRef, fmt.Sprintf(
		"%s.%s is a `{ref}` mount (ref %q) that has not been resolved: load the document with LoadPath, "+
			"or call ResolveSubsystemRefs, before using it (esm-spec §4.7)", section, name, ref)),
		"/"+section+"/"+name)
}

// topLevelMount is one of esm-spec §4.7's two top-level attachment points: the
// mount form, and how the component a leaf resolves to lands in the typed file.
type topLevelMount struct {
	form mountForm
	// land decodes `raw` — the resolved leaf component, its inline `tests`
	// already dropped — and stores it under `name`. `orders` is the component's
	// authored key orders, relative to the component itself.
	land func(file *ESMFile, name string, raw []byte, orders map[string][]string) error
}

// topLevelMounts is both top-level attachment points, models first, so the two
// forms' edges resolve in a fixed order.
var topLevelMounts = []topLevelMount{
	{form: topLevelModelMount, land: landTopLevelModel},
	{form: topLevelReactionSystemMount, land: landTopLevelReactionSystem},
}

// landTopLevelModel is the `models.<k>` form's topLevelMount.land.
func landTopLevelModel(file *ESMFile, name string, raw []byte, _ map[string][]string) error {
	var model Model
	if err := json.Unmarshal(raw, &model); err != nil {
		return err
	}
	// The decode above leaves json.Number tokens in every Expression slot,
	// exactly as the document-level decode does; LoadString's own
	// normalizeNumericLiterals has already run by the time refs resolve, so
	// this component needs its own pass (RFC §5.4.6 int/float round-trip).
	normalizeModelLiterals(&model)
	if file.Models == nil {
		file.Models = map[string]Model{}
	}
	file.Models[name] = model
	return nil
}

// landTopLevelReactionSystem is the `reaction_systems.<k>` form's
// topLevelMount.land. The leaf's authored `species` order goes onto the system
// itself, as attachSpeciesOrders does for an inline one, so DeriveODEs and
// StoichiometricMatrix see the order the leaf declared.
func landTopLevelReactionSystem(file *ESMFile, name string, raw []byte, orders map[string][]string) error {
	var rs ReactionSystem
	if err := json.Unmarshal(raw, &rs); err != nil {
		return err
	}
	normalizeReactionSystemLiterals(&rs)
	rs.speciesOrder = orders["/species"]
	if file.ReactionSystems == nil {
		file.ReactionSystems = map[string]ReactionSystem{}
	}
	file.ReactionSystems[name] = rs
	return nil
}

// inlineTopLevelRefs inlines every top-level `models.<k>` and
// `reaction_systems.<k>` MOUNT EDGE — a bare `{ref}` entry — by resolving the
// referenced leaf IN ITS OWN SCOPE and splicing in its component under the
// mount key.
//
// esm-spec §4.7 "Two mount forms, one mechanism": a top-level `{ref}` and a
// `subsystems.<k>` `{ref}` "differ only in where the mounted component lands",
// and a binding MUST NOT make them differ otherwise. So there is no second edge
// pipeline here. Each edge goes to resolveSubsystemMap — the one implementation
// in this binding — through a one-entry holder map, which runs the normative
// order: the leaf resolves in its own scope (library gates, this edge's
// `bindings` and §9.7.10 injection, its metaparameter close and fold, the
// §9.6.3 fixpoint), then this edge's `index_set_rename` applies to the resolved
// leaf, then the renamed `index_sets` merge into `registry`
// deep-equal-or-`subsystem_index_set_conflict`, then the leaf's own nested
// mounts resolve in the leaf's directory so the merge composes transitively.
//
// What the top-level form adds is what §4.7 says it adds: the component lands as
// a TOP-LEVEL system of the assembling document under the mount key — which is
// what lets a coupled document name its components by file and have
// `<key>.<var>` coupling endpoints resolve with no rewriting — and its inline
// `tests` are dropped, because a test asserts something about the leaf under the
// leaf's OWN standalone conditions and this document may couple it (§6.6). The
// leaf's authored key orders land in file.keyOrders at the mount's pointer, so
// declaration order is the leaf's, exactly as for an inline copy.
//
// The edges arrive as the raw JSON LoadString captured before the typed decode
// (ESMFile.topLevelRefs), because the decode turns a bare `{ref}` entry into an
// EMPTY component. Resolving them HERE rather than on that raw text is what keeps
// this form on the same side of the root document's §9.7.6 close as the
// `subsystems.<k>` form: both merge into `file.IndexSets`, whose sizes the root
// close has already folded to integers. That is "MUST NOT make them differ"
// applied to merge ORDER, not just to the pipeline — merging a leaf's folded axis
// against an unfolded importer declaration is the fold-before-merge collision
// issue #198 reported.
func inlineTopLevelRefs(file *ESMFile, basePath string, visited map[string]bool,
	registry *indexSetRegistry, sources *mountedSources, host mountLiftHost, apiMeta, rootEnv map[string]int64, precision string, received receivers) error {
	for _, mount := range topLevelMounts {
		form := mount.form
		edges := file.topLevelRefs[form.section]
		for _, name := range sortedKeys(edges) {
			edge := edges[name]
			ref, _ := edge["ref"].(string)
			at := "/" + form.section + "/" + name
			holder := map[string]any{name: edge}
			landed := map[string]map[string][]string{}
			if err := resolveSubsystemMap(holder, basePath, visited, registry, sources, host, apiMeta, nil,
				rootEnv, "/"+form.section, form, precision, landed, received); err != nil {
				return err
			}
			resolvedRaw, ok := holder[name].(map[string]any)
			if !ok {
				return withETPath(newETErr(CodeUnresolvedSubsystemRef, fmt.Sprintf(
					"%s %q: ref %q did not resolve to a component (esm-spec §4.7)",
					form.noun, name, ref)), at)
			}
			// esm-spec §6.6: inline tests do NOT cross a mount edge. Dropped on
			// the RAW map, before the typed decode, so a leaf's tests are not
			// merely discarded but never interpreted — this document is not the
			// one that gets to say whether they are well-formed.
			delete(resolvedRaw, "tests")
			if err := file.landTypedTopLevelTemplates(form.section, name, resolvedRaw,
				landed[name]["/operators"]); err != nil {
				return withETPath(err, at)
			}
			b, err := json.Marshal(resolvedRaw)
			if err != nil {
				return fmt.Errorf("%s %q: re-encoding resolved ref %q: %w", form.noun, name, ref, err)
			}
			if err := mount.land(file, name, b, landed[name]); err != nil {
				return fmt.Errorf("%s %q: decoding resolved ref %q: %w", form.noun, name, ref, err)
			}
			file.graftMountedOrders("/"+form.section, landed)
			// The edge is CONSUMED. What remains in topLevelRefs is the set of
			// mounts nobody has resolved yet, which is what the serializer writes
			// back out (restoreUnresolvedTopLevelMounts) and what makes a second
			// ResolveSubsystemRefs call a no-op instead of a redundant
			// re-resolve.
			delete(edges, name)
		}
		if len(edges) == 0 {
			delete(file.topLevelRefs, form.section)
		}
	}
	return nil
}

func liftedTopLevelNames(view map[string]any) map[string]bool {
	lifted := map[string]bool{}
	for _, mount := range topLevelMounts {
		_, edges := topLevelRefEntries(view, mount.form)
		for name, raw := range edges {
			if _, ok := raw.(map[string]any)["lift_over"]; ok {
				lifted[name] = true
			}
		}
	}
	return lifted
}

// inlineNestedTopLevelRefs inlines every top-level `models.<k>` and
// `reaction_systems.<k>` MOUNT EDGE that a raw document view carries, in that
// document's own directory: the root's, from inlineRootRefsRaw, or a MOUNTED
// document's (esm-spec §4.7 "Two mount forms, one mechanism": the top-level form
// composes with itself, because the component it lands is a top-level system
// and a top-level system is what the form mounts).
//
// The edges go through resolveSubsystemMap — the one edge-pipeline
// implementation in this binding — under the matching top-level mount form, so
// each nested leaf gets the same normative order, the same diagnostics, and the
// same `visited` path-scoped cycle set the root's edges get. That recursion
// re-enters this function for ITS leaf, so a chain of any depth composes.
//
// `pathPrefix` is the pointer the edges' blocks hang under (`""` at the root,
// so a root edge is reported at `/models/<k>` / `/reaction_systems/<k>`).
// `orders` is the view's own key-order table (extractTemplateOrders); each
// landed component's authored orders are grafted into it at
// `/<block>/<k>`, so the view carries the leaf's declaration order rather than
// whatever order the re-encoded view falls back to.
//
// esm-spec §6.6: a mounted component's inline `tests` do not cross a mount edge,
// at any depth — dropped here on the raw map for the same reason the root's
// inliner drops them, so the leaf's assertions are never interpreted by a
// document that may go on to couple it.
func inlineNestedTopLevelRefs(view map[string]any, basePath string, visited map[string]bool,
	registry *indexSetRegistry, sources *mountedSources, host mountLiftHost, apiMeta, forwarded, rootEnv map[string]int64,
	pathPrefix string, precision string, orders map[string][]string, received receivers) error {
	for _, mount := range topLevelMounts {
		form := mount.form
		comps, edges := topLevelRefEntries(view, form)
		if len(edges) == 0 {
			continue
		}
		landed := map[string]map[string][]string{}
		if err := resolveSubsystemMap(edges, basePath, visited, registry, sources, host, apiMeta, forwarded,
			rootEnv, pathPrefix+"/"+form.section, form, precision, landed, received); err != nil {
			return err
		}
		for name, resolved := range edges {
			if m, ok := resolved.(map[string]any); ok {
				delete(m, "tests")
			}
			comps[name] = resolved
			graftOrders(orders, "/"+form.section+"/"+name, landed[name])
		}
	}
	return nil
}

// indexSetDeepEqual is the §4.7 / §9.7.5 idempotent-redeclaration test: two
// IndexSet declarations are deep-equal iff they marshal to identical canonical
// JSON (Go sorts object keys, and integer tokens — json.Number / int / float —
// all render identically), so a redeclaration with the same kind/size/members/…
// dedups while any field disagreement is a conflict. `"records": false` and an
// absent `records` are one declaration (esm-spec §8.5.1), so both are compared
// as absent; `"records": true` against either is a conflict.
func indexSetDeepEqual(a, b IndexSet) bool {
	for _, s := range []*IndexSet{&a, &b} {
		if s.Records != nil && !*s.Records {
			s.Records = nil
		}
	}
	ab, err1 := json.Marshal(a)
	bb, err2 := json.Marshal(b)
	return err1 == nil && err2 == nil && bytes.Equal(ab, bb)
}

// showIndexSet renders an index-set declaration on one line —
// `kind=interval, size=59` — so the §4.7 collision diagnostic names both
// definitions rather than only the axis they disagree about. Mirrors the Julia
// `_index_set_show` and the Python `_index_set_show`.
func showIndexSet(s IndexSet) string {
	parts := []string{fmt.Sprintf("kind=%s", s.Kind)}
	if s.Size != nil {
		parts = append(parts, fmt.Sprintf("size=%d", *s.Size))
	}
	if s.SizeExpr != nil {
		// An unfolded size (esm-spec §4.7 "Index-set merge", §9.7.6 site 5):
		// name it as authored so a collision between a symbolic and a folded
		// declaration of one axis reads as the disagreement it is.
		parts = append(parts, fmt.Sprintf("size=%v", s.SizeExpr))
	}
	if len(s.Members) > 0 {
		parts = append(parts, fmt.Sprintf("members=%v", s.Members))
	}
	if len(s.Of) > 0 {
		parts = append(parts, fmt.Sprintf("of=%v", s.Of))
	}
	if s.FromFAQ != nil {
		parts = append(parts, fmt.Sprintf("from_faq=%s", *s.FromFAQ))
	}
	if s.Records != nil {
		parts = append(parts, fmt.Sprintf("records=%t", *s.Records))
	}
	return strings.Join(parts, ", ")
}

// foldMountContribution folds ONE §4.7 mount contribution's interval `size`
// against the MOUNTING document's already-closed metaparameter environment,
// before the deep-equal comparison that merges it (esm-spec §4.7 "Index-set
// merge").
//
// This is the step that makes the merge order answerable. A §4.7 mount resolves
// POST-CLOSE (§9.7.6 site 3: "the mounting document closes its own
// metaparameters before its refs resolve"), so by the time a contribution
// arrives the registry side has already folded to integers. Comparing an
// unfolded contribution against a folded registry entry makes two IDENTICAL
// declarations collide, which is issue #198; and leaving the contribution
// unfolded publishes a resolved document whose axis still carries a
// metaparameter name, which contradicts "the mounted form is fully concrete when
// it splices in" and §9.7.6 site 5's "closed at some enclosing document's close".
//
// A `size` already an integer is left alone. A `size` whose free names are NOT
// all in env stays symbolic rather than erroring: the enclosing document is not
// obliged to be able to close a name the assembly never declared.
func foldMountContribution(declRaw any, env map[string]int64) any {
	decl, ok := declRaw.(map[string]any)
	if !ok {
		return declRaw
	}
	size, present := decl["size"]
	if !present || size == nil {
		return declRaw
	}
	if _, isInt := asInt64Strict(size); isInt {
		return declRaw
	}
	folded, err := evalMetaExpr(size, env, "index set size")
	if err != nil {
		return declRaw
	}
	out := make(map[string]any, len(decl))
	for k, v := range decl {
		out[k] = v
	}
	out["size"] = folded
	return out
}

// nestedAxisEdge is the mount edge that can rename an axis a document holds only
// through a mount nested inside it (esm-spec §4.7 "Renaming is per edge"): the
// file carrying the edge, the edge's ref, and key, the axis's name in the
// document the edge mounts.
type nestedAxisEdge struct {
	file, ref, key string
}

type nestedAxisEdges []nestedAxisEdge

// renameAdvice says where to rename axis, and how, for a diagnostic about an
// outer edge.
func (edges nestedAxisEdges) renameAdvice(axis, to string) string {
	var lines []string
	if len(edges) > 1 {
		lines = append(lines, "Rename all contributing edges together.")
	}
	for _, e := range edges {
		lines = append(lines, fmt.Sprintf("Index set '%s' reaches the mounted document only through a mount nested inside it, so rename it at that nested mount's edge, in %s, not at the outer edge: %s.",
			axis, e.file, renameExample(e.ref, e.key, to)))
	}
	return strings.Join(lines, "\n")
}

// renameExample is a mount edge renaming one axis, as a diagnostic shows it.
func renameExample(ref, key, to string) string {
	r, _ := json.Marshal(ref)
	k, _ := json.Marshal(key)
	v, _ := json.Marshal(to)
	return fmt.Sprintf(`{"ref": %s, "index_set_rename": {%s: %s}}`, r, k, v)
}

// axisOrigin is which of a document's own mounts brought it an axis: the
// mount's ref, and key, the axis's name in the mounted document before the
// edge's `index_set_rename`. nested is the edge to rename the axis at when it
// reached the mounted document through a mount nested inside that one.
type axisOrigin struct {
	ref, key string
	nested   nestedAxisEdges
}

// indexSetRegistry is a document's index-set registry while its mounts merge
// into it, with the origin of each axis a mount added.
type indexSetRegistry struct {
	sets    map[string]IndexSet
	origins map[string][]axisOrigin
}

func newIndexSetRegistry(sets map[string]IndexSet) *indexSetRegistry {
	return &indexSetRegistry{sets: sets, origins: map[string][]axisOrigin{}}
}

// indexSetConflict is the `subsystem_index_set_conflict` error for every merge
// site: esm-spec §9.6.6 requires it to name both contributors, both definitions
// and the `index_set_rename` remedy.
func indexSetConflict(n string, origin axisOrigin, decl, existing IndexSet) error {
	to := n + "_2"
	advice := fmt.Sprintf(", e.g. %s.", renameExample(origin.ref, origin.key, to))
	if origin.nested != nil {
		advice = ". " + origin.nested.renameAdvice(n, to)
	}
	return newETErr(CodeSubsystemIndexSetConflict,
		fmt.Sprintf("index set '%s' from subsystem ref '%s' (%s) collides with a non-deep-equal declaration already in the importing document's registry (%s) — contributed by the document's own `index_sets` or by an earlier mount. A referenced subsystem file's top-level index_sets merge into the importing document's registry; deep-equal redeclaration is idempotent, a size/kind disagreement is a load-time error (esm-spec §4.7). If the two are genuinely different axes that happen to share a name, rename one at its mount edge with `index_set_rename` (esm-spec §4.7 \"Mount-edge index-set renaming\")%s",
			n, origin.ref, showIndexSet(decl), showIndexSet(existing), advice))
}

// mergeSubsystemIndexSets merges a referenced subsystem file's (already
// metaparameter-folded) top-level `index_sets` into the importing document's
// registry (esm-spec §4.7, mirroring the §9.7.5 template-import merge).
// Deep-equal redeclaration is idempotent; a non-equal collision is the
// load-time error `subsystem_index_set_conflict` (§9.6.6) — the mounted-mesh
// failure mode this makes loud. edge is the mount of ref, and nestedAxes the
// axes only a mount nested inside view contributed (foldNestedIndexSets).
func mergeSubsystemIndexSets(registry *indexSetRegistry, view, edge map[string]any, ref string,
	nestedAxes map[string]nestedAxisEdges, rootEnv map[string]int64) error {
	isetsRaw, ok := view["index_sets"].(map[string]any)
	if !ok {
		return nil
	}
	authored := map[string]string{}
	renames, _ := edge["index_set_rename"].(map[string]any)
	for from, to := range renames {
		if s, ok := to.(string); ok {
			authored[s] = from
		}
	}
	for _, n := range sortedKeys(isetsRaw) {
		folded := foldMountContribution(isetsRaw[n], rootEnv)
		if err := rejectNegativeIndexSetSizes(map[string]any{n: folded}); err != nil {
			return err
		}
		b, err := json.Marshal(folded)
		if err != nil {
			return fmt.Errorf("subsystem index set %q from ref %q: %w", n, ref, err)
		}
		var decl IndexSet
		if err := json.Unmarshal(b, &decl); err != nil {
			return fmt.Errorf("subsystem index set %q from ref %q: %w", n, ref, err)
		}
		origin := axisOrigin{ref: ref, key: isetRenamed(n, authored)}
		if nested, ok := nestedAxes[n]; ok {
			origin.nested = nested
		}
		if existing, has := registry.sets[n]; has {
			if !indexSetDeepEqual(existing, decl) {
				return indexSetConflict(n, origin, decl, existing)
			}
			if previous, ok := registry.origins[n]; ok {
				registry.origins[n] = append(previous, origin)
			}
			continue
		}
		registry.sets[n] = decl
		registry.origins[n] = []axisOrigin{origin}
	}
	return nil
}

// foldNestedIndexSets reconciles the axes a mounted leaf's OWN nested mounts
// contributed with the leaf's own (by now metaparameter-folded) `index_sets`,
// and returns the ones that were the nested mounts' alone, each with the edge to
// rename it at. file is the leaf, which carries those mounts.
//
// Splitting them out is what lets one mount edge answer esm-spec §4.7's two
// opposite questions about `index_set_rename` correctly:
//
//   - an axis ONLY a nested mount declares is NOT this edge's to rename
//     ("Renaming is per edge … an axis reaching the registry through a mount
//     nested inside the referenced document is renamed (or not) at that nested
//     edge"), so naming it here is `subsystem_index_set_rename_unknown_name`;
//   - an axis the leaf declares ITSELF is this edge's to rename even where a
//     nested mount declares a deep-equal one, because the §4.7 merge already
//     made those one axis — so the rename covers the whole resolved leaf,
//     nested component `shape` entries included, and the registry ends with the
//     new name only.
//
// A nested contribution whose name the leaf also declares is therefore dropped
// when the two are deep-equal (idempotent redeclaration) and is
// `subsystem_index_set_conflict` when they are not — the §4.7 merge rule, run
// at the leaf instead of at the importer, which is where it ran before the
// nested walk moved ahead of the fixpoint.
func foldNestedIndexSets(view map[string]any, leafRegistry *indexSetRegistry, file, ref string) (map[string]nestedAxisEdges, error) {
	nestedAxes := map[string]nestedAxisEdges{}
	if len(leafRegistry.sets) == 0 {
		return nestedAxes, nil
	}
	isets, _ := view["index_sets"].(map[string]any)
	if isets == nil {
		isets = map[string]any{}
	}
	for _, n := range sortedKeys(leafRegistry.sets) {
		decl, origins := leafRegistry.sets[n], leafRegistry.origins[n]
		if existingRaw, has := isets[n]; has {
			b, err := json.Marshal(existingRaw)
			if err != nil {
				return nil, fmt.Errorf("index set %q of ref %q: %w", n, ref, err)
			}
			var existing IndexSet
			if err := json.Unmarshal(b, &existing); err != nil {
				return nil, fmt.Errorf("index set %q of ref %q: %w", n, ref, err)
			}
			if !indexSetDeepEqual(existing, decl) {
				return nil, indexSetConflict(n, origins[0], decl, existing)
			}
			continue
		}
		b, err := json.Marshal(decl)
		if err != nil {
			return nil, fmt.Errorf("nested subsystem index set %q from ref %q: %w", n, ref, err)
		}
		var raw any
		if err := json.Unmarshal(b, &raw); err != nil {
			return nil, fmt.Errorf("nested subsystem index set %q from ref %q: %w", n, ref, err)
		}
		isets[n] = raw
		// An axis from deeper still is renamed at the deepest edge.
		for _, origin := range origins {
			if origin.nested != nil {
				nestedAxes[n] = append(nestedAxes[n], origin.nested...)
			} else {
				nestedAxes[n] = append(nestedAxes[n], nestedAxisEdge{file: file, ref: origin.ref, key: origin.key})
			}
		}
	}
	view["index_sets"] = isets
	return nestedAxes, nil
}

// mountForm names which of esm-spec §4.7's two attachment points a `{ref}` mount
// edge sits at: a `subsystems.<k>` entry, or a top-level `models.<k>` /
// `reaction_systems.<k>` entry.
//
// "Two mount forms, one mechanism" — the forms differ ONLY in where the mounted
// component lands, and a binding MUST NOT make them differ otherwise. So this
// steers diagnostic wording and which component the leaf yields, and nothing
// else: every form runs resolveSubsystemMap, which is the one implementation of
// the §4.7 edge pipeline in this binding.
type mountForm struct {
	// section is the document block the edge lives in, used to label the
	// §9.7.6 binding scope (`subsystems.Soil` / `models.Soil`).
	section string
	// noun names the edge in prose diagnostics ("subsystem \"Soil\"").
	noun string
	// inlineKey marks an entry of a top-level block as an INLINE component
	// rather than a bare `{ref}` stub: `variables` for a model, `species` for a
	// reaction system. Empty for the `subsystems.<k>` form.
	inlineKey string
	// selector is the edge key naming one component of a leaf that declares
	// several of the form's kind: `model` / `reaction_system`. Empty for the
	// `subsystems.<k>` form, whose leaf must hold exactly one system.
	selector string
	// kindNoun names one component of the form's kind in diagnostics.
	kindNoun string
}

var (
	subsystemMount = mountForm{section: "subsystems", noun: "subsystem"}
	// The two top-level attachment points. Each one's leaf yields the single
	// component of the form's kind it declares, or the one the edge's selector
	// names (extractTopLevelComponentRaw).
	topLevelModelMount = mountForm{section: "models", noun: "top-level model", inlineKey: "variables",
		selector: "model", kindNoun: "model"}
	topLevelReactionSystemMount = mountForm{section: "reaction_systems", noun: "top-level reaction system", inlineKey: "species",
		selector: "reaction_system", kindNoun: "reaction system"}
)

// anchorInjectedImports returns a mount edge's injected
// `operator_imports` entries (esm-spec §9.7.10 form A) with each
// relative `ref` anchored at mountingBase, the directory of the document that
// carries the edge. That document wrote the entries, so it is the referencing
// file whose directory a relative ref resolves against (esm-spec §4.7); the
// leaf's directory, where the injected entries are resolved once they join the
// leaf's scope, is not. `${VAR}` tokens are expanded first, as at every ref
// read, so an expanded absolute path is not anchored as a relative one. A
// relative ref inside a bundled file becomes the sibling standard-library ref
// it names. URL, absolute and standard-library refs are kept as written. The
// entries are copied; the edge itself is not changed.
func anchorInjectedImports(entries []any, mountingBase string) []any {
	out := make([]any, len(entries))
	for i, e := range entries {
		out[i] = e
		m, ok := e.(map[string]any)
		if !ok {
			continue
		}
		ref, ok := m["ref"].(string)
		if !ok || ref == "" {
			continue
		}
		anchored := ref
		if identity, valid, isStd := classifyStdRef(ref, mountingBase); isStd {
			if valid {
				anchored = identity
			}
		} else if expanded := expandRefEnv(ref); !isRemoteRef(expanded) && !filepath.IsAbs(expanded) {
			anchored = canonicalRefPath(expanded, mountingBase)
		}
		if anchored == ref {
			continue
		}
		cp := make(map[string]any, len(m))
		for k, v := range m {
			cp[k] = v
		}
		cp["ref"] = anchored
		out[i] = cp
	}
	return out
}

// resolveSubsystemMap resolves references in a single subsystems map.
// Each value in the map is either already-resolved content (left as-is) or a
// reference object with a "ref" key (resolved by loading the referenced file).
//
// The referenced document is resolved on its RAW JSON view: the esm-spec §9.7
// machinery runs first (version gates, template-library rejection —
// `subsystem_ref_is_operator_library` — import resolution, and metaparameter
// close, with the edge's optional `bindings` supplying §9.7.6 binding site 3),
// then the §9.6.3 rewrite fixpoint, then nested subsystem refs recursively.
// Working on the raw view keeps full Expression fidelity (aggregate /
// makearray fields the typed ExprNode does not model survive intact).
//
// A decoded map has lost the leaf's declaration order, which is normative
// (esm-libraries-spec §4.7.5 step 4). So when `landed` is non-nil, each entry
// this call mounts records there the mounted component's AUTHORED key orders,
// keyed relative to the component ("" is the component's own key list,
// "/species" its species, ...), for the caller to graft in at wherever it puts
// the component (graftOrders). Nested mounts inside the leaf are grafted into
// the leaf's table first, so the record covers the whole resolved component.
//
// `received` gives what the component under each key receives from the coupling
// above it; its transforms resolve in the leaf's own fixpoint (esm-spec §10.4).
func resolveSubsystemMap(subsystems map[string]any, basePath string, visited map[string]bool, registry *indexSetRegistry, sources *mountedSources, host mountLiftHost, apiMeta, forwarded, rootEnv map[string]int64, pathPrefix string, form mountForm, precision string, landed map[string]map[string][]string, received receivers) (err error) {
	if len(subsystems) == 0 {
		return nil
	}

	// Attribute a JSON Pointer to whichever subsystem entry failed. pathPrefix is
	// the entry's `subsystems` container (`/models/<M>/subsystems`); currentKey is
	// the entry name being resolved. A load-phase rejection of a §4.7 ref
	// (unresolved / ambiguous) is then a structured (code, path) finding a
	// conformance producer can surface — withETPath is first-set-wins, so a nested
	// edge that already carries its own deeper pointer is left untouched.
	var currentKey string
	defer func() {
		if err != nil && currentKey != "" {
			err = withETPath(err, fmt.Sprintf("%s/%s", pathPrefix, currentKey))
		}
	}()

	// Iterate in sorted key order so a document with multiple bad refs fails
	// with a deterministic diagnostic (the rest of the package does this).
	for _, key := range sortedKeys(subsystems) {
		currentKey = key
		value := subsystems[key]
		ref, bindingsRaw, isRef := extractRefWithBindings(value)
		edge, _ := value.(map[string]any)
		if !isRef {
			if nested, ok := edge["subsystems"].(map[string]any); ok {
				nestedLanded := map[string]map[string][]string{}
				nestedPath := pathPrefix + "/" + key + "/subsystems"
				if err := resolveSubsystemMap(nested, basePath, visited, registry, sources, host, apiMeta, forwarded, rootEnv, nestedPath, subsystemMount, precision, nestedLanded, received(key).below()); err != nil {
					return err
				}
				if landed != nil {
					for sub, orders := range nestedLanded {
						landed[key+"/subsystems/"+sub] = orders
					}
				}
			}
			continue
		}
		edgeLabel := fmt.Sprintf("%s.%s (ref %q)", form.section, key, ref)
		var liftAxes []string
		if raw, present := edge[mountLiftField]; present {
			liftAxes, err = readMountLiftAxes(raw, edgeLabel)
			if err != nil {
				return err
			}
		}

		// esm-spec §9.7.10 form A: the edge's optional `operator_imports`
		// inject a discretization into the REFERENCED component's own scope. Kept
		// as raw §9.7.2 entries and threaded into the referenced document's load,
		// where the §9.6.3 fixpoint lowers its rewrite-targets before the mounted
		// form is inlined (so the field does not survive parse → emit). The
		// entries are written by THIS document, so their relative refs are
		// anchored at its directory before they join the leaf's scope.
		var injected []any
		if m, ok := value.(map[string]any); ok {
			if inj, ok := m["operator_imports"].([]any); ok {
				injected = anchorInjectedImports(inj, basePath)
			}
		}

		// The edge's metaparameter bindings (esm-spec §9.7.6 binding site 3). A
		// binding VALUE is a metaparameter expression — an integer literal, a
		// name in the MOUNTING document's metaparameter scope, or a `{op:
		// +|-|*|/, args}` tree over the same (e.g. `NTGT = NX*NY`). A subsystem
		// ref resolves as a complete document folded to concrete integers at the
		// mount, so — unlike an import edge — its values cannot be carried
		// symbolically; each folds IMMEDIATELY against the mounting document's
		// already-closed environment (parentMeta). requireMetaExpr validates the
		// structure at the edge (bad op / empty args / float → metaparameter_type_error
		// even with a symbolic arg); evalMetaExpr folds it (a free name absent
		// from parentMeta → operator_import_unknown_name).
		bindings := map[string]int64{}
		for _, bk := range sortedKeys(bindingsRaw) {
			ctx := fmt.Sprintf("%s.%s: binding '%s'", form.section, key, bk)
			expr, err := requireMetaExpr(bindingsRaw[bk], ctx)
			if err != nil {
				return err
			}
			bv, err := evalMetaExpr(expr, host.meta, ctx)
			if err != nil {
				return err
			}
			bindings[bk] = bv
		}

		data, refKey, refBasePath, err := loadSubsystemRefBytes(ref, basePath, key, visited, form)
		if err != nil {
			return err
		}

		// Decode the referenced file's raw view (UseNumber preserves the
		// int/float distinction through the §9.7 resolver).
		view, err := decodeJSONView(data)
		if err != nil {
			return fmt.Errorf("%s %q: failed to parse referenced file %q: %w", form.noun, key, refKey, err)
		}
		// The leaf's authored key orders, read off its text before anything
		// re-encodes it. Its own nested mounts graft their components' orders
		// in below, so by extraction this covers the whole resolved leaf.
		orders := extractTemplateOrders(string(data))
		// esm-spec §4.7 "Working precision crosses a mount": read before
		// resolution can consume the leaf's `domain`. The leaf's own edges
		// compare against ITS effective precision; this edge against `precision`,
		// the mounting document's.
		leafPrecision, leafDeclares := declaredElementTypeRaw(view)
		leafEffective := precision
		if leafDeclares {
			leafEffective = leafPrecision
		}

		// The spec-version gates, against the LEAF's own declared `esm`
		// (esm-spec §4.7 "Each file is held to its OWN declared `esm`
		// version"): its content is about to be spliced into a document that
		// may declare an older one, and is not gated again there. The `faq`
		// gate already ran on these bytes, in loadRefBytes.
		if err := mountedContentVersionGates(view, string(data)); err != nil {
			return err
		}

		// A §4.7 subsystem ref MUST NOT target a template-library file — the
		// two reference mechanisms are disjoint (esm-spec §9.7.1).
		if isTemplateLibraryDoc(view) {
			return newETErr(CodeSubsystemRefIsTemplateLibrary,
				fmt.Sprintf("%s %q: ref %q targets a template-library file (%s); libraries are imported via operator_imports (esm-spec §9.7.1)", form.noun, key, ref, refKey))
		}

		// Nor a coupling-library file — those are imported via a coupling_import
		// coupling entry, not a subsystem ref (esm-spec §10.9).
		if isCouplingLibraryDoc(view) {
			return newETErr(CodeSubsystemRefIsCouplingLibrary,
				fmt.Sprintf("%s %q: ref %q targets a coupling-library file (%s); libraries are imported via a coupling_import coupling entry (esm-spec §10.9)", form.noun, key, ref, refKey))
		}

		// esm-spec §4.7 "Two mount forms, one mechanism": the loader-API bindings
		// (§9.7.6 site 4) SEED this edge's close, for the names the LEAF
		// declares, exactly as they do at a top-level `models.<k>` mount. Without
		// it a discovered `extent` (§8.9.4) reached a top-level-mounted leaf and
		// not a subsystem-mounted one, so the same two documents sized the same
		// axis differently depending only on which attachment point the assembler
		// picked — and the subsystem-mounted one fell through to the leaf's own
		// placeholder default, sizing the axis at 0 with no diagnostic at all.
		//
		// Two properties this must keep, both of them load-bearing:
		//   - an EXPLICIT edge binding WINS. It is the assembler's deliberate
		//     statement about this edge; the loader API is a default beneath it.
		//   - the filter is the names the LEAF DECLARES, read off the leaf's own
		//     `metaparameters` block. Handing a leaf a name it never declared
		//     would be `operator_import_unknown_name` against a document that
		//     never asked for it, and would let an assembler's unrelated
		//     metaparameter resize a leaf axis this edge never bound.
		//
		// esm-spec §4.7 "Bindings reach through an assembly": a binding an
		// enclosing edge forwarded through an assembly seeds the close the same
		// way, and wins over the loader API (it is an edge's statement, the
		// loader API a default beneath every edge). The two stay SEPARATE maps:
		// the loader API reaches every depth, a forwarded binding stops at the
		// first document that declares its name (forwardBindingsThroughMounts).
		explicit := make(map[string]int64, len(bindings))
		for k, v := range bindings {
			explicit[k] = v
		}
		seedEdgeBindings(bindings, view["metaparameters"], apiMeta, forwarded)

		// Capture the referenced (mounted) document's own closed metaparameter
		// environment BEFORE resolveTemplateMachinery consumes its
		// `metaparameters` block: its declared integer defaults overlaid with
		// this edge's folded `bindings`. This is the environment a NESTED
		// subsystem edge inside the mounted document folds its own binding
		// expressions against (the mounted document closes before its own refs
		// resolve, esm-spec §9.7.6 "Ordering within load").
		childMeta := metaEnvFromDecls(view["metaparameters"], bindings)
		childIndexSets, _ := view["index_sets"].(map[string]any)
		childHost := mountLiftHost{raw: childIndexSets, meta: childMeta, lifted: liftedTopLevelNames(view)}

		// The fold environment for everything this leaf's OWN nested mounts
		// contribute (esm-spec §4.7 "Which environment a contribution folds
		// against"): the ENCLOSING environment, overlaid with this leaf's CLOSED
		// one for the names the LEAF DECLARES. §9.7.6 site 3 says the edge
		// `bindings` that closed this leaf win over its own `default`s; the
		// declared-names filter is the one site 4 applies to the backfill, so an
		// outer metaparameter the leaf never declared cannot size an axis the leaf
		// owns — and a name ONLY an outer scope declares still folds against that
		// outer scope, which is what the enclosing base is for. Without it such a
		// contribution stays symbolic, and this binding's typed `IndexSet` cannot
		// hold a symbolic `size` at all.
		//
		// Without the overlay one resolved document disagrees with ITSELF: an
		// axis the leaf declares folds to the bound value while an axis its own
		// nested mount contributes folds to the leaf's unbound default.
		childFoldEnv := map[string]int64{}
		for k, v := range rootEnv {
			childFoldEnv[k] = v
		}
		if decls, ok := view["metaparameters"].(map[string]any); ok {
			for name := range decls {
				if v, bound := childMeta[name]; bound {
					childFoldEnv[name] = v
				}
			}
		}

		// esm-spec §4.7: a `{ref}` resolves "before validation or any other
		// processing", so the referenced document's OWN nested mounts are
		// inlined HERE, ahead of the §9.7.10 injection and the §9.6.3 fixpoint
		// below. §9.7.10 defines the injection as "as if the target had added
		// those entries to the END of its own `operator_imports`",
		// and a component's own imports lower a rewrite-target inside a
		// component it mounts — so the fixpoint has to see the mounted content
		// or the two halves of that sentence disagree. Resolving them after it
		// left a nested rewrite-target unlowerable from any mount edge, by any
		// spelling (issue #311).
		//
		// The nested contributions collect in a LEAF-LOCAL registry, not
		// straight into the importing document's: the edge's
		// `index_set_rename` below then sees the leaf exactly as a standalone
		// load of it would, and only the renamed result travels up. It starts
		// EMPTY rather than seeded from `view["index_sets"]` — the leaf's own
		// axes are still RAW here, and one whose `size` is a metaparameter name
		// does not decode into the typed IndexSet at all. Reconciling the two
		// sides waits for `foldNestedIndexSets` below, after the fold.
		leafRegistry := newIndexSetRegistry(map[string]IndexSet{})
		// esm-spec §4.7 "A mounted document's data sources": the leaf's own
		// nested mounts merge their (already located) `data_sources` into the
		// LEAF, which then carries them up through this edge.
		leafSources := newMountedSources(view["data_sources"])
		// esm-spec §4.7 "Bindings reach through an assembly": what this leaf's
		// OWN mount edges receive as forwarded bindings — an edge binding naming
		// a metaparameter the leaf does not declare but a document it mounts
		// does, plus what was forwarded to this leaf and the leaf does not
		// declare. The loader-API bindings go down unchanged beside it. Read off
		// the AUTHORED leaf, before its mounts inline.
		forward, leafMountDeclaredPre := forwardBindingsThroughMounts(view, refBasePath, explicit, forwarded)
		// esm-spec §10.4: the mounted component resolves the coupling transforms
		// it receives, so the leaf's own mounts see them as its component's.
		mountedName := mountedComponentName(view, edge, form)
		leafReceivers := func(name string) *receivedTransforms {
			if name != mountedName {
				return nil
			}
			return received(key)
		}
		for _, kind := range templateComponentKinds {
			comps, ok := view[kind].(map[string]any)
			if !ok {
				continue
			}
			for _, cname := range sortedKeys(comps) {
				compObj, ok := comps[cname].(map[string]any)
				if !ok {
					continue
				}
				if subs, ok := compObj["subsystems"].(map[string]any); ok {
					// The nested edges live inside the mounted component, which is
					// inlined at this entry's pointer — best-effort deeper prefix (not
					// a corpus-pinned location).
					nestedPrefix := fmt.Sprintf("%s/%s/subsystems", pathPrefix, key)
					nestedLanded := map[string]map[string][]string{}
					if err := resolveSubsystemMap(subs, refBasePath, visited, leafRegistry, leafSources, childHost, apiMeta, forward, childFoldEnv, nestedPrefix, subsystemMount, leafEffective, nestedLanded, leafReceivers(cname).below()); err != nil {
						return fmt.Errorf("%s %q: resolving nested refs in %q: %w", form.noun, key, refKey, err)
					}
					for sub, rel := range nestedLanded {
						graftOrders(orders, fmt.Sprintf("/%s/%s/subsystems/%s", kind, cname, sub), rel)
					}
				}
			}
		}

		// The mounted document may itself be an ASSEMBLY — a document whose own
		// `models.<k>` / `reaction_systems.<k>` entries are `{ref}` mount edges. esm-spec §4.7's top-level
		// form lands its component as a top-level system precisely so that an
		// assembly can be named by file and mounted onward, so the form has to
		// compose with itself. Inline those edges HERE, with the rest of the
		// leaf's nested mounts, or `extractSingleSystemRaw` picks the leaf's
		// UNRESOLVED `{ref}` edge and splices it in as though it were the
		// component: the document loads clean and carries a bare mount edge
		// where a system belongs.
		//
		// Not gated on `form`: it is the MOUNTED DOCUMENT's shape that decides,
		// not which attachment point mounted it, and "two mount forms, one
		// mechanism" forbids answering an assembly differently at the two. The
		// recursion runs through resolveSubsystemMap, so `visited` gives it the
		// same path-scoped cycle detection every other edge gets. Matches the
		// Rust reference, which composes at both forms.
		leafModels, _ := view[topLevelModelMount.section].(map[string]any)
		lifted := liftedModels(leafModels)
		if err := inlineNestedTopLevelRefs(view, refBasePath, visited, leafRegistry, leafSources, childHost, apiMeta, forward,
			childFoldEnv, fmt.Sprintf("%s/%s", pathPrefix, key), leafEffective, orders, leafReceivers); err != nil {
			return fmt.Errorf("%s %q: resolving nested refs in %q: %w", form.noun, key, refKey, err)
		}

		// esm-spec §4.7 "Binding a data source's location at the mount": the
		// edge's `url_substitutions` bind the referenced document's data-source
		// placeholders, on the document as resolved at this edge and before its
		// own §8.2.1 resolution, with a leading value anchored on THIS (the
		// mounting) document's directory. Both mount forms run through here
		// ("Two mount forms, one mechanism"). "As resolved at this edge" is
		// the leaf's own entries plus what its nested mounts merged into it
		// (the leaf's own winning a clash); the edge rewrites both in place.
		if m, ok := value.(map[string]any); ok && m["url_substitutions"] != nil {
			resolvedSources := map[string]any{}
			for k, v := range leafSources.entries {
				resolvedSources[k] = v
			}
			if own, ok := view["data_sources"].(map[string]any); ok {
				for k, v := range own {
					resolvedSources[k] = v
				}
			}
			if err := applyMountURLSubstitutions(map[string]any{"data_sources": resolvedSources},
				m["url_substitutions"], basePath, fmt.Sprintf("%s ref %q", form.noun, ref)); err != nil {
				return err
			}
		}

		// esm-spec §9.7.10 form A: fold the edge's injected imports into the
		// referenced file's single top-level component BEFORE resolution, so its
		// rewrite-targets lower under the assembler-chosen discretization — and,
		// because the nested mounts are already inlined above, so do the
		// rewrite-targets of the components the leaf itself mounts.
		applySubsystemRefInjection(view, injected)

		// Resolve the referenced document's §9.7 machinery with this edge's
		// bindings, then run the §9.6.3 rewrite fixpoint so the inlined
		// component carries only normal Expression ASTs (Option A).
		// This IS a §4.7 mount edge. `mountedLeaf` keeps an axis this leaf cannot
		// size symbolic so it merges into the MOUNTING registry and closes there
		// (§9.7.6 site 5), and `mountDeclared` covers the leaf's OWN nested
		// mounts, so the site-4 widening composes down the reference DAG.
		// Guarded for the same reason the root walk is: `leafMountDeclared` is
		// read only by the site-4 check, which iterates `bindings`, so with no
		// bindings at this edge the walk cannot change an outcome and the mounted
		// document's own refs are not read a second time.
		var leafMountDeclared map[string]bool
		if len(bindings) > 0 {
			leafMountDeclared = collectMountDeclaredMetaparameters(view, refBasePath)
			for n := range leafMountDeclaredPre {
				leafMountDeclared[n] = true
			}
		}
		if _, err := resolveTemplateMachinery(view, orders, refBasePath, bindings,
			resolveOpts{mountDeclared: leafMountDeclared, mountedLeaf: true}); err != nil {
			return err
		}
		if err := received(key).lowerLeaf(view, mountedName, orders); err != nil {
			return err
		}
		if err := refuseLiftedSiblingReads(leafModels, lifted); err != nil {
			return fmt.Errorf("%s %q: %w", form.noun, key, err)
		}
		// esm-spec §9.6.4 rule 1: the leaf keeps its references. Each of its
		// components keeps its match-less template definitions (closed in the
		// leaf's own file, its `match` rules already fired), which the mounting
		// document merges into its own registry when it lowers the mounting
		// component (hoistMountedTemplates), or, for a top-level mount, carries
		// as that component's own block.
		mountedRegistries(view, received(key))

		// esm-spec §9.3: the referenced document's `enum` ops resolve against
		// ITS OWN `enums` block, here, while that block is still at hand. The
		// mounting document's block is a different one and `enums` do not merge
		// across a mount, so an importer declaring an enum of the same name
		// cannot change what the leaf computes. The leaf's own nested mounts
		// were lowered at their own edges above.
		if err := lowerMountedDocumentEnums(view); err != nil {
			if le, ok := err.(*EnumLoweringError); ok {
				return newETErr(le.Code, fmt.Sprintf("%s ref %q: %s — an `enum` op in a mounted file resolves against that file's own `enums` block (esm-spec §9.3)", form.noun, ref, le.Message))
			}
			return err
		}

		// esm-spec §4.7 "Mount-edge index-set renaming", pipeline step 2. The
		// referenced document has now resolved in its OWN scope — its imports,
		// this edge's `bindings` and injection, its metaparameter close and
		// fold, the §9.6.3 fixpoint — so its `index_sets` are the
		// post-resolution vocabulary the edge's `index_set_rename` speaks.
		// Fold what those nested mounts contributed into the leaf's now-FOLDED
		// `index_sets`, and remember which names were theirs alone. The edge's
		// `index_set_rename` may NOT name one of those (esm-spec §4.7 "Renaming
		// is per edge": an axis reaching the registry through a mount nested
		// inside the referenced document is renamed at THAT edge), but it MUST
		// still reach an axis the leaf declares itself even where a nested
		// mount declares a deep-equal one — the §4.7 merge already made those
		// one axis, so the rename covers the whole resolved leaf.
		nestedAxes, err := foldNestedIndexSets(view, leafRegistry, refKey, ref)
		if err != nil {
			return err
		}

		// Scoped to what THIS document declares and imports: an axis that
		// reached the registry only through a mount nested inside it is renamed
		// (or not) at that nested edge, so `nestedAxes` is held out.
		// Absent or empty => identity, so an edge that does not use the field
		// resolves exactly as before.
		if m, ok := value.(map[string]any); ok {
			if err := applyMountIndexSetRename(view, m["index_set_rename"],
				fmt.Sprintf("%s ref %q", form.noun, ref), nestedAxes); err != nil {
				return err
			}
		}

		// esm-spec §4.7: the mounted file's document-scoped index_sets (already
		// metaparameter-folded) merge into the importing document's registry, so
		// the importer's variables may be shaped over the mesh file's axes and a
		// size/kind disagreement fails loudly (subsystem_index_set_conflict).
		// A lift checks the renamed leaf's vocabulary before this merge.
		if len(liftAxes) == 0 {
			if err := mergeSubsystemIndexSets(registry, view, edge, ref, nestedAxes, rootEnv); err != nil {
				return err
			}
		}

		// Remove from visited after successful resolution (allow the same file
		// to be referenced from different subsystem trees, just not circularly)
		delete(visited, refKey)

		// esm-spec §4.7 "A mounted document's data sources": the leaf's own
		// entries, with this edge's `url_substitutions` applied above, resolve
		// against the LEAF's directory (§8.2.1), and then — with what the leaf's
		// own mounts merged into it, the leaf's own entry winning a clash —
		// merge into the MOUNTING document, whose own entry wins in turn.
		if own, ok := view["data_sources"].(map[string]any); ok {
			if err := resolveRawDataSourceURLs(view, refBasePath); err != nil {
				return fmt.Errorf("%s ref %q: %w", form.noun, ref, err)
			}
			for k, v := range own {
				leafSources.entries[k] = v
			}
		}
		for _, k := range sortedKeys(leafSources.entries) {
			if err := sources.add(k, leafSources.entries[k], edgeLabel); err != nil {
				return err
			}
		}

		// Extract the single top-level model or reaction system (at a
		// top-level form: the leaf's single component of that form's kind, or
		// the one the edge's selector names).
		var resolved any
		var leafAt string
		if form.selector != "" {
			resolved, leafAt, err = extractTopLevelComponentRaw(form, view, value, ref, refKey)
		} else {
			resolved, leafAt, err = extractSingleSystemRaw(view, refKey)
		}
		if err != nil {
			return fmt.Errorf("%s %q: %w", form.noun, key, err)
		}
		// A top-level mount lands its component in the block of that kind, so
		// the leaf's component must BE of that kind: splicing a reaction system
		// under `models` would make that block hold two different component
		// kinds under one key space. `form.inlineKey` is the positive test (the
		// schema makes `variables` required of a Model and absent from a
		// ReactionSystem). A `subsystems.<k>` edge may mount either kind.
		if form.inlineKey != "" {
			comp, _ := resolved.(map[string]any)
			if _, ofKind := comp[form.inlineKey]; !ofKind {
				return newETErr(CodeAmbiguousSubsystemRef, fmt.Sprintf(
					"%s %q: ref %q resolves to a component with no `%s`, which is not the kind of "+
						"system a %s.<k> mount lands (esm-spec §4.7)",
					form.noun, key, ref, form.inlineKey, form.section))
			}
		}

		if len(liftAxes) != 0 {
			component, _ := resolved.(map[string]any)
			leafAxes, _ := view["index_sets"].(map[string]any)
			self := key
			if form.section == "subsystems" {
				self = ""
			}
			operators, declared := component["operators"]
			if err := applyMountLiftOver(component, liftAxes, leafAxes, host, edgeLabel, self); err != nil {
				return err
			}
			// The lift expands the component's own references; a transform it
			// receives still reads its definitions (esm-spec §10.4).
			if declared {
				component["operators"] = operators
				mountedRegistries(view, received(key))
			}
			if err := mergeSubsystemIndexSets(registry, view, edge, ref, nestedAxes, rootEnv); err != nil {
				return err
			}
		}

		if landed != nil {
			landed[key] = subtreeOrders(orders, leafAt)
		}
		if leafDeclares {
			if err := carryMountedElementType(resolved, leafPrecision, precision,
				fmt.Sprintf("%s ref %q", form.noun, ref)); err != nil {
				return err
			}
		}

		subsystems[key] = resolved
	}

	return nil
}

// loadSubsystemRefBytes resolves a subsystem ref (an http(s) URL or a path
// relative to basePath) to its raw bytes, layering the subsystem-ref concerns
// the generic loadRefBytes does not model onto its http(s)-vs-local branch: a
// stable visited-map key for circular-reference detection and a source identity
// for diagnostics.
//
// refKey is that canonical identity — the URL for a remote ref, the absolute
// path for a local one (via canonicalImportRef) — and doubles as the value
// echoed in "referenced file" error messages. refBasePath is the directory the
// referenced document's OWN nested refs resolve against (basePath for a remote
// ref; the referenced file's directory for a local one), threaded back from
// loadRefBytes. A ref already on the resolution stack is the circular-reference
// error; a read/fetch failure is wrapped so it still reads "failed to read
// referenced file …".
func loadSubsystemRefBytes(ref, basePath, key string, visited map[string]bool, form mountForm) (data []byte, refKey, refBasePath string, err error) {
	refKey = canonicalImportRef(ref, basePath)
	if visited[refKey] {
		return nil, refKey, "", fmt.Errorf("%s %q: circular reference detected for %q", form.noun, key, ref)
	}
	visited[refKey] = true

	data, refBasePath, err = loadRefBytes(ref, basePath)
	if err != nil {
		if kept, ok := keptRefusal(err); ok {
			return nil, refKey, "", kept
		}
		// A ref that names no readable file is the §4.7 `ref_not_found`
		// diagnostic (tests/invalid/subsystem_ref_not_found.esm), not an
		// anonymous I/O failure — the code is what the shared corpus pins and
		// what the other bindings emit.
		return nil, refKey, "", newETErr(CodeUnresolvedSubsystemRef,
			fmt.Sprintf("%s %q: reference %q could not be resolved — %v", form.noun, key, ref, err))
	}
	return data, refKey, refBasePath, nil
}

// fetchRemoteRef downloads a subsystem reference from an HTTP(S) URL and
// returns the raw response body.
func fetchRemoteRef(url string) ([]byte, error) {
	resp, err := http.Get(url)
	if err != nil {
		return nil, fmt.Errorf("failed to fetch remote ref %q: %w", url, err)
	}
	defer func() { _ = resp.Body.Close() }()

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("failed to fetch remote ref %q: HTTP %d %s", url, resp.StatusCode, resp.Status)
	}

	body, err := io.ReadAll(resp.Body)
	if err != nil {
		return nil, fmt.Errorf("failed to read remote ref %q: %w", url, err)
	}
	return body, nil
}

// metaEnvFromDecls builds a closed metaparameter environment (name → int) from
// a raw `metaparameters` declaration block: each declared metaparameter with an
// integer `default` contributes that default, then the overlay (a mount edge's
// already-folded `bindings`) wins. This mirrors the root environment Load
// computes for the top document (declared defaults overlaid with loader-API
// bindings, esm-spec §9.7.6 sites 4-5) and is the environment a nested §4.7
// subsystem edge folds its own binding expressions against. Non-integer or
// absent defaults are simply omitted (an open name is not in scope until bound).
func metaEnvFromDecls(declsRaw any, overlay map[string]int64) map[string]int64 {
	env := map[string]int64{}
	if decls, ok := declsRaw.(map[string]any); ok {
		for name, dRaw := range decls {
			decl, ok := dRaw.(map[string]any)
			if !ok {
				continue
			}
			d, has := decl["default"]
			if !has || d == nil {
				continue
			}
			if iv, err := metaparamInt(d, "metaparameter default"); err == nil {
				env[name] = iv
			}
		}
	}
	for k, v := range overlay {
		env[k] = v
	}
	return env
}

// extractRefWithBindings checks if a value is a reference object (a map with
// a "ref" key) and returns the ref string plus its optional metaparameter
// `bindings` object (esm-spec §9.7.6 binding site 3).
func extractRefWithBindings(value any) (string, map[string]any, bool) {
	m, ok := value.(map[string]any)
	if !ok {
		return "", nil, false
	}

	ref, ok := m["ref"]
	if !ok {
		return "", nil, false
	}

	refStr, ok := ref.(string)
	if !ok {
		return "", nil, false
	}

	bindings, _ := m["bindings"].(map[string]any)
	return refStr, bindings, true
}

// extractTopLevelComponentRaw is the component a top-level `models.<k>` or
// `reaction_systems.<k>` `{ref}` mount splices in: the referenced document's
// single component of the form's kind, or the one the edge's selector (`model`
// / `reaction_system`) names, with its pointer in that document. A leaf with
// several and no selector, and a selector naming a component the leaf does not
// declare, are `unresolved_subsystem_ref`, as is a leaf with none of the
// form's kind (a reaction-system-only leaf under `models.<k>`, say), at both
// forms, as Julia raises them.
func extractTopLevelComponentRaw(form mountForm, view map[string]any, edge any, ref, path string) (any, string, error) {
	comps, _ := view[form.section].(map[string]any)
	names := sortedKeys(comps)
	if len(names) == 0 {
		return nil, "", newETErr(CodeUnresolvedSubsystemRef,
			fmt.Sprintf("ref %q: referenced file %q has no %s block (esm-spec §4.7)", ref, path, form.section))
	}
	available := strings.Join(names, ", ")
	if m, ok := edge.(map[string]any); ok {
		if sel, ok := m[form.selector].(string); ok {
			comp, found := comps[sel]
			if !found {
				return nil, "", newETErr(CodeUnresolvedSubsystemRef,
					fmt.Sprintf("ref %q has no %s %q (available: %s)", ref, form.kindNoun, sel, available))
			}
			return comp, "/" + form.section + "/" + sel, nil
		}
	}
	if len(names) > 1 {
		return nil, "", newETErr(CodeUnresolvedSubsystemRef,
			fmt.Sprintf("ref %q resolves to a file with several %s (%s); name one with the `%s` selector (esm-spec §4.7)",
				ref, form.section, available, form.selector))
	}
	return comps[names[0]], "/" + form.section + "/" + names[0], nil
}

// extractSingleSystemRaw extracts the single top-level model or reaction system
// from a referenced ESM document's RAW view, with its pointer in that document.
// If the file contains exactly one such component it is returned as-is (a
// generic map, preserving every Expression field verbatim). If there are
// multiple systems or none, an error is returned.
//
// A `data_sources` entry is NOT a component from esm 1.0.0 and cannot be
// mounted as a subsystem (esm-spec §8, and the `subsystems` schema note), so a
// referenced file whose only payload is a source catalogue has NO mountable
// system — which is the correct rejection, not an oversight.
func extractSingleSystemRaw(view map[string]any, path string) (any, string, error) {
	models, _ := view["models"].(map[string]any)
	rss, _ := view["reaction_systems"].(map[string]any)
	total := len(models) + len(rss)

	if total == 0 {
		return nil, "", newETErr(CodeAmbiguousSubsystemRef,
			fmt.Sprintf("referenced file %q contains no models or reaction systems; exactly one is required (esm-spec §4.7)", path))
	}

	if total > 1 {
		// §4.7: a subsystem ref must name a file with EXACTLY ONE top-level
		// system — with several, the mount is ambiguous. `ref_ambiguous_system`
		// is the code the shared corpus pins
		// (tests/invalid/subsystem_ref_ambiguous.esm).
		return nil, "", newETErr(CodeAmbiguousSubsystemRef,
			fmt.Sprintf("referenced file %q contains %d systems (expected exactly 1); "+
				"models=%d, reaction_systems=%d", path, total, len(models), len(rss)))
	}

	// Extract the single system. Precedence: models -> reaction_systems.
	for name, m := range models {
		return m, "/models/" + name, nil
	}
	for name, rs := range rss {
		return rs, "/reaction_systems/" + name, nil
	}

	// Unreachable, but satisfies the compiler
	return nil, "", fmt.Errorf("unexpected state extracting system from %q", path)
}

// documentHasSubsystemRefs reports whether any component in the raw view mounts
// a `{ref}` — at either esm-spec §4.7 form. The early root pass below re-encodes
// the document, which sorts map keys, so it must be skipped outright for the
// overwhelmingly common document that mounts nothing.
func documentHasSubsystemRefs(view map[string]any) bool {
	for _, mount := range topLevelMounts {
		if _, edges := topLevelRefEntries(view, mount.form); len(edges) > 0 {
			return true
		}
	}
	for _, kind := range templateComponentKinds {
		comps, _ := view[kind].(map[string]any)
		for _, raw := range comps {
			if hasNestedSubsystemRef(raw) {
				return true
			}
		}
	}
	return false
}

func hasNestedSubsystemRef(raw any) bool {
	system, _ := raw.(map[string]any)
	subs, _ := system["subsystems"].(map[string]any)
	for _, sub := range subs {
		if _, _, ref := extractRefWithBindings(sub); ref || hasNestedSubsystemRef(sub) {
			return true
		}
	}
	return false
}

// inlineRootRefsRaw splices every §4.7 mount the ROOT document carries — both
// forms — into the raw view, BEFORE the root's own §9.7 machinery runs, and
// STAGES the `index_sets` those mounts contribute instead of merging them.
//
// This is the root half of the inline/merge split. esm-spec §4.7 resolves a
// `{ref}` "before validation or any other processing", and the §9.6.3 fixpoint
// has to see the mounted content or a rewrite-target inside a mounted component
// never lowers — the defect issue #311 reports, whose CONTROL case is a
// document's own component declaring a rule library in its own
// `operator_imports` and mounting the rewrite-target through a
// `subsystems.<k>` `{ref}`. Inlining had to move ahead of the machinery for
// that to work at all.
//
// The MERGE must not move with it. A §4.7 contribution joins the registry only
// after the mounting document's §9.7.6 close, folded against that closed
// environment before the deep-equal comparison. So the contributions are
// collected here and handed back for the caller to apply after the close —
// exactly the staging `walk_top_level(defer: true)` does in the Rust reference.
// Merging them here would put them back before the close and reverse that rule;
// `tests/fixtures/data_source_extent_scope/mount_merge_order_*.esm` is the
// guard that catches it.
//
// The caller re-encodes the inlined view, which sorts every object's keys, so
// it also gets back the document's key-order table: the root's own, read off
// `authored` (the text `view` was decoded from), with each mounted component's
// authored orders grafted in at its pointer. Both results are nil for a
// document that mounts nothing.
func inlineRootRefsRaw(view map[string]any, authored string, basePath string, apiMeta map[string]int64) (*indexSetRegistry, map[string][]string, error) {
	if !documentHasSubsystemRefs(view) {
		return nil, nil, nil
	}
	orders := extractTemplateOrders(authored)
	visited := make(map[string]bool)
	staged := newIndexSetRegistry(map[string]IndexSet{})
	// esm-spec §4.7 "A mounted document's data sources": every mount's
	// (already located) `data_sources` collect here and merge into the root's
	// raw view below, the root's own entry winning a clash.
	mounted := newMountedSources(view["data_sources"])
	// `parentMeta` is the root's own closed environment, captured by the caller
	// before the machinery consumes the `metaparameters` block; `rootEnv` is the
	// same thing, and stays fixed as the walk narrows into nested scopes.
	parentMeta := metaEnvFromDecls(view["metaparameters"], apiMeta)
	indexSets, _ := view["index_sets"].(map[string]any)
	host := mountLiftHost{raw: indexSets, meta: parentMeta, lifted: liftedTopLevelNames(view)}
	// esm-spec §4.7 "Working precision crosses a mount": the root's effective
	// precision, which every edge it carries compares its leaf against.
	version, _ := view["esm"].(string)
	precision := omittedPrecision(version)
	if p, ok := declaredElementTypeRaw(view); ok {
		precision = p
	}
	received := receiversOf(view)
	// Top-level `models.<k>` / `reaction_systems.<k>` mount edges first: the
	// component each one splices in may itself carry `subsystems`, and the walk
	// below resolves those.
	if err := inlineNestedTopLevelRefs(view, basePath, visited, staged, mounted, host, apiMeta, nil,
		parentMeta, "", precision, orders, received); err != nil {
		return nil, nil, err
	}
	for _, kind := range templateComponentKinds {
		comps, ok := view[kind].(map[string]any)
		if !ok {
			continue
		}
		for _, cname := range sortedKeys(comps) {
			comp, ok := comps[cname].(map[string]any)
			if !ok {
				continue
			}
			subs, ok := comp["subsystems"].(map[string]any)
			if !ok {
				continue
			}
			prefix := fmt.Sprintf("/%s/%s/subsystems", kind, cname)
			landed := map[string]map[string][]string{}
			if err := resolveSubsystemMap(subs, basePath, visited, staged, mounted, host, apiMeta, nil,
				parentMeta, prefix, subsystemMount, precision, landed, received(cname).below()); err != nil {
				return nil, nil, fmt.Errorf("%s %q subsystems: %w", kind, cname, err)
			}
			for sub, rel := range landed {
				graftOrders(orders, prefix+"/"+sub, rel)
			}
		}
	}
	mergeMountedDataSources(view, mounted)
	return staged, orders, nil
}

// applyStagedIndexSets merges the §4.7 contributions inlineRootRefsRaw staged
// into the now-CLOSED document's registry (esm-spec §4.7 "Index-set merge").
//
// The other half of the split: the content spliced in early so the root's §9.7
// machinery could lower through it, and the `index_sets` waited until here,
// where they are compared deep-equal against a registry whose own sizes the
// close has already folded.
func applyStagedIndexSets(file *ESMFile, staged *indexSetRegistry, rootEnv map[string]int64) error {
	if staged == nil {
		return nil
	}
	if file.IndexSets == nil && len(staged.sets) > 0 {
		file.IndexSets = map[string]IndexSet{}
	}
	for _, n := range sortedKeys(staged.sets) {
		decl := staged.sets[n]
		if existing, has := file.IndexSets[n]; has {
			if !indexSetDeepEqual(existing, decl) {
				return indexSetConflict(n, staged.origins[n][0], decl, existing)
			}
			continue
		}
		file.IndexSets[n] = decl
	}
	return nil
}

// declaredElementTypeRaw is the `domain.element_type` a raw document view
// declares, and whether it declares one.
func declaredElementTypeRaw(view map[string]any) (string, bool) {
	domain, ok := view["domain"].(map[string]any)
	if !ok {
		return "", false
	}
	et, ok := domain["element_type"].(string)
	return et, ok
}

// carryMountedElementType carries a mounted document's declared working
// precision onto the component it splices in (esm-spec §4.7 "Working precision
// crosses a mount").
//
// Nothing is written when the leaf's declaration equals the mounting document's
// EFFECTIVE precision. Otherwise every variable of the component, and of every
// subsystem it carries at any depth, that declares no `element_type` of its own
// gets the leaf's. A reaction system's species and parameters have no
// `element_type`, so a component that is, or carries, one is refused with
// `element_type_uncarried` rather than evaluated in the mounter's precision.
func carryMountedElementType(component any, leaf, enclosing, where string) error {
	if leaf == enclosing {
		return nil
	}
	return stampElementType(component, leaf, enclosing, where, "")
}

// elementTypeUncarriedMessage is the `element_type_uncarried` refusal: what the
// leaf declares, why the component cannot carry it, what the mounting
// document's precision is, and how to fix it. enclosing is a precision name or
// "unspecified".
func elementTypeUncarriedMessage(where, leaf, enclosing, at string) string {
	mounter := "The document mounting it evaluates in " + enclosing
	if enclosing == "unspecified" {
		mounter = "The document mounting it has unspecified precision (neither it nor any " +
			"document mounting it declares `domain.element_type`; esm-spec §11.3.3)"
	}
	return fmt.Sprintf(
		"%s: the mounted document declares `domain.element_type: %q`, but the component is, "+
			"or carries, a reaction system%s whose species and parameters cannot declare a "+
			"precision of their own. %s, so the mount cannot keep the leaf's precision "+
			"(esm-spec §4.7 \"Working precision crosses a mount\"). Declare "+
			"`domain.element_type: %q` on the mounting document, or remove it from the leaf",
		where, leaf, at, mounter, leaf)
}

func stampElementType(system any, leaf, enclosing, where, path string) error {
	sys, ok := system.(map[string]any)
	if !ok {
		return nil
	}
	_, hasSpecies := sys["species"]
	_, hasReactions := sys["reactions"]
	if hasSpecies || hasReactions {
		at := ""
		if path != "" {
			at = fmt.Sprintf(" (subsystem '%s')", path)
		}
		return newETErr(CodeElementTypeUncarried, elementTypeUncarriedMessage(where, leaf, enclosing, at))
	}
	if vars, ok := sys["variables"].(map[string]any); ok {
		for _, raw := range vars {
			decl, ok := raw.(map[string]any)
			if !ok {
				continue
			}
			if _, declared := decl["element_type"]; !declared {
				decl["element_type"] = leaf
			}
		}
	}
	if subs, ok := sys["subsystems"].(map[string]any); ok {
		for _, name := range sortedKeys(subs) {
			sub := name
			if path != "" {
				sub = path + "." + name
			}
			if err := stampElementType(subs[name], leaf, enclosing, where, sub); err != nil {
				return err
			}
		}
	}
	return nil
}
