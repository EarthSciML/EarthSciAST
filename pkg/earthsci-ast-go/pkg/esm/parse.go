package esm

import (
	_ "embed"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/xeipuuv/gojsonschema"
)

//go:embed esm-schema.json
var embeddedSchema []byte

// LoadOption configures a LoadPath / LoadString / LoadDocument call.
type LoadOption func(*loadOptions)

type loadOptions struct {
	basePath string
	// basePathSet records that the caller really gave a base, which the "."
	// default of basePath cannot express: LoadPath of a bare filename derives
	// "." as the file's own directory, and that IS a location, while a bare
	// LoadString has none. Only a real location anchors a relative
	// `coupling_import` ref (see ESMFile.couplingImportBase).
	basePathSet    bool
	metaparameters map[string]int64
	// authoredMountDeclared is the esm-spec §8.9.4 mount-declared metaparameter
	// set, collected — and checked — from the AUTHORED bytes by a caller that
	// inlines §4.7 refs before handing the document to LoadString. Only
	// meaningful when authoredMountDeclaredSet is true; see
	// withAuthoredMountDeclared. Unexported, with no exported way to set it.
	authoredMountDeclared    map[string]bool
	authoredMountDeclaredSet bool
	// authoredKeyOrders is the document's key-order table (ESMFile.keyOrders)
	// from a caller that inlined §4.7 refs and re-encoded the result, which
	// sorts every object's keys; see withAuthoredKeyOrders. Nil means read the
	// orders off the text LoadString is given.
	authoredKeyOrders map[string][]string
}

// withAuthoredKeyOrders hands LoadString the key-order table a caller already
// recovered from the AUTHORED document and the documents it mounts. LoadPath
// splices the root's mounts into a decoded view and re-encodes it, and Go's
// encoder writes map keys sorted, so the text LoadString then receives has lost
// the declaration order esm-libraries-spec §4.7.5 step 4 makes normative — the
// root's own and every mounted leaf's alike. Unexported, with no exported way
// to set it.
func withAuthoredKeyOrders(orders map[string][]string) LoadOption {
	return func(o *loadOptions) {
		o.authoredKeyOrders = orders
	}
}

// withAuthoredMountDeclared hands LoadString the §8.9.4 mount-declared
// metaparameter set a caller already collected from the AUTHORED document.
//
// esm-spec §8.9.4 "When the check is evaluated": the static `extent` check must
// see the names read off the authored tree. A §4.7 mount CONSUMES the leaf's
// `metaparameters` at its edge, so once refs are inlined a conforming `extent`
// naming a mounted leaf's metaparameter can no longer be satisfied. LoadPath
// inlines the root's refs BEFORE LoadString — so the §9.6.3 fixpoint lowers
// through the mounted content (issue #311) — which means the text LoadString
// receives is no longer the authored text, and recomputing the set from it would
// refuse exactly those documents. So LoadPath runs the one collector on the
// authored bytes first and passes the result down here instead.
//
// Unexported on purpose: LoadString's public contract is that it does not
// resolve refs, and a bare LoadString call keeps computing the set from the
// text it is given, exactly as before.
func withAuthoredMountDeclared(md map[string]bool) LoadOption {
	return func(o *loadOptions) {
		o.authoredMountDeclared = md
		o.authoredMountDeclaredSet = true
	}
}

// WithMetaparameters binds the ROOT document's open metaparameters at the
// loader API (esm-spec §9.7.6 binding site 4): already-closed edge bindings
// win, API bindings beat `default`s. Binding a name the document does not
// declare fails with `operator_import_unknown_name`.
func WithMetaparameters(m map[string]int64) LoadOption {
	return func(o *loadOptions) { o.metaparameters = m }
}

// WithBasePath anchors relative `operator_imports` refs (esm-spec
// §9.7.2) for LoadString / LoadDocument input. LoadPath derives it from the
// file's directory automatically; an explicit WithBasePath overrides that.
func WithBasePath(dir string) LoadOption {
	return func(o *loadOptions) { o.basePath, o.basePathSet = dir, true }
}

func applyLoadOptions(opts []LoadOption) loadOptions {
	o := loadOptions{basePath: "."}
	for _, opt := range opts {
		if opt != nil {
			opt(&o)
		}
	}
	return o
}

