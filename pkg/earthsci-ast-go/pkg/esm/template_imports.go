package esm

// Load-time resolution for esm-spec §9.7: template-library files, cross-file
// `operator_imports`, and load-time `metaparameters`
// (docs/content/rfcs/template-library-imports.md; esm-libraries-spec §2.1c).
//
// Everything here resolves BEFORE the §9.6.3 rewrite fixpoint
// (lower_expression_templates.go) and before the typed struct sees the tree.
// Per document the order is innermost-first (esm-spec §9.7.6):
//
//  1. resolve imports (recursively, depth-first post-order, instantiating the
//     imported subtree with the edge's metaparameter `bindings` at each edge);
//  2. merge imported `index_sets` into the document registry;
//  3. close and fold this document's metaparameters (loader-API bindings, then
//     defaults; `metaparameter_unbound` if still open);
//  4. §9.7.3 registration-time body composition (composeTemplateBodies,
//     invoked per component from lowerExpressionTemplatesOrdered);
//  5. the §9.6.3 fixpoint on fully-concrete trees.
//
// Round-trip is Option A, which expands CALL SITES and does NOT delete
// DECLARATIONS (esm-spec §9.6.4 rule 5). `operator_imports` is an
// import directive consumed by the fixpoint and does not survive parse → emit;
// the `apply_operator` call sites it lowers do not survive either.
// But a top-level `operators` registry and a top-level
// `metaparameters` block are DECLARATIONS — peers of `index_sets` — and they
// survive VERBATIM: a template-library file MUST round-trip to itself.
//
// This module used to delete all three, so a pure library file emitted as
// `{esm, metadata, index_sets}` — none of the five top-level payload keys —
// which the schema's top-level `anyOf` rejects. A conforming library was legal
// on disk and illegal the instant it was loaded and re-emitted.
//
// Because a decoded map[string]interface{} loses key order — and the §9.7.4
// effective declaration order is normative for the §9.6.3 tie-break — the
// resolver tracks explicit ordered key lists (recovered from the raw JSON via
// extractTemplateOrders) and publishes each component's effective template
// sequence back into the `orders` map consumed by
// lowerExpressionTemplatesOrdered.
//
// All diagnostics are raised as *ExpressionTemplateError with the stable
// §9.6.6 codes. Mirrors the Julia reference implementation
// EarthSciAST.jl/src/template_imports.jl.

// MaxTemplateExpansionDepth is the maximum template-body reference-chain depth
// (counted in TEMPLATES along the longest chain, so a 65-template chain is
// rejected and a 64-template chain is accepted) before a file is rejected with
// `operator_body_expansion_too_deep` (esm-spec §9.7.3). Pinned identically
// across all bindings. It equals MaxRewritePasses: a rewrite of depth d writes
// a body-reference chain d templates deep, so every document the rewriter
// accepts also reloads once emitted with its references.
const MaxTemplateExpansionDepth = 64

var templateComponentKinds = []string{"models", "reaction_systems"}

// importScopes gives the scopes of view that may carry `operator_imports`
// (esm-spec §9.7.2): each model and reaction system and each subsystem below it
// at any depth, a component before its subsystems, with its JSON pointer.
// `orders` (may be nil) supplies declaration order.
func importScopes(view map[string]any, orders map[string][]string) []importScope {
	var out []importScope
	var walk func(raw any, ptr string)
	walk = func(raw any, ptr string) {
		comps, _ := raw.(map[string]any)
		for _, name := range orderedKeysOf(comps, orders[ptr]) {
			if node, ok := comps[name].(map[string]any); ok {
				out = append(out, importScope{ptr: ptr + "/" + name, node: node})
				walk(node["subsystems"], ptr+"/"+name+"/subsystems")
			}
		}
	}
	for _, kind := range templateComponentKinds {
		walk(view[kind], "/"+kind)
	}
	return out
}

type importScope struct {
	ptr  string
	node map[string]any
}

// A template-library file MUST NOT declare any of these (esm-spec §9.7.1).
var libraryForbiddenKeys = []string{
	"models", "reaction_systems", "data_sources", "coupling", "domain",
}