// LoadPath reads an ESM document from the specified filesystem path and
// validates it against the JSON schema. After parsing, it resolves any
// subsystem references relative to the file's directory.
//
// It takes a filesystem path; LoadString takes JSON text and LoadDocument an
// already-decoded document.
func LoadPath(path string, opts ...LoadOption) (*ESMFile, error) {
	// Read the file
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("failed to read file %s: %w", path, err)
	}
	// esm-spec §1.2.1: a `.md` or `.typ` file is a source document, read by its
	// extension into the JSON text everything below takes.
	if data, err = decodeDocumentText(data, path); err != nil {
		return nil, fmt.Errorf("failed to read %s: %w", path, err)
	}

	basePath := filepath.Dir(path)
	// The loader-API bindings, kept SEPARATE from rootMetaEnv below. They reach
	// the `subsystems.<k>` mount form too (esm-spec §4.7 "Two mount forms, one
	// mechanism"): a leaf mounted as a subsystem gets the same §9.7.6 site-4
	// backfill a top-level-mounted leaf gets, so a discovered §8.9.4 `extent`
	// sizes its axis at either attachment point. rootMetaEnv is a FOLD
	// environment — this document's declared defaults included — and must not be
	// forwarded in its place.
	apiMeta := applyLoadOptions(opts).metaparameters

	// Capture the ROOT document's closed metaparameter environment (declared
	// integer defaults overlaid with the loader-API bindings) from the raw JSON
	// BEFORE LoadString's template-machinery pass has consumed the
	// `metaparameters` block — the resolved esmFile no longer carries it. This
	// is the scope against which a §4.7 subsystem mount edge's binding
	// EXPRESSIONS fold (e.g. `NTGT = NX*NY`, esm-spec §9.7.6 binding site 3),
	// and the scope a §4.7 contribution folds against as it merges.
	// The root's wire boundary and version gates, against the AUTHORED root
	// before the inlining below splices its mounts in (prepareRoot).
	prepared, rootView, err := prepareRoot(string(data))
	if err != nil {
		return nil, err
	}
	data = []byte(prepared)

	var rootMetaEnv map[string]int64
	var staged *indexSetRegistry
	var mountOpts []LoadOption
	var lifted map[string]bool
	if rootView != nil {
		rootMetaEnv = metaEnvFromDecls(rootView["metaparameters"], apiMeta)

		// esm-spec §8.9.4 "When the check is evaluated": collect the
		// mount-declared metaparameter set — and run the static `extent` check —
		// on the AUTHORED view, HERE, before the inlining below consumes each
		// mounted leaf's `metaparameters`. The same collector LoadString would
		// run, run once, and handed down so loadPrepared does not recompute it
		// from text that is no longer the authored text.
		md, cerr := rootMountContext(rootView, basePath, apiMeta)
		if cerr != nil {
			return nil, cerr
		}
		mountOpts = []LoadOption{withAuthoredMountDeclared(md)}

		// esm-spec §4.7: a `{ref}` resolves "before validation or any other
		// processing". Splice the root's own mounts in HERE, ahead of
		// LoadString's §9.7 machinery, so the §9.6.3 fixpoint lowers through the
		// mounted content — without this a rule the root's own component
		// declares in its own `operator_imports` never reaches a
		// rewrite-target inside a component that component mounts (issue #311).
		//
		// Only the CONTENT moves. The `index_sets` those mounts contribute are
		// STAGED and applied after LoadString has closed the root (§9.7.6), by
		// `applyStagedIndexSets` below. Merging them here would put a §4.7
		// contribution back before the close, which is what
		// `tests/fixtures/data_source_extent_scope/mount_merge_order_*.esm`
		// guards against.
		//
		// Returns nil for a document that mounts nothing — nearly all of them —
		// and only then is the authored text handed on untouched. Otherwise the
		// re-encode below sorts map keys, so the declaration order — the root's
		// own and each mounted leaf's — travels down beside the text as the
		// key-order table the inlining recovered.
		models, _ := rootView[topLevelModelMount.section].(map[string]any)
		lifted = liftedModels(models)
		st, orders, ierr := inlineRootRefsRaw(rootView, prepared, basePath, apiMeta)
		if ierr != nil {
			return nil, fmt.Errorf("failed to resolve subsystem references: %w", ierr)
		}
		if st != nil {
			inlined, merr := json.Marshal(rootView)
			if merr != nil {
				return nil, fmt.Errorf("re-encoding the document after §4.7 inlining: %w", merr)
			}
			// The RAISED FLOOR (docs/content/rfcs/faq-node-rename.md §5.5). This
			// document is no longer the AUTHORED one: a legal 1.0.0 assembly that
			// mounts a `faq`-using leaf now CONTAINS `faq` without ever having
			// spelled it, so its declared version is raised with it to stay
			// self-consistent. The floor only ever raises, and it is the same
			// stamp emit applies — one step earlier. Pinned by
			// TestRaisedFloorAdmitsAnInlinedFaqDocument. A mounted leaf's
			// unit-bearing expression nodes raise it to 1.2.0, and its variable
			// bounds to 2.1.0, the same way.
			data = []byte(raiseEsmFloors(string(inlined)))
			// The view no longer matches the text; loadPrepared decodes the text.
			rootView = nil
			staged = st
			mountOpts = append(mountOpts, withAuthoredKeyOrders(orders))
		}
	}

	esmFile, err := loadPrepared(string(data), rootView,
		applyLoadOptions(append(append([]LoadOption{WithBasePath(basePath)}, opts...), mountOpts...)))
	if err != nil {
		return nil, err
	}

	// The root has now CLOSED, so the staged §4.7 contributions can land.
	if err := applyStagedIndexSets(esmFile, staged, rootMetaEnv); err != nil {
		return nil, fmt.Errorf("failed to resolve subsystem references: %w", err)
	}

	// Anything the early pass could not reach — a remote `{ref}` — still
	// resolves here. For a document that pass inlined, no `{ref}` is left and
	// this is a no-op.
	if err := resolveSubsystemRefsWithMeta(esmFile, basePath, rootMetaEnv, apiMeta); err != nil {
		return nil, fmt.Errorf("failed to resolve subsystem references: %w", err)
	}

	if err := refuseResolvedSiblingReads(esmFile, lifted); err != nil {
		return nil, fmt.Errorf("failed to resolve subsystem references: %w", err)
	}

	// One `deprecated_records_per_sample` warning for this load, after the
	// mounts, so a mounted component's sites are named with the root's.
	warnDeprecatedRecordsPerSample(esmFile)
	warnDeprecatedSystemKind(esmFile)
	return esmFile, nil
}

// prepareRoot is the root document's wire boundary and version gates, the ONE
// place both LoadPath and LoadString run them: prepareDocumentOps, then
// fileVersionGates
// on the decoded result. It returns the prepared text and its decoded view, or
// a nil view when the text does not decode (schema validation reports that).
//
// The gates read the root's declared `esm` AS RAISED (esm-spec §4.7 "Each file
// is held to its OWN declared `esm` version"): only `faq_version_too_old`
// reads the authored version, inside prepareDocumentOps. LoadPath calls this
// before it inlines the root's mounts, so the gates see the root's own content
// and never a mounted leaf's.
func prepareRoot(jsonStr string) (string, map[string]any, error) {
	prepared, err := prepareDocumentOps(jsonStr)
	if err != nil {
		return "", nil, err
	}
	view, derr := decodeJSONView([]byte(prepared))
	if derr != nil {
		return prepared, nil, nil
	}
	if err := fileVersionGates(view, jsonStr); err != nil {
		return "", nil, err
	}
	// Classify the authored root before LoadPath follows its component refs.
	if err := rejectImpureCouplingLibrary(view, "<root>"); err != nil {
		return "", nil, err
	}
	if err := validateMountLiftAxes(view); err != nil {
		return "", nil, err
	}
	return prepared, view, nil
}

// fileVersionGates runs every version gate that reads a document's raw view
// against that document's own declared `esm` (esm-spec §4.7 "Each file is held
// to its OWN declared `esm` version"): the gates a mounted leaf is also held to
// (mountedContentVersionGates), then `solver.external` and `solver.time_span`
// (1.3.0). The `faq` gate is applied at the wire boundary, prepareDocumentOps.
//
// It must be given ONE file's view, the root's before its mounts are inlined.
// Given a document with mounted content spliced in, it would judge that
// content against the mounting file's version. text is the JSON the view was
// decoded from.
func fileVersionGates(view map[string]any, text string) error {
	if err := mountedContentVersionGates(view, text); err != nil {
		return err
	}
	for _, gate := range []func(map[string]any) error{
		RejectSolverExternalPreV13,
		RejectSolverTimeSpanPreV13,
	} {
		if err := gate(view); err != nil {
			return err
		}
	}
	return nil
}

// mountedContentVersionGates is the part of fileVersionGates a MOUNTED leaf is
// held to, against the leaf's own `esm`: apply_operator (0.4.0),
// the §9.7 template constructs (0.8.0), the top-level `solver` block (1.1.0),
// unit-bearing expression nodes (1.2.0), variable bounds (2.1.0, the
// expression form 2.7.0) and a model's `placeholder` (2.8.0). The `solver.external` and
// `solver.time_span` gates are the root's alone: those fields do not cross
// the mount (esm-spec §2.2.6 "Mounting";
// tests/conformance/solver_external/fixtures/mount_leaf_v120.esm). text is the
// JSON the view was decoded from.
func mountedContentVersionGates(view map[string]any, text string) error {
	for _, gate := range []func(map[string]any) error{
		RejectExpressionTemplatesPreV04,
		RejectTemplateImportsPreV08,
		RejectSolverPreV11,
		rejectConstUnitsPreV12,
	} {
		if err := gate(view); err != nil {
			return err
		}
	}
	if err := rejectVariableBoundsByVersion(view, text); err != nil {
		return err
	}
	return rejectPlaceholderByVersion(view, text)
}

// LoadDocument parses an ESM document that is ALREADY decoded into a Go map
// — the same document a `.esm` file holds, just already unmarshalled. It runs
// the identical pipeline LoadString runs.
//
// One thing it CANNOT recover is declaration order: a map[string]any has none,
// and re-encoding it writes the keys sorted. A document loaded this way
// therefore flattens with sorted-name order wherever esm-libraries-spec §4.7.5
// step 4 asks for document order. Use LoadPath / LoadString when the order
// matters.
func LoadDocument(document map[string]any, opts ...LoadOption) (*ESMFile, error) {
	jsonBytes, err := json.Marshal(document)
	if err != nil {
		return nil, fmt.Errorf("failed to re-encode document: %w", err)
	}
	return LoadString(string(jsonBytes), opts...)
}

// LoadString parses an ESM file from JSON TEXT and validates it against the JSON schema
func LoadString(jsonStr string, opts ...LoadOption) (*ESMFile, error) {
	// esm 1.1.0: settle expression-node `op` spellings at the wire boundary,
	// ahead of every other pass, so the version gates, the schema, the typed
	// tree and Emit all see exactly one tag
	// (docs/content/rfcs/faq-node-rename.md).
	prepared, view, err := prepareRoot(jsonStr)
	if err != nil {
		return nil, err
	}
	file, err := loadPrepared(prepared, view, applyLoadOptions(opts))
	if err != nil {
		return nil, err
	}
	// One `deprecated_records_per_sample` warning for this load (LoadPath
	// warns for its own; it does not come through here).
	warnDeprecatedRecordsPerSample(file)
	warnDeprecatedSystemKind(file)
	return file, nil
}

// loadPrepared is LoadString after prepareRoot: jsonStr has passed the wire
// boundary and the root's version gates. view is jsonStr decoded, or nil to
// have it decoded here (LoadPath hands over inlined text it has no view of).
func loadPrepared(jsonStr string, view map[string]any, o loadOptions) (*ESMFile, error) {
	if view == nil {
		view, _ = decodeJSONView([]byte(jsonStr))
	}

	// esm-spec §4.7 / §8.9.4: the mount-declared metaparameter set and the static
	// `extent` check are computed HERE, on the AUTHORED text, before anything
	// resolves — and deliberately as early as the wire boundary allows.
	//
	// Both read the unresolved `{ref}` mount edges: a §4.7 mount CONSUMES the
	// leaf's `metaparameters` at its edge (§9.7.6 site 3), so once refs are
	// resolved those names are gone and the walk finds nothing. That makes the
	// placement load-bearing rather than incidental, and it must not drift later:
	// resolving refs ahead of the root machinery is a legitimate thing to want
	// (a rewrite target inside a mounted component only lowers if the content is
	// spliced in first), and the moment it happens anywhere below this line, a
	// conforming `extent` naming a mounted leaf's metaparameter would be refused.
	//
	// Moving the check AFTER the close is not the alternative it appears to be:
	// the close folds this document's own `index_sets` sizes to integers, which
	// makes `documentIsInResolvedShape` true for any mount-less document and
	// silently exempts it — so the purest typo, a single file whose `extent`
	// misspells a metaparameter it declares itself, stops being caught at all.
	// Measured both ways; see esm-spec §8.9.4.
	var authoredMountDeclared map[string]bool
	if o.authoredMountDeclaredSet {
		// A caller that inlined refs first already ran the collector and the
		// check on the AUTHORED bytes (withAuthoredMountDeclared). The text here
		// is not the authored text, so neither is run again on it.
		authoredMountDeclared = o.authoredMountDeclared
	} else if view != nil {
		md, cerr := rootMountContext(view, o.basePath, o.metaparameters)
		if cerr != nil {
			return nil, cerr
		}
		authoredMountDeclared = md
	}

	// Load-time checks that read a generic map view of the JSON (UseNumber to
	// preserve int/float), surfaced before schema validation so the user sees
	// the specific diagnostic instead of a generic schema error. The version
	// gates already ran in prepareRoot.
	if view != nil {
		// Top-level `operators` beside a component payload is a
		// template-library payload no component can see (esm-spec §9.7.1).
		if err := rejectImpureTemplateLibrary(view); err != nil {
			return nil, err
		}
		if err := rejectSolverExternalUnresolved(view); err != nil {
			return nil, err
		}
		// esm-spec §2.2.7: on the root alone -- a mounted leaf's `solver`
		// block never reaches this view.
		if err := rejectSolverTimeSpanInvalid(view); err != nil {
			return nil, err
		}
		// esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6: the schema's `ComponentKey`
		// and `independent_variable` patterns refuse a dotted or empty key and
		// a dotted independent variable too, but only this names the code and
		// the name's pointer.
		if err := nameRuleError(rawNameErrors(view)); err != nil {
			return nil, err
		}
		// esm-spec §4.9.1.4: models and reaction systems share one namespace.
		if err := firstDuplicateComponentKeyError(rawDuplicateComponentKeyErrors(view)); err != nil {
			return nil, err
		}
	}

	// First, validate against JSON schema. A resolved mount carries a private
	// mark until its component is lowered, below.
	result, err := validateJSONSchema(withoutMountedKeys(jsonStr))
	if err != nil {
		return nil, fmt.Errorf("schema validation failed: %w", err)
	}

	if !result.IsValid {
		var errorStrs []string
		for _, schemaErr := range result.SchemaErrors {
			errorStrs = append(errorStrs,
				fmt.Sprintf("%s: %s (%s)", schemaErr.Path, schemaErr.Message, schemaErr.Keyword))
		}
		return nil, fmt.Errorf("JSON schema validation failed: %s", strings.Join(errorStrs, "; "))
	}

	// Resolve esm-spec §9.7 machinery — template-library imports (depth-first
	// post-order, per-edge metaparameter instantiation), index_sets merge,
	// metaparameter close+fold — then expand `apply_operator` ops
	// / fire `match` rules to the §9.6.3 fixpoint (esm-spec §9.6 /
	// docs/rfcs/ast-expression-templates.md). After both passes the JSON has
	// no apply_operator nodes, no operators blocks, no
	// imports, and no metaparameters — the typed struct sees only normal
	// Expression ASTs (Option A round-trip).
	//
	// EXCEPT for the two DECLARATION blocks. §9.6.4 rule 5: Option A expands CALL
	// SITES; it does not delete DECLARATIONS. The top-level `operators`
	// registry and `metaparameters` block are peers of `index_sets`, and they
	// survive parse → emit VERBATIM — a template-library file must round-trip to
	// itself. The resolver restores them onto its own output from an equivalent
	// pre-folding snapshot (template_resolve.go); they are captured from the
	// AUTHORED document here as well because the typed struct is built from the
	// post-Expand JSON, which makes "verbatim" literal: whatever the passes did to
	// their working copies cannot perturb what is re-emitted.
	authoredTemplates, authoredMetaparams := authoredDeclarationBlocks(jsonStr)

	// The AUTHORED key order of every object in the document, recorded BEFORE
	// the template pass re-marshals its map[string]any working copy (Go's
	// encoder writes map keys sorted, so the expanded text no longer carries
	// declaration order). esm-libraries-spec §4.7.5 step 4 makes document
	// order normative for every map a FlattenedSystem carries.
	authoredOrders := o.authoredKeyOrders
	if authoredOrders == nil {
		authoredOrders = extractTemplateOrders(jsonStr)
	}

	// esm-spec §4.7 "Two mount forms, one mechanism": a top-level `models.<k>`
	// or `reaction_systems.<k>` that is a bare `{ref}` is a MOUNT EDGE, not a
	// component. `ESMFile.Models` and `ESMFile.ReactionSystems` are maps of the
	// component type, so the decode below turns such an entry into an EMPTY
	// component and the edge — its `ref`, its `bindings`, its
	// `index_set_rename`, its §9.7.10 form-A `operator_imports` — is
	// gone. Snapshot the edges off the text so the ref resolver can run the
	// §4.7 edge pipeline on them.
	//
	// Taken from the AUTHORED text, BEFORE the machinery pass below. That pass
	// walks each top-level entry as a COMPONENT and ends each one with
	// `delete(comp, "operator_imports")` — it cannot tell a mount
	// edge from a component — so a snapshot taken after it carried the edge's
	// `ref` but had silently lost the edge's injection, and a §9.7.10 form-A
	// injection at this mount form lowered nothing at all, even with the
	// rewrite-target in the mounted leaf's own equation. Nothing in the edge
	// needs the root's fold: `ref` and `index_set_rename` are strings, and
	// `bindings` are metaparameter EXPRESSIONS folded at the edge against
	// `rootMetaEnv`, which LoadPath captures from the raw document for exactly
	// that reason. The merge of the leaf's axes into `file.IndexSets` still
	// happens where it did, after the root close, so both mount forms stay on
	// one side of esm-spec §9.7.6 as before.
	topLevelRefs := extractTopLevelRefEdges(jsonStr)

	authoredTemplateRHS := authoredTemplateApplications(view)

	expanded, componentTemplates, loweredUnits, err := resolveAndLowerJSONCapturingUnits(jsonStr, o.basePath, o.metaparameters,
		authoredMountDeclared, authoredOrders, true)
	if err != nil {
		return nil, err
	}
	jsonStr = expanded

	// Parse JSON into our struct. ESMFile implements json.Unmarshaler, so a
	// top-level decoder's UseNumber setting would NOT reach the nested
	// Expression slots — the int/float wire distinction (discretization RFC
	// §5.4.1) is instead preserved deeper down, by UnmarshalExpression's own
	// UseNumber decoder for every Expression-bearing field, with the residual
	// json.Number tokens cleaned up by normalizeNumericLiterals below.
	var esmFile ESMFile
	if err := json.Unmarshal([]byte(jsonStr), &esmFile); err != nil {
		return nil, fmt.Errorf("failed to unmarshal JSON: %w", err)
	}

	// Convert residual json.Number tokens (only appear inside Expression
	// slots and other interface{} fields) to int64 or float64 per RFC §5.4.6
	// round-trip parse rule: a token containing '.', 'e', or 'E' is a float;
	// otherwise it is an integer.
	normalizeNumericLiterals(&esmFile)

	// esm-spec §8.2.1: resolve every data source's location against this
	// document's own directory. On the typed struct rather than on the JSON
	// text because this pipeline is text-based and has already recorded the
	// AUTHORED key order off that text (extractTemplateOrders); decoding to a
	// map and re-encoding to substitute two strings would destroy the order
	// every FlattenedSystem depends on. The typed field is what the serializer
	// emits, so the resolved form still reaches emit.
	if err := resolveDataSourceURLs(&esmFile, o.basePath); err != nil {
		return nil, err
	}

	// esm-spec §10.10 / §4.7: a relative `coupling_import` `ref` names a file
	// relative to THIS document, not to the working directory Flatten runs in.
	// Flatten never learns where the document came from, so the base is recorded
	// here — the refs themselves stay as authored, because the entry must
	// round-trip verbatim (§10.10.3). A document the caller gave no base for —
	// a bare LoadString / LoadDocument — keeps Flatten's own base instead.
	if o.basePathSet && o.basePath != "" {
		esmFile.couplingImportBase = o.basePath
	}
	// esm-spec §2.2.6: `solver.external` resolves against the directory of the
	// file read, or the working directory for a string load. Recorded absolute,
	// here, so a later change of working directory does not move it.
	esmFile.documentBase = absoluteDirectory(o.basePath)

	// Reattach the authored declaration blocks (see authoredDeclarationBlocks).
	esmFile.ExpressionTemplates = authoredTemplates
	esmFile.Metaparameters = authoredMetaparams
	esmFile.keyOrders = authoredOrders
	esmFile.topLevelRefs = topLevelRefs
	esmFile.extentSizedSets = extentSizedIndexSets(view)
	// Mark the EMPTY component each unresolved edge decoded to, so nothing
	// consumes it as a system until ResolveSubsystemRefs splices the leaf in.
	markUnresolvedTopLevelMounts(&esmFile)
	// Replay the authored `species` key order onto each reaction system itself.
	// DeriveODEs and StoichiometricMatrix take a bare *ReactionSystem and so
	// cannot reach esmFile.keyOrders, but species declaration order is
	// observable in both their results (API_SPEC.md §5.10). See
	// ReactionSystem.speciesOrder.
	attachSpeciesOrders(&esmFile)
	esmFile.componentTemplates = componentTemplates
	// esm 2.4.0: a loaded document holding a definition block (a surviving
	// reference's closure) is stamped at least 2.4.0, the version that names
	// `operators` / `apply_operator` — the floor emit applies (esm-spec §9.6.5,
	// §9.6.12; templateMachineryMinESM).
	if len(componentTemplates) > 0 && esmVersionBelow3(map[string]any{"esm": esmFile.ESM}, templateMachineryMinESM) {
		esmFile.ESM = templateMachineryMinESM
	}
	esmFile.authoredTemplateRHS = authoredTemplateRHS

	// v0.3.0 closes the function registry (closed-function-registry RFC).
	// Reject any v0.2.x file that still carries the removed top-level
	// `operators` / `registered_functions` blocks or an explicit `call`
	// op anywhere in an expression tree. The schema also rejects these,
	// but we add structural checks at the file boundary so callers that
	// bypass schema validation still see a clear error.
	if err := rejectDeprecatedV02Blocks(jsonStr); err != nil {
		return nil, err
	}
	if err := rejectCallOps(&esmFile); err != nil {
		return nil, err
	}

	// Lower `enum` ops to `const` integer nodes per esm-spec §9.3. After
	// this pass, no `enum` op remains in the in-memory representation.
	//
	// The MUTATING twin: esmFile is this function's own local, being built, and
	// is discarded outright on error — so there is nothing here for the pure
	// form's copy to protect, and copying the whole document on every load
	// would be pure cost.
	if err := LowerEnumsMut(&esmFile); err != nil {
		return nil, err
	}
	esmFile.takeTemplateOrigins()
	esmFile.rememberTransforms()
	// Keyed by the live sites as loaded, after every load-time rewrite of them.
	esmFile.loweredUnitEqs = indexLoweredUnitSites(&esmFile, loweredUnits)

	// According to spec Section 2.1a: load() should succeed for valid JSON that
	// passes schema validation but fails structural validation. Structural issues
	// should only be reported by the separate validate() function.
	// Therefore, we skip the structural validation here.

	return &esmFile, nil
}

// normalizeJSONNumber converts a json.Number to int64 (no '.', no 'e'/'E') or
// float64 per discretization RFC §5.4.6 round-trip parse rule. Values outside
// int64 range fall back to float64.
func normalizeJSONNumber(n json.Number) any {
	s := string(n)
	if strings.ContainsAny(s, ".eE") {
		f, err := n.Float64()
		if err != nil {
			return s
		}
		return f
	}
	i, err := n.Int64()
	if err == nil {
		return i
	}
	// Integer grammar but outside int64 range — fall back to float.
	f, err := n.Float64()
	if err != nil {
		return s
	}
	return f
}

// normalizeExpression walks an Expression tree and replaces json.Number tokens
// with int64 or float64 per RFC §5.4.6. It is TOTAL over the Expression union:
// every value it does not recognize is returned unchanged, which is required so
// it can be handed to mapExprChildren as the child-normalizer (mapExprChildren
// applies it to raw-JSON slots — Attrs/Bindings/Ranges/Regions/aggregate
// scalars — that carry non-node leaves).
func normalizeExpression(expr Expression) Expression {
	switch e := expr.(type) {
	case json.Number:
		return normalizeJSONNumber(e)
	case ExprNode:
		// Route the child recursion through the shared field-preserving walker
		// so a newly added Expression-bearing field can never be missed here.
		// f never errors, so the returned error is always nil.
		out, _ := mapExprChildren(e, func(child Expression) (Expression, error) {
			return normalizeExpression(child), nil
		})
		return out
	case *ExprNode:
		if e == nil {
			return e
		}
		// Delegate to the value case, then write the normalized node back
		// through the pointer so callers that reuse the *ExprNode see it.
		if nv, ok := normalizeExpression(*e).(ExprNode); ok {
			*e = nv
		}
		return e
	case []any:
		for i, a := range e {
			e[i] = normalizeExpression(a)
		}
		return e
	case map[string]any:
		for k, v := range e {
			e[k] = normalizeExpression(v)
		}
		return e
	default:
		return expr
	}
}

// normalizeNumericLiterals walks the parsed ESMFile and normalizes json.Number
// tokens to int64 or float64 in every Expression-bearing field.
func normalizeNumericLiterals(ef *ESMFile) {
	if ef.Models != nil {
		for name, model := range ef.Models {
			normalizeModelLiterals(&model)
			ef.Models[name] = model
		}
	}
	if ef.ReactionSystems != nil {
		for name, rs := range ef.ReactionSystems {
			normalizeReactionSystemLiterals(&rs)
			ef.ReactionSystems[name] = rs
		}
	}
}

// normalizeDiscreteEventLiterals normalizes the Expression-bearing slots of a
// discrete event (its condition-trigger expression and each affect RHS).
func normalizeDiscreteEventLiterals(de *DiscreteEvent) {
	for j := range de.Affects {
		de.Affects[j].RHS = normalizeExpression(de.Affects[j].RHS)
	}
	if de.Trigger.Expression != nil {
		de.Trigger.Expression = normalizeExpression(de.Trigger.Expression)
	}
}

// normalizeContinuousEventLiterals normalizes the Expression-bearing slots of a
// continuous event (each condition, each affect RHS, and each affect_neg RHS).
func normalizeContinuousEventLiterals(ce *ContinuousEvent) {
	for j := range ce.Conditions {
		ce.Conditions[j] = normalizeExpression(ce.Conditions[j])
	}
	for j := range ce.Affects {
		ce.Affects[j].RHS = normalizeExpression(ce.Affects[j].RHS)
	}
	for j := range ce.AffectNeg {
		ce.AffectNeg[j].RHS = normalizeExpression(ce.AffectNeg[j].RHS)
	}
}

func normalizeModelLiterals(m *Model) {
	if m == nil {
		return
	}
	for name := range m.Variables {
		v := m.Variables[name]
		// Every Expression position on a variable is now inside its parameter
		// `update` (esm-spec §5.4); VariableExprSites enumerates them so this
		// pass cannot miss one the way a hand-listed field set would.
		for _, site := range VariableExprSites(&v) {
			site.Set(normalizeExpression(site.Expr))
		}
		if v.Default != nil {
			v.Default = normalizeExpression(v.Default)
		}
		m.Variables[name] = v
	}
	for i := range m.Equations {
		m.Equations[i].LHS = normalizeExpression(m.Equations[i].LHS)
		m.Equations[i].RHS = normalizeExpression(m.Equations[i].RHS)
	}
	for name, g := range m.Guesses {
		m.Guesses[name] = normalizeExpression(g)
	}
	for i := range m.DiscreteEvents {
		normalizeDiscreteEventLiterals(&m.DiscreteEvents[i])
	}
	for i := range m.ContinuousEvents {
		normalizeContinuousEventLiterals(&m.ContinuousEvents[i])
	}
}

func normalizeReactionSystemLiterals(rs *ReactionSystem) {
	if rs == nil {
		return
	}
	for i := range rs.Reactions {
		rs.Reactions[i].Rate = normalizeExpression(rs.Reactions[i].Rate)
	}
	for i := range rs.ConstraintEquations {
		rs.ConstraintEquations[i].LHS = normalizeExpression(rs.ConstraintEquations[i].LHS)
		rs.ConstraintEquations[i].RHS = normalizeExpression(rs.ConstraintEquations[i].RHS)
	}
	for i := range rs.DiscreteEvents {
		normalizeDiscreteEventLiterals(&rs.DiscreteEvents[i])
	}
	for i := range rs.ContinuousEvents {
		normalizeContinuousEventLiterals(&rs.ContinuousEvents[i])
	}
}

// rejectDeprecatedV02Blocks fails LoadString with a structural error when
// the input still declares the v0.2.x `registered_functions` top-level block
// removed by the closed-function-registry RFC. (A top-level `operators` block
// is the esm-2.4.0 operator-library payload, esm-spec §9.7.1, not refused.) The schema
// already rejects these for v0.3.0 inputs; this is a redundant boundary
// check that survives bypassed schema validation.
func rejectDeprecatedV02Blocks(jsonStr string) error {
	var top map[string]json.RawMessage
	if err := json.Unmarshal([]byte(jsonStr), &top); err != nil {
		// Non-object root would have failed schema validation upstream.
		return nil
	}
	if _, ok := top["registered_functions"]; ok {
		return fmt.Errorf("deprecated_v02_block: top-level `registered_functions` was removed in v0.3.0 " +
			"(closed-function-registry RFC §6); rewrite call ops as AST")
	}
	return nil
}

// rejectCallOps walks every expression tree and fails LoadString if any node
// carries `op: "call"`. The `call` op was removed in v0.3.0 in favor of the
// closed-registry `fn` op (esm-spec §4.4 / §9.2).
//
// Node recursion routes through mapExprChildren so every Expression-bearing
// field is covered (not just Args/TableAxes), and the carrier walk reaches
// every top-level expression slot: equations, initialization equations,
// guesses, parameter `update` rules, event triggers/conditions/affects, and —
// on reaction systems — reaction rates and constraint equations.
func rejectCallOps(file *ESMFile) error {
	var visit func(expr Expression) error
	visit = func(expr Expression) error {
		if node, ok := asExprNode(expr); ok {
			if node.Op == "call" {
				return fmt.Errorf("deprecated_call_op: `call` op was removed in v0.3.0; " +
					"use `fn` with a closed-registry name (esm-spec §4.4 / §9.2)")
			}
			_, err := mapExprChildren(node, func(child Expression) (Expression, error) {
				return child, visit(child)
			})
			return err
		}
		// Raw containers (e.g. a decoded Attrs/Bindings value) may still hold
		// operator objects; descend deterministically.
		switch v := expr.(type) {
		case []any:
			for _, a := range v {
				if err := visit(a); err != nil {
					return err
				}
			}
		case map[string]any:
			for _, k := range sortedKeys(v) {
				if err := visit(v[k]); err != nil {
					return err
				}
			}
		}
		return nil
	}

	visitEquations := func(eqs []Equation) error {
		for _, eq := range eqs {
			if err := visit(eq.LHS); err != nil {
				return err
			}
			if err := visit(eq.RHS); err != nil {
				return err
			}
		}
		return nil
	}
	visitDiscreteEvent := func(de *DiscreteEvent) error {
		if de.Trigger.Expression != nil {
			if err := visit(de.Trigger.Expression); err != nil {
				return err
			}
		}
		for _, aff := range de.Affects {
			if err := visit(aff.RHS); err != nil {
				return err
			}
		}
		return nil
	}
	visitContinuousEvent := func(ce *ContinuousEvent) error {
		for _, cond := range ce.Conditions {
			if err := visit(cond); err != nil {
				return err
			}
		}
		for _, aff := range ce.Affects {
			if err := visit(aff.RHS); err != nil {
				return err
			}
		}
		for _, aff := range ce.AffectNeg {
			if err := visit(aff.RHS); err != nil {
				return err
			}
		}
		return nil
	}

	for _, m := range file.Models {
		for name := range m.Variables {
			v := m.Variables[name]
			for _, site := range VariableExprSites(&v) {
				if err := visit(site.Expr); err != nil {
					return err
				}
			}
		}
		if err := visitEquations(m.Equations); err != nil {
			return err
		}
		for _, g := range m.Guesses {
			if err := visit(g); err != nil {
				return err
			}
		}
		for i := range m.DiscreteEvents {
			if err := visitDiscreteEvent(&m.DiscreteEvents[i]); err != nil {
				return err
			}
		}
		for i := range m.ContinuousEvents {
			if err := visitContinuousEvent(&m.ContinuousEvents[i]); err != nil {
				return err
			}
		}
	}
	for _, rs := range file.ReactionSystems {
		for _, r := range rs.Reactions {
			if err := visit(r.Rate); err != nil {
				return err
			}
		}
		if err := visitEquations(rs.ConstraintEquations); err != nil {
			return err
		}
		for i := range rs.DiscreteEvents {
			if err := visitDiscreteEvent(&rs.DiscreteEvents[i]); err != nil {
				return err
			}
		}
		for i := range rs.ContinuousEvents {
			if err := visitContinuousEvent(&rs.ContinuousEvents[i]); err != nil {
				return err
			}
		}
	}
	return nil
}

// validateJSONSchema validates the JSON string against the ESM JSON schema
func validateJSONSchema(jsonStr string) (*ValidationResult, error) {
	// Load the embedded schema
	schemaLoader := gojsonschema.NewBytesLoader(embeddedSchema)

	// Load the document
	documentLoader := gojsonschema.NewStringLoader(jsonStr)

	// Validate
	result, err := gojsonschema.Validate(schemaLoader, documentLoader)
	if err != nil {
		return nil, fmt.Errorf("validation error: %w", err)
	}

	// Convert result to new ValidationResult format
	validationResult := &ValidationResult{
		IsValid:          result.Valid(),
		SchemaErrors:     []SchemaError{},
		StructuralErrors: []StructuralError{},
		UnitWarnings:     []UnitWarning{},
	}

	if !result.Valid() {
		// gojsonschema reports a failed `oneOf`/`anyOf` only as a SHALLOW
		// composition error at the branch point — it does not surface the
		// sub-schema errors (a missing `required`, a mismatched `const`) that
		// explain WHY each branch failed, which AJV (the reference producer) does.
		// The ESM schema wraps every component in a `oneOf` (a coupling entry, a
		// model-vs-subsystem-ref, an event trigger), so most pinned sub-branch
		// errors would otherwise hide behind a bare `oneOf`. descendSchemaErrors
		// recovers them by compiling each failing branch standalone and
		// re-validating the offending subtree — see schema_descent.go.
		validationResult.SchemaErrors = collectSchemaErrorsWithDescent(jsonStr, result.Errors())
	}

	return validationResult, nil
}

// gojsonschemaKeywordMap translates gojsonschema's library-specific error
// "type" strings (errors.go) into the standard JSON-Schema keyword vocabulary
// the cross-language conformance harness pins on (CONFORMANCE_SPEC.md §7.1.2).
// gojsonschema names, e.g., a failed `type` check `invalid_type` and a failed
// `minItems` check `array_min_items`; the harness (and AJV, the reference
// producer) speak the schema keywords themselves. Any type absent from this map
// passes through unchanged, so genuine keywords gojsonschema already names
// correctly (`pattern`, `enum`, `const`, `format`, `required`, `not`) still
// emit, and a future gojsonschema type never silently becomes empty.
var gojsonschemaKeywordMap = map[string]string{
	"additional_property_not_allowed": "additionalProperties",
	"array_max_items":                 "maxItems",
	"array_max_properties":            "maxProperties",
	"array_min_items":                 "minItems",
	"array_min_properties":            "minProperties",
	"array_no_additional_items":       "additionalItems",
	"condition_else":                  "else",
	"condition_then":                  "then",
	"invalid_property_name":           "propertyNames",
	"invalid_property_pattern":        "patternProperties",
	"invalid_type":                    "type",
	"missing_dependency":              "dependencies",
	"multiple_of":                     "multipleOf",
	"number_all_of":                   "allOf",
	"number_any_of":                   "anyOf",
	"number_gt":                       "exclusiveMinimum",
	"number_gte":                      "minimum",
	"number_lt":                       "exclusiveMaximum",
	"number_lte":                      "maximum",
	"number_not":                      "not",
	"number_one_of":                   "oneOf",
	"string_gte":                      "minLength",
	"string_lte":                      "maxLength",
	"unique":                          "uniqueItems",
}

// schemaKeyword maps a gojsonschema error type to the standard JSON-Schema
// keyword, falling back to the raw type for keywords gojsonschema already names
// canonically (or any type not yet mapped).
func schemaKeyword(t string) string {
	if k, ok := gojsonschemaKeywordMap[t]; ok {
		return k
	}
	return t
}

// jsonPointerFromContext converts a gojsonschema validation context
// ("(root).models.BadDiscrete.variables.wind", array indices as ".0") into an
// RFC-6901 JSON Pointer with the document root as the empty string ""
// ("/models/BadDiscrete/variables/wind"). A context of just "(root)" yields "".
//
// The context is split on a NUL delimiter rather than "." so a property name
// that itself contains "." is not mis-segmented, and each segment is
// JSON-Pointer escaped (~ → ~0, / → ~1).
func jsonPointerFromContext(ctx *gojsonschema.JsonContext) string {
	if ctx == nil {
		return ""
	}
	segments := strings.Split(ctx.String("\x00"), "\x00")
	// segments[0] is the root sentinel "(root)"; drop it.
	if len(segments) > 0 {
		segments = segments[1:]
	}
	var b strings.Builder
	for _, seg := range segments {
		b.WriteByte('/')
		b.WriteString(escapeJSONPointerSegment(seg))
	}
	return b.String()
}

// escapeJSONPointerSegment applies RFC-6901 reference-token escaping: "~" must
// be encoded before "/" so a literal "/" does not become "~1" and then get
// re-read as an escape.
func escapeJSONPointerSegment(s string) string {
	if !strings.ContainsAny(s, "~/") {
		return s
	}
	s = strings.ReplaceAll(s, "~", "~0")
	s = strings.ReplaceAll(s, "/", "~1")
	return s
}

// authoredDeclarationBlocks extracts the top-level `operators` and
// `metaparameters` blocks from a document AS AUTHORED, verbatim.
//
// They are declarations, not call sites (esm-spec §9.6.4 rule 5), so they survive
// parse → emit unchanged. Returning the raw bytes — rather than re-encoding a
// decoded view — is what makes that survival exact: key order, number spelling and
// all. A document carrying neither block yields two nils, and both fields are
// `omitempty`, so nothing is added to a document that never had them.
func authoredDeclarationBlocks(jsonStr string) (templates, metaparams json.RawMessage) {
	var top map[string]json.RawMessage
	if err := json.Unmarshal([]byte(jsonStr), &top); err != nil {
		return nil, nil
	}
	return top["operators"], top["metaparameters"]
}

// scanOps reads the JSON TEXT for `"op": "<name>"` pairs and reports the first
// removed op (removedOps) the text spells, or "" when there is none, and
// whether any node spells `faq`.
//
// Textual rather than a decode: the wire boundary runs on every document and
// only needs to know whether there is anything to locate. The scanner tracks
// string boundaries (including escapes) so an `"op"` appearing INSIDE some
// other string value is never mistaken for a key.
func scanOps(src string) (removed string, hasFaq bool) {
	// readString returns the content of the string literal at `at` and the
	// index just past it.
	readString := func(at int) (content string, next int) {
		j := at + 1
		for j < len(src) {
			if src[j] == '\\' {
				j += 2
				continue
			}
			if src[j] == '"' {
				return src[at+1 : j], j + 1
			}
			j++
		}
		return src[at+1:], len(src)
	}
	isSpace := func(c byte) bool { return c == ' ' || c == '\t' || c == '\n' || c == '\r' }
	i := 0
	for i < len(src) {
		if src[i] != '"' {
			i++
			continue
		}
		content, next := readString(i)
		i = next
		if content != "op" {
			continue
		}
		// Possible key position: look for `: "<value>"`.
		j := next
		for j < len(src) && isSpace(src[j]) {
			j++
		}
		if j >= len(src) || src[j] != ':' {
			continue
		}
		k := j + 1
		for k < len(src) && isSpace(src[k]) {
			k++
		}
		if k >= len(src) || src[k] != '"' {
			continue
		}
		value, vNext := readString(k)
		i = vNext
		if value == "faq" {
			hasFaq = true
		} else if _, gone := removedOps[value]; gone && removed == "" {
			removed = value
		}
	}
	return removed, hasFaq
}

// declaredEsmBelowV11 reports whether the document's `esm` field is below 1.1.0.
func declaredEsmBelowV11(jsonStr string) (declared string, below bool) {
	return declaredEsmBelow(jsonStr, 1, 1)
}

// declaredEsmBelow reports whether the document's `esm` field is below
// major.minor.0. It decodes the one field and builds no tree of the rest.
func declaredEsmBelow(jsonStr string, wantMajor, wantMinor int) (declared string, below bool) {
	var probe struct {
		Esm string `json:"esm"`
	}
	if err := json.Unmarshal([]byte(jsonStr), &probe); err != nil || probe.Esm == "" {
		return "", false
	}
	parts := strings.Split(probe.Esm, ".")
	if len(parts) < 2 {
		return probe.Esm, false
	}
	major, err1 := strconv.Atoi(parts[0])
	minor, err2 := strconv.Atoi(parts[1])
	if err1 != nil || err2 != nil {
		return probe.Esm, false
	}
	return probe.Esm, major < wantMajor || (major == wantMajor && minor < wantMinor)
}

// prepareDocumentOps is the wire boundary for expression-node `op` spellings,
// applied to EVERY document — root, {ref}-loaded child, template library,
// coupling library.
//
// Two steps, in this order:
//
//  1. A removed op (removedOps, `aggregate` among them) or a `function_tables`
//     block is rejected BY NAME as `removed_op` (checkRemovedConstructs). A
//     removed op's name is a well-formed identifier, so esm-spec §4.2 would
//     otherwise admit it as an OPEN rewrite-target op: the document would load
//     silently and fail much later as `unlowered_operator`, or never. This runs
//     before schema validation, which would otherwise report the removed fields
//     first.
//  2. The version gates on ops: `faq` arrives at esm 1.1.0 (esm-spec §2.2.4),
//     and gamma, loggamma, erf and erfc at 2.6.0 (esm-spec §4.2).
//  3. The esm-2.4.0 old spellings (`expression_templates`,
//     `expression_template_imports`, `apply_expression_template`, a spatial
//     `D`, `δ`, `∂`) are read as the new names (readOldSpellings, esm-spec
//     §9.6.12), with `deprecated_field` / `deprecated_op` warnings.
//  4. The deprecated ops `neg` and `pow` (and a `broadcast` `fn` of `neg`)
//     are rewritten to unary `-` and `^` (rewriteDeprecatedOps, esm-spec §4.2
//     "Deprecated ops"), with one `deprecated_op` warning for the document.
//
// It returns the text, rewritten only by steps 3 and 4.
func prepareDocumentOps(jsonStr string) (string, error) {
	removed, hasFaq := scanOps(jsonStr)
	if err := checkRemovedConstructs(jsonStr, removed); err != nil {
		return "", err
	}
	if declared, below := declaredEsmBelowV11(jsonStr); below && hasFaq {
		return "", fmt.Errorf(
			"faq_version_too_old: the `faq` op arrives at esm 1.1.0; file declares %s. "+
				"Raise the declared version. See docs/content/rfcs/faq-node-rename.md", declared)
	}
	// esm 2.6.0: gamma, loggamma, erf and erfc (esm-spec §4.2 "Version gate").
	if err := rejectSpecialFunctionsPreV26(jsonStr); err != nil {
		return "", err
	}
	// esm 2.4.0: the old field and op spellings, read as the new names
	// (esm-spec §9.6.12), before the `neg` / `pow` rewrite.
	jsonStr, err := readOldSpellings(jsonStr)
	if err != nil {
		return "", err
	}
	// esm 2.5.0: the deprecated `initialization_equations` block, read as `ic`
	// equations or `guesses` (esm-spec §11.4.4), and every `ic` argument checked.
	jsonStr, err = readInitializationEquations(jsonStr)
	if err != nil {
		return "", err
	}
	rewritten, sites := rewriteDeprecatedOps(jsonStr)
	warnDeprecatedOps(sites)
	return rewritten, nil
}

// raiseEsmFloorToV11 rewrites the document's declared `esm` string to 1.1.0,
// textually, so the surrounding bytes and key order survive.
func raiseEsmFloorToV11(jsonStr, declared string) string {
	return raiseEsmFloorTo(jsonStr, declared, "1.1.0")
}

// raiseEsmFloorTo rewrites the document's declared `esm` string from declared
// to target, textually, so the surrounding bytes and key order survive.
func raiseEsmFloorTo(jsonStr, declared, target string) string {
	old := `"esm"`
	idx := strings.Index(jsonStr, old)
	if idx < 0 {
		return jsonStr
	}
	rest := jsonStr[idx+len(old):]
	q := strings.Index(rest, `"`+declared+`"`)
	if q < 0 {
		return jsonStr
	}
	at := idx + len(old) + q
	return jsonStr[:at] + `"` + target + `"` + jsonStr[at+len(declared)+2:]
}
