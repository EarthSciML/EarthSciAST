package esm

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"sort"
	"strings"
)

// SchemaError represents a JSON Schema violation
type SchemaError struct {
	Path    string `json:"path"`    // RFC 6901 JSON Pointer to the offending location (as reported by the schema validator)
	Message string `json:"message"` // Human-readable description
	Keyword string `json:"keyword"` // JSON Schema keyword that failed
}

// StructuralError represents equation/unknown balance, reference integrity issues
type StructuralError struct {
	// Path is an RFC 6901 JSON Pointer to the offending component
	// ("/models/x/equations/0", "/reaction_systems/x/reactions/0/substrates/1/species"),
	// matching SchemaError.Path and the shared invalid-fixture goldens. The
	// document root is the empty string "".
	Path    string         `json:"path"`
	Code    string         `json:"code"`    // Machine-readable error code
	Message string         `json:"message"` // Human-readable description
	Details map[string]any `json:"details"` // Additional context
	// Level is "warning" for advisory findings that do NOT invalidate the
	// document (e.g. a species listed twice in a reaction), or "" / "error"
	// for hard errors. It is omitempty so hard errors keep their original wire
	// shape; only warnings carry an explicit level.
	Level string `json:"level,omitempty"`
}

// isWarning reports whether se is an advisory warning (Level "warning") rather
// than a document-invalidating error (Level "" or "error").
func (se StructuralError) isWarning() bool { return se.Level == LevelWarning }

// countStructuralErrorLevel returns how many entries are hard errors (not
// warnings) — the count that determines validity.
func countStructuralErrorLevel(errs []StructuralError) int {
	n := 0
	for _, se := range errs {
		if !se.isWarning() {
			n++
		}
	}
	return n
}

// UnitWarning represents a finding from dimensional analysis.
//
// Despite the name (kept for wire compatibility — it is the `unit_warnings`
// field of the spec's ValidationResult), a UnitWarning is not necessarily
// advisory: Code says whether it is a defect in the FILE or a limit of the
// ANALYSIS. Findings coded UnitFindingDimensionalMismatch or
// UnitFindingUnparseable are promoted to hard `unit_inconsistency` structural
// errors and invalidate the document; UnitFindingAnalysis findings do not. See
// the UnitFinding* constants in units.go for the policy.
type UnitWarning struct {
	Path     string `json:"path"`      // RFC 6901 JSON Pointer to the equation/expression (see StructuralError.Path)
	Code     string `json:"code"`      // UnitFindingDimensionalMismatch | UnitFindingUnparseable | UnitFindingAnalysis | UnitFindingDimensionlessLiteral
	Message  string `json:"message"`   // Human-readable description
	LHSUnits string `json:"lhs_units"` // Inferred units of the LHS
	RHSUnits string `json:"rhs_units"` // Inferred units of the RHS
}

// isPromotable reports whether a unit finding invalidates the document — i.e.
// whether it states a defect in the FILE (a provable dimensional mismatch, or a
// unit string that denotes no real unit) rather than a limit of the checker.
func (w UnitWarning) isPromotable() bool {
	return w.Code == UnitFindingDimensionalMismatch || w.Code == UnitFindingUnparseable
}

// ValidationResult holds the result of validation per ESM Libraries Spec Section 3.4
type ValidationResult struct {
	SchemaErrors     []SchemaError     `json:"schema_errors"`
	StructuralErrors []StructuralError `json:"structural_errors"`
	UnitWarnings     []UnitWarning     `json:"unit_warnings"`
	// Warnings are non-unit diagnostics that do not invalidate the document.
	Warnings []ValidationWarning `json:"warnings,omitempty"`
	IsValid  bool                `json:"is_valid"`
}

// ValidationWarning is an advisory validation finding that is not about
// units. It never changes IsValid.
type ValidationWarning struct {
	Code    string `json:"code"`    // Stable diagnostic code
	Path    string `json:"path"`    // RFC 6901 JSON Pointer to the finding
	Message string `json:"message"` // Human-readable description
}

// ValidationMessage represents a single validation issue in the legacy
// DetailedValidationResult surface returned by ValidateStructural.
type ValidationMessage struct {
	Level   string `json:"level"`   // "error", "warning", "info"
	Message string `json:"message"` // Human-readable description
	Path    string `json:"path"`    // JSON path to the problematic element
}

// DetailedValidationResult holds the legacy (message-oriented) validation
// results returned by ValidateStructural. New callers should prefer Validate
// (or ValidateText for unparsed JSON), which returns the code-bearing
// ValidationResult.
type DetailedValidationResult struct {
	Valid    bool                `json:"valid"`
	Messages []ValidationMessage `json:"messages,omitempty"`
}

// Validate performs semantic validation of an already-parsed ESM document and
// returns the ValidationResult of esm-libraries-spec §3.4.
//
// Canonical `validate` (API_SPEC.md §8 items 12 and 13): the input is a TYPED
// DOCUMENT in every binding, and the return is the four-field shape in every
// binding. ValidateStructural still offers the message-oriented
// DetailedValidationResult form.
//
// SchemaErrors is always EMPTY, exactly as Rust's `validate` documents: a
// *ESMFile can only exist by having come through LoadString/LoadPath/
// LoadDocument, all of which schema-validate and refuse to return a document
// that fails. Validating text that has NOT been through the schema is
// ValidateText's job.
//
// IsValid counts hard structural errors only. Warning-level findings
// (StructuralError.Level == "warning", e.g. duplicate_reaction_species) are
// advisory and do not invalidate the document.
func Validate(file *ESMFile) *ValidationResult {
	result := &ValidationResult{
		SchemaErrors:     []SchemaError{},
		StructuralErrors: []StructuralError{},
		UnitWarnings:     []UnitWarning{},
		IsValid:          true,
	}
	if file == nil {
		return result
	}

	// A definition parameter its body never names (esm-spec §9.6.1): advisory,
	// judged in an operator-library file too, so before the library return.
	result.Warnings = append(result.Warnings, operatorParamUnread(file)...)

	// A key containing `.` is unreachable by any scoped reference (esm-spec
	// §4.9.1.3), an empty key is no path segment (§4.9.1.6), and a dotted
	// independent variable could spell a flat name (§4.9.1.5) — in a library
	// document as much as in an assembly.
	result.StructuralErrors = append(result.StructuralErrors, fileNameErrors(file)...)
	// A model and a reaction system share one namespace (esm-spec §4.9.1.4).
	result.StructuralErrors = append(result.StructuralErrors,
		duplicateComponentKeyErrors(file.Models, file.ReactionSystems)...)

	// A coupling library names declared roles at every §10.10.2 occurrence
	// site and must use every declared role (esm-spec §10.9).
	if file.CouplingRoles != nil {
		result.StructuralErrors = append(result.StructuralErrors, validateCouplingRoleRefs(file)...)
		result.IsValid = countStructuralErrorLevel(result.StructuralErrors) == 0
		return result
	}
	// A LIBRARY document (expression-template library per esm-spec §9.7, or a
	// coupling-role library per §10.9) declares no components, so every
	// component-oriented structural check has nothing to say and the
	// assembly-document invariant inside ValidateStruct would reject it
	// outright. Its well-formedness was already settled by the schema's root
	// `anyOf` at load.
	if isLibraryDocument(file) {
		result.IsValid = countStructuralErrorLevel(result.StructuralErrors) == 0
		return result
	}

	structural := ValidateStructuralWithCodes(file)
	result.StructuralErrors = append(result.StructuralErrors, structural.StructuralErrors...)
	result.UnitWarnings = structural.UnitWarnings
	// An unspecified variable used directly as an equality or join key
	// (esm-spec §11.3.3 P8): advisory.
	for _, site := range unspecifiedKeys(file) {
		result.Warnings = append(result.Warnings, ValidationWarning{
			Code: CodeKeyPrecisionUnspecified, Path: site.Path, Message: site.Message,
		})
	}
	result.IsValid = countStructuralErrorLevel(result.StructuralErrors) == 0
	return result
}

// ValidateText validates an ESM document supplied as JSON TEXT: the schema
// check the document AS WRITTEN must pass, then — only if it passes — the
// semantic checks Validate runs over the parsed form.
//
// Canonical `validate_text` (API_SPEC.md §8 item 13). Text is the only input
// that can carry SCHEMA errors, so text is where the schema pass belongs.
//
// LoadOptions are forwarded to the parse. WithBasePath is the one that matters
// for text read from disk: it is what lets relative §9.7 template-library
// imports resolve. Subsystem `$ref` MOUNTS are resolved by LoadPath and not by
// LoadString, so a document carrying those wants LoadPath followed by Validate
// rather than ValidateText — the same split the conformance adapter makes.
func ValidateText(jsonStr string, opts ...LoadOption) *ValidationResult {
	schemaResult, err := validateJSONSchema(jsonStr)
	if err != nil {
		return &ValidationResult{
			IsValid:          false,
			SchemaErrors:     []SchemaError{{Path: "", Message: fmt.Sprintf("Schema validation failed: %v", err), Keyword: "error"}},
			StructuralErrors: []StructuralError{},
			UnitWarnings:     []UnitWarning{},
		}
	}
	if !schemaResult.IsValid {
		// The structural rules reported alongside a schema refusal: the
		// schema's `ComponentKey` and `independent_variable` patterns refuse a
		// dotted or empty key and a dotted independent variable too, but the
		// finding pinned for each is the structural code at the name's pointer
		// (esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6), which a pattern cannot carry.
		structural := []StructuralError{}
		var view map[string]any
		if json.Unmarshal([]byte(jsonStr), &view) == nil {
			structural = append(structural, rawNameErrors(view)...)
		}
		return &ValidationResult{
			IsValid:          false,
			SchemaErrors:     schemaResult.SchemaErrors,
			StructuralErrors: structural,
			UnitWarnings:     []UnitWarning{},
		}
	}

	file, err := LoadString(jsonStr, opts...)
	if err != nil {
		var loadErr *ExpressionTemplateError
		if errors.As(err, &loadErr) && loadErr.Code == ErrorDuplicateComponentKey {
			var view map[string]any
			if json.Unmarshal([]byte(jsonStr), &view) == nil {
				if findings := rawDuplicateComponentKeyErrors(view); len(findings) > 0 {
					return &ValidationResult{
						SchemaErrors:     []SchemaError{},
						StructuralErrors: findings,
						UnitWarnings:     []UnitWarning{},
					}
				}
			}
		}
		// Schema-clean text that still will not parse: a resolution failure
		// (an unresolved §4.7 subsystem ref, an unexpandable template import).
		// It is a defect in the document, reported in the structural channel
		// because it is not a schema violation.
		return &ValidationResult{
			IsValid:      false,
			SchemaErrors: []SchemaError{},
			StructuralErrors: []StructuralError{{
				Path:    "",
				Code:    CodeValidationFailed,
				Message: err.Error(),
				Details: map[string]any{},
			}},
			UnitWarnings: []UnitWarning{},
		}
	}

	return Validate(file)
}

// isLibraryDocument reports whether the parsed document is a LIBRARY file —
// an expression-template library (esm-spec §9.7) or a coupling-role library
// (§10.9) — rather than an assembly. Both are admitted by the schema's root
// `anyOf`, and both are legal with no models / reaction systems / data sources
// at all.
//
// It is answered from the TYPED document. That was not always possible: Go
// once dropped `operators` and `coupling_roles` at parse, so the
// only surviving evidence was the raw JSON, and the check had to be handed the
// text. ESMFile has carried both fields since template libraries were made to
// round-trip, so the text is no longer needed. A file that declares a library
// block AND components is an assembly and is validated as one.
func isLibraryDocument(file *ESMFile) bool {
	if len(file.Models) != 0 || len(file.ReactionSystems) != 0 || len(file.DataSources) != 0 {
		return false
	}
	return rawIsPresent(file.ExpressionTemplates) || len(file.CouplingRoles) != 0
}

// validateCouplingRoleRefs resolves a coupling library's role-scoped refs
// against its declared `coupling_roles` (esm-spec §10.9). An expression-template
// library has no coupling block and yields nothing.
//
// The occurrence-site walk is collectRoleSegments, shared with the import-time
// check in coupling_imports.go, so standalone validation and import expansion
// cannot disagree about which segments are role names. It wants the RAW edge
// that walk is written against, and a typed CouplingEntry round-trips to one
// through its own json tags.
func validateCouplingRoleRefs(file *ESMFile) []StructuralError {
	errors := []StructuralError{}
	if len(file.CouplingRoles) == 0 {
		return errors
	}
	used := make(map[string]bool, len(file.CouplingRoles))
	for i, entry := range file.Coupling {
		raw, err := json.Marshal(entry)
		if err != nil {
			continue
		}
		var edge map[string]any
		if err := json.Unmarshal(raw, &edge); err != nil {
			continue
		}
		unknown := []string{}
		for seg := range collectRoleSegments(edge) {
			used[seg] = true
			if _, ok := file.CouplingRoles[seg]; !ok {
				unknown = append(unknown, seg)
			}
		}
		sort.Strings(unknown)
		for _, role := range unknown {
			errors = append(errors, StructuralError{
				Path: fmt.Sprintf("/coupling/%d", i),
				Code: CodeCouplingEdgeUnknownRole,
				Message: fmt.Sprintf(
					"edge references '%s', which is not a declared role "+
						"(esm-spec §10.9: a coupling library's refs name a role in `coupling_roles`)",
					role),
				Details: map[string]any{"role": role, "expected_in": "coupling_roles"},
			})
		}
	}
	if len(errors) > 0 {
		return errors
	}
	for _, role := range sortedKeys(file.CouplingRoles) {
		if !used[role] {
			errors = append(errors, StructuralError{
				Path:    "/coupling_roles/" + escapeJSONPointerSegment(role),
				Code:    CodeCouplingRoleUnused,
				Message: fmt.Sprintf("role '%s' is declared but referenced by no edge (esm-spec §10.9)", role),
				Details: map[string]any{"role": role},
			})
		}
	}
	return errors
}

// StructuralValidationResult holds the code-bearing structural validation
// output. It is the return type of ValidateStructuralWithCodes, and the source
// of the structural and unit findings Validate reports.
type StructuralValidationResult struct {
	Valid            bool              `json:"valid"`
	StructuralErrors []StructuralError `json:"structural_errors"`
	UnitWarnings     []UnitWarning     `json:"unit_warnings"`
}

// ValidateStructural performs comprehensive structural validation of an ESM file
// and returns the legacy message-oriented DetailedValidationResult. It runs the
// same single structural traversal as ValidateStructuralWithCodes and adapts
// each emitted StructuralError to the legacy ValidationMessage wording (see
// structuralErrorToLegacyMessage). Unit/dimensional checks are NOT part of this
// legacy surface — use ValidateStructuralWithCodes or Validate for those.
func ValidateStructural(file *ESMFile) *DetailedValidationResult {
	result := &DetailedValidationResult{
		Valid:    true,
		Messages: []ValidationMessage{},
	}

	// Basic struct validation (already done in types.go)
	if err := file.ValidateStruct(); err != nil {
		result.Valid = false
		result.Messages = append(result.Messages, ValidationMessage{
			Level:   LevelError,
			Message: fmt.Sprintf("Basic validation failed: %v", err),
			Path:    "",
		})
		return result
	}

	errs := collectStructuralErrors(file)
	for _, se := range errs {
		result.Messages = append(result.Messages, structuralErrorToLegacyMessage(se))
	}

	// A hard structural error (error-level message) invalidates the document;
	// warning-level findings do not.
	result.Valid = countStructuralErrorLevel(errs) == 0
	return result
}

// ValidateStructuralWithCodes performs structural validation and returns structured errors directly
func ValidateStructuralWithCodes(file *ESMFile) *StructuralValidationResult {
	result := &StructuralValidationResult{
		StructuralErrors: []StructuralError{},
		UnitWarnings:     []UnitWarning{},
	}

	// Basic struct validation (already done in types.go)
	if err := file.ValidateStruct(); err != nil {
		result.StructuralErrors = append(result.StructuralErrors, StructuralError{
			Path:    "",
			Code:    CodeValidationFailed,
			Message: fmt.Sprintf("Basic validation failed: %v", err),
			Details: map[string]any{},
		})
		result.Valid = false
		return result
	}

	// Single structural traversal (shared with the legacy surface). Includes
	// warning-level entries (e.g. duplicate reaction species) so the coded
	// surface has parity with the legacy one; warnings do not affect Valid.
	result.StructuralErrors = append(result.StructuralErrors, collectStructuralErrors(file)...)

	// Unit/dimensional checks (code-bearing surface only). Models and systems are
	// visited in sorted order so the emitted findings — and the structural errors
	// promoted from them below — are deterministic across runs.
	scoped := newScopedUnitIndex(file)
	for _, modelName := range sortedKeys(file.Models) {
		model := file.Models[modelName]
		validateModelUnits(modelName, &model, fmt.Sprintf("/models/%s", escapeJSONPointerSegment(modelName)), scoped, result)
	}
	for _, systemName := range sortedKeys(file.ReactionSystems) {
		system := file.ReactionSystems[systemName]
		validateReactionSystemUnits(&system, fmt.Sprintf("/reaction_systems/%s", escapeJSONPointerSegment(systemName)), scoped, result)
		validateReactionRateUnits(&system, fmt.Sprintf("/reaction_systems/%s", escapeJSONPointerSegment(systemName)), scoped, result)
	}
	result.StructuralErrors = append(result.StructuralErrors, promoteUnitFindings(result.UnitWarnings)...)
	// Bare numeric literals read as dimensionless (esm-spec §4.8.6): warnings
	// only, appended after promotion so they can never become errors.
	result.UnitWarnings = append(result.UnitWarnings, dimensionlessLiteralFindings(file, scoped)...)

	// Valid is computed once from the accumulated errors so that checks
	// appending StructuralErrors need not maintain the flag themselves;
	// warning-level entries are excluded.
	result.Valid = countStructuralErrorLevel(result.StructuralErrors) == 0
	return result
}

// promoteUnitFindings turns the DEFECT-BEARING unit findings into hard
// structural errors, leaving the analysis-limited ones as warnings.
//
// This is the cross-binding policy, and it is what the shared corpus requires:
// tests/invalid/expected_errors.json pins every units_*.esm fixture as
// `is_valid: false` with a STRUCTURAL error, so a binding that files a provable
// dimensional mismatch as an advisory warning accepts files the corpus declares
// invalid. The emitted code is `unit_inconsistency` and the path is the JSON
// Pointer the finding already carries (`/models/<M>/equations/<i>`,
// `/models/<M>/variables/<v>`) — both exactly as pinned, and identical to what
// TypeScript emits.
//
// What is NOT promoted is just as deliberate: a UnitFindingAnalysis finding
// (symbolic exponent, an op with no dimensional rule, a malformed arity) reports
// what the checker could not DETERMINE, not a defect in the file, and must never
// invalidate a document.
func promoteUnitFindings(findings []UnitWarning) []StructuralError {
	var errs []StructuralError
	for _, w := range findings {
		if !w.isPromotable() {
			continue
		}
		// The two defect kinds carry DIFFERENT codes: a unit string that denotes
		// no real unit is `unit_parse_error`; a provable mismatch between two
		// units that DO resolve is `unit_inconsistency`. Both are hard errors.
		code := ErrorUnitInconsistency
		if w.Code == UnitFindingUnparseable {
			code = ErrorUnitParseError
		}
		errs = append(errs, StructuralError{
			Path:    w.Path,
			Code:    code,
			Message: w.Message,
			Details: map[string]any{
				"finding":   w.Code,
				"lhs_units": w.LHSUnits,
				"rhs_units": w.RHSUnits,
			},
		})
	}
	return errs
}

// structuralErrorToLegacyMessage adapts a code-bearing StructuralError to the
// legacy ValidationMessage rendering used by Validate/ValidateStructural. The
// legacy wording is conformance-pinned by the Go test suite, so this table is
// the single point that reproduces it:
//
//   - reference checks emitted "Unknown …" where the code-bearing track emits
//     "Undefined …"; the first such word is rewritten;
//   - unknown_expression_type (which the pre-unification legacy track logged as
//     a warning) is emitted at level "error" in both tracks;
//   - a warning-level StructuralError (Level "warning", e.g. duplicate reaction
//     species) is rendered as a "warning" message; every other error maps to
//     level "error".
//
// All other wording is identical between the two tracks and passes through.
func structuralErrorToLegacyMessage(se StructuralError) ValidationMessage {
	msg := se.Message
	switch se.Code {
	case ErrorUndefinedVariable, ErrorUndefinedSpecies, ErrorUndefinedSystem, ErrorEventVarUndeclared:
		msg = strings.Replace(msg, "Undefined", "Unknown", 1)
	}
	level := LevelError
	if se.isWarning() {
		level = LevelWarning
	}
	return ValidationMessage{Level: level, Message: msg, Path: se.Path}
}

// structuralScan performs the single structural traversal that backs both
// validation surfaces. It accumulates code-bearing StructuralErrors, some of
// which are warning-level (Level "warning", e.g. duplicate substrate/product)
// and advisory only.
type structuralScan struct {
	file  *ESMFile
	indep string
	// coupled holds every system named by a coupling entry. A coupled system's
	// equations legitimately reference names it does not declare — the state of
	// the system it is composed with, or the variable a `variable_map` wires in —
	// so equation balance and reference integrity are relaxed for it (mirrors
	// TS validate/orchestrator.ts `coupledSystems`).
	coupled map[string]bool
	// coords holds the implicitly-declared spatial coordinate names (see
	// coordinateNames).
	coords map[string]bool
	// undefCode overrides the code emitted for an undeclared BARE name during a
	// scoped sub-walk. Reaction rate expressions use it to report
	// `undefined_parameter` (the code the shared corpus pins for an undeclared
	// name in a `rate`) instead of the generic `undefined_variable`. Empty means
	// `undefined_variable`.
	undefCode string
	// eqIndex is the index of the equation whose expression tree is currently
	// being walked, recorded in the `equation_index` detail of the findings that
	// carry one (invalid_broadcast_fn). It is 0 outside an equation walk.
	eqIndex int
	// scopedNames resolves names read inside a component to full scoped names
	// (see scopedNameIndex); built on first use.
	scopedNames       *scopedNameIndex
	documentScope     *referenceScope
	callbackNames     map[string]map[string]bool
	parameterSuffixes map[string]bool
	errors            []StructuralError
}

// undefinedNameCode is the code for an undeclared bare name in the current
// context: `undefined_parameter` inside a reaction rate, `undefined_variable`
// everywhere else.
func (s *structuralScan) undefinedNameCode() string {
	if s.undefCode != "" {
		return s.undefCode
	}
	return ErrorUndefinedVariable
}

// withUndefinedCode runs fn with the undeclared-name code overridden, restoring
// it afterwards.
func (s *structuralScan) withUndefinedCode(code string, fn func()) {
	prev := s.undefCode
	s.undefCode = code
	defer func() { s.undefCode = prev }()
	fn()
}

// withEqIndex runs fn with the current equation index set, restoring it
// afterwards so a later non-equation walk never inherits a stale value.
func (s *structuralScan) withEqIndex(i int, fn func()) {
	prev := s.eqIndex
	s.eqIndex = i
	defer func() { s.eqIndex = prev }()
	fn()
}

func (s *structuralScan) addErr(se StructuralError) { s.errors = append(s.errors, se) }

// addWarning records an advisory, non-invalidating finding as a warning-level
// StructuralError so both validation surfaces surface it uniformly.
func (s *structuralScan) addWarning(code, path, message string, details map[string]any) {
	if details == nil {
		details = map[string]any{}
	}
	s.errors = append(s.errors, StructuralError{
		Path:    path,
		Code:    code,
		Message: message,
		Details: details,
		Level:   LevelWarning,
	})
}

// newStructuralScan starts a structural scan of file.
func newStructuralScan(file *ESMFile) *structuralScan {
	return &structuralScan{
		file:    file,
		indep:   fileIndepVar(file),
		coupled: coupledSystemNames(file),
		coords:  coordinateNames(file),
	}
}

// collectStructuralErrors runs the unified structural traversal and returns the
// code-bearing errors (including any warning-level entries).
func collectStructuralErrors(file *ESMFile) []StructuralError {
	s := newStructuralScan(file)

	for modelName, model := range file.Models {
		model := model
		s.validateModel(modelName, &model)
	}
	for systemName, system := range file.ReactionSystems {
		system := system
		s.validateReactionSystem(systemName, &system, "/reaction_systems/"+escapeJSONPointerSegment(systemName))
	}
	s.validateCouplingReferences()
	s.validateImportedCouplingEdges()
	s.validateSubsystemRefs()
	s.validateConflictingDerivatives()
	s.validateCircularReferences()
	// esm-spec §6.3.2: bounds on every model and inline-subsystem variable.
	s.validateVariableBounds(false)
	s.validateDataSourceReferences()
	// esm-spec §8.5.1 rule 1: a record axis has size 2.
	s.validateRecordAxes()
	// esm-spec §8.5.1: record shapes and the deprecated `records_per_sample`,
	// for every model and reaction system at any depth.
	s.validateRecordsPerSample()
	s.validateInlineTests()
	// esm-spec §4.7: an expression-node `id` is unique per document.
	s.validateDuplicateNodeIDs()

	return s.errors
}

// validateConflictingDerivatives reports `conflicting_derivative`
// (esm-libraries-spec §4.7.5), the check Flatten makes. It spans two top-level
// blocks, so it is reported at the document root. A document with a
// `coupling_import` is left to Flatten: the library may supply the exempting
// `operator_compose`.
func (s *structuralScan) validateConflictingDerivatives() {
	if hasCouplingImport(s.file.Coupling) {
		return
	}
	for _, name := range conflictingDerivativeSpecies(s.file, s.file.Coupling) {
		s.addErr(StructuralError{
			Path:    "",
			Code:    ErrorConflictingDerivative,
			Message: fmt.Sprintf("Species '%s' has both an explicit derivative equation and a reaction contribution", name),
			Details: map[string]any{},
		})
	}
}

// validateDuplicateNodeIDs reports `duplicate_node_id` at EVERY expression node
// whose `id` another node in the document also carries (esm-spec §4.7), so no
// traversal order decides which occurrence is the duplicate. It reads the same
// id-bearing nodes the reference graph resolves `from_faq` against
// (walkDocumentNodeIDs), over the models' JSON form.
func (s *structuralScan) validateDuplicateNodeIDs() {
	raw, err := json.Marshal(map[string]any{"models": s.file.Models})
	if err != nil {
		return
	}
	document, err := decodeJSONView(raw)
	if err != nil {
		return
	}
	sites := map[string][]string{}
	var ids []string
	walkDocumentNodeIDs(document, func(nodeID, modelName, path string, _ map[string]any) bool {
		if _, seen := sites[nodeID]; !seen {
			ids = append(ids, nodeID)
		}
		sites[nodeID] = append(sites[nodeID], "/models/"+escapeJSONPointerSegment(modelName)+"/"+path)
		return true
	})
	for _, id := range ids {
		if len(sites[id]) < 2 {
			continue
		}
		for _, pointer := range sites[id] {
			s.addErr(StructuralError{
				Path:    pointer,
				Code:    ErrorDuplicateNodeID,
				Message: fmt.Sprintf("Expression-node id '%s' is not unique in the document (esm-spec §4.7)", id),
				Details: map[string]any{"id": id},
			})
		}
	}
}

// validateEquationRefs checks reference integrity of BOTH sides of an equation.
//
// A `faq` binds its loop symbols inside itself only (esm-spec §4.3.1). Two rules
// cross the equals sign: the symbols the left-hand side's target binds are in
// scope on the right (lhsTargetSymbols), and a bare-index definition
// `index(V, k) ~ faq{k}(…)` takes its subscripts from the right-hand side's
// `output_idx` (rhsOutputIdx, esm-spec §6.3.1).
func (s *structuralScan) validateEquationRefs(eq Equation, allVars referenceScope, eqPath, currentSystem string) {
	s.validateExpressionVariables(eq.LHS, allVars.with(rhsOutputIdx(eq.LHS, eq.RHS)), eqPath+"/lhs", currentSystem)
	s.validateExpressionVariables(eq.RHS, allVars.with(lhsTargetSymbols(eq.LHS)), eqPath+"/rhs", currentSystem)
	// A declared `const` unit string that does not resolve is a defect at the
	// containing expression field (esm-spec §4.8.5 item 2).
	for _, side := range []struct {
		field string
		expr  Expression
	}{{"lhs", eq.LHS}, {"rhs", eq.RHS}} {
		for _, units := range unresolvableConstUnits(side.expr) {
			s.addErr(StructuralError{
				Path:    eqPath + "/" + side.field,
				Code:    ErrorUnitParseError,
				Message: fmt.Sprintf("Unit string '%s' is not a recognised unit", units),
				Details: map[string]any{"units": units},
			})
		}
	}
}

// unresolvableConstUnits returns every declared `const` unit string in expr that
// does not resolve against the registry (esm-spec §4.8.5 item 2). The expression
// is walked through its JSON form, which carries `units` via the struct tag.
func unresolvableConstUnits(expr Expression) []string {
	raw, err := json.Marshal(expr)
	if err != nil {
		return nil
	}
	var tree any
	if err := json.Unmarshal(raw, &tree); err != nil {
		return nil
	}
	var out []string
	_ = walkJSONTree(tree, "", func(_ string, obj map[string]any) error {
		units, ok := obj["units"].(string)
		if obj["op"] == "const" && ok {
			if _, perr := ParseUnit(units); perr != nil {
				out = append(out, units)
			}
		}
		return nil
	})
	return out
}

// validateGuesses checks reference integrity of a model's `guesses` block: the
// initial-guess seeds for a nonlinear solve, keyed by variable name.
//
// BOTH halves are reference sites. The KEY names the variable being seeded — a
// guess for a variable that does not exist is dangling — and the VALUE, though
// usually a numeric literal, may be an Expression naming other variables. Neither
// was reached before: reference integrity only ever entered through `equations`.
func (s *structuralScan) validateGuesses(guesses map[string]any, allVars referenceScope, basePath, modelName string) {
	for _, varName := range sortedKeys(guesses) {
		guessPath := fmt.Sprintf("%s/guesses/%s", basePath, varName)
		if !allVars.has(varName) {
			s.addErr(StructuralError{
				Path:    guessPath,
				Code:    s.undefinedNameCode(),
				Message: fmt.Sprintf("Guess for undefined variable '%s'", s.qualifiedName(modelName, varName)),
				Details: map[string]any{
					"variable":       varName,
					"current_system": modelName,
				},
			})
		}
		// A numeric seed is the common case and lands on the numeric-literal arm of
		// validateExpressionVariables; an Expression seed is descended normally.
		s.validateExpressionVariables(guesses[varName], allVars, guessPath, modelName)
	}
}

// validateTestRefs checks reference integrity of a component's inline tests
// (esm-spec §6.6). The reference site is an assertion's `reference`: the
// analytic/precomputed solution an error-norm reduction compares against
// (§6.6.5), which may be an inline Expression naming the component's variables.
//
// A `reference` may instead be a `from_file` shape — an object carrying no `op`,
// on which the descent bottoms out — so only genuine expressions are checked.
func (s *structuralScan) validateTestRefs(tests []Test, allVars referenceScope, basePath, componentName string) {
	for i, test := range tests {
		for j, assertion := range test.Assertions {
			if assertion.Expression != nil {
				s.validateExpressionVariables(assertion.Expression, allVars,
					fmt.Sprintf("%s/tests/%d/assertions/%d/expression", basePath, i, j), componentName)
			}
			if assertion.Reference == nil {
				continue
			}
			if s.parameterSuffixes == nil {
				s.parameterSuffixes = map[string]bool{}
				for _, suffix := range declaredParameterSuffixes(s.file) {
					s.parameterSuffixes[suffix] = true
				}
			}
			s.validateExpressionVariables(assertion.Reference, allVars.with(s.parameterSuffixes),
				fmt.Sprintf("%s/tests/%d/assertions/%d/reference", basePath, i, j), componentName)
		}
	}
}

// declaredParameterSuffixes is the set of suffixes carried by exactly one
// declared scalar parameter in the document, including parameters of inline mounts.
func declaredParameterSuffixes(file *ESMFile) []string {
	if file == nil {
		return nil
	}
	replaced := map[string]bool{}
	for _, entry := range file.Coupling {
		if mapping, ok := entry.(VariableMapCoupling); ok {
			switch strings.ToLower(mapping.TransformKind()) {
			case "", "param_to_var", "conversion_factor":
				replaced[mapping.To] = true
			}
		}
	}
	counts := map[string]int{}
	add := func(name string) {
		if replaced[name] {
			return
		}
		for {
			_, tail, ok := strings.Cut(name, ".")
			if !ok {
				break
			}
			counts[tail]++
			name = tail
		}
	}
	var walk func(string, map[string]any)
	walk = func(prefix string, subsystems map[string]any) {
		for name, raw := range subsystems {
			component, ok := raw.(map[string]any)
			if !ok {
				continue
			}
			path := prefix + "." + name
			if variables, ok := component["variables"].(map[string]any); ok {
				for variable, raw := range variables {
					decl, _ := raw.(map[string]any)
					shape, _ := decl["shape"].([]any)
					if decl["type"] == "parameter" && len(shape) == 0 {
						add(path + "." + variable)
					}
				}
			}
			if parameters, ok := component["parameters"].(map[string]any); ok {
				for parameter, raw := range parameters {
					decl, _ := raw.(map[string]any)
					shape, _ := decl["shape"].([]any)
					if len(shape) == 0 {
						add(path + "." + parameter)
					}
				}
			}
			children, _ := component["subsystems"].(map[string]any)
			walk(path, children)
		}
	}
	for name, model := range file.Models {
		for variable, decl := range model.Variables {
			if decl.Type == "parameter" && len(decl.Dims()) == 0 {
				add(name + "." + variable)
			}
		}
		walk(name, model.Subsystems)
	}
	for name, system := range file.ReactionSystems {
		for parameter, decl := range system.Parameters {
			if len(decl.Dims()) == 0 {
				add(name + "." + parameter)
			}
		}
		walk(name, system.Subsystems)
	}
	suffixes := []string{}
	for suffix, count := range counts {
		if count == 1 {
			suffixes = append(suffixes, suffix)
		}
	}
	return suffixes
}

// documentWideScope returns every declared name in the document: the variables of
// every model and the species + parameters of every reaction system, plus the
// index sets, the independent variable and the coordinate names.
//
// It is also the scope a COUPLED model's references resolve against (see
// validateModel).
func (s *structuralScan) documentWideScope() referenceScope {
	if s.documentScope != nil {
		return *s.documentScope
	}
	scope := map[string]bool{operatorPlaceholderVar: true}
	if s.file != nil {
		for _, model := range s.file.Models {
			for name := range model.Variables {
				scope[name] = true
			}
		}
		for _, system := range s.file.ReactionSystems {
			for name := range system.Species {
				scope[name] = true
			}
			for name := range system.Parameters {
				scope[name] = true
			}
		}
	}
	s.creditIndexSetNames(scope)
	s.creditIndependentVariable(scope)
	s.creditCoordinateNames(scope)
	if s.file != nil {
		for name := range s.file.Models {
			s.creditCallbackVariables(scope, name)
		}
		for name := range s.file.ReactionSystems {
			s.creditCallbackVariables(scope, name)
		}
	}
	s.documentScope = &referenceScope{names: scope}
	return *s.documentScope
}

// couplingScope returns the scope a COUPLING expression is checked against: the
// independent variable alone. Loop symbols the expression binds are added by
// validateExpressionVariables as it descends.
//
// Per esm-spec §10.3 and §10.4 a coupling names its operands with FULLY
// QUALIFIED scoped references (`Src.F`, `Meteorology.Temperature.surface_temp`);
// it sits above the components and owns no bare namespace of its own, so a bare
// coordinate or index-set name is `undefined_variable` here exactly as flatten's
// checkCouplingExpressionNames refuses it. Leaving the variable namespace empty
// is also what makes a dangling `TestModel.undefined_xyz` surface as an
// `unresolved_scoped_ref` (validateExpressionVariables routes any dotted name
// through resolveScopedReference).
func (s *structuralScan) couplingScope() referenceScope {
	return referenceScope{names: map[string]bool{s.indep: true}}
}

// coupledSystemNames returns every system a coupling entry names — as a
// `systems` member (including the root of a dotted subsystem path) or as the
// system half of a `from`/`to` scoped reference.
//
// A COUPLED system does not own all the names its equations mention: an
// operator-style model spells its operand as the §6.4 placeholder `_var`, and it
// legitimately references the state of the systems it is composed with by bare
// name. Reference integrity therefore checks such a model against the
// DOCUMENT-WIDE declared names plus `_var` (see validateModel), not its own
// variables — a cross-system reference resolves, while a name declared nowhere is
// still caught. Only equation-unknown BALANCE is skipped for these systems: their
// `equations` may drive a state that lives in the system they are composed with,
// so a local count is meaningless. Mirrors TS validate/orchestrator.ts.
func coupledSystemNames(file *ESMFile) map[string]bool {
	coupled := map[string]bool{}
	add := func(name string) {
		if name == "" {
			return
		}
		coupled[name] = true
		// A dotted endpoint ("Atmosphere.Chemistry.O3") couples the ROOT system
		// too — that is the model whose checks must relax.
		if root, _, found := strings.Cut(name, "."); found {
			coupled[root] = true
		}
	}
	for _, coupling := range file.Coupling {
		switch c := coupling.(type) {
		case OperatorComposeCoupling:
			for _, name := range c.Systems {
				add(name)
			}
		case CouplingCouple:
			for _, name := range c.Systems {
				add(name)
			}
		case VariableMapCoupling:
			add(c.From)
			add(c.To)
		}
	}
	return coupled
}

// conventionalCoordinateNames are the spatial coordinate names every document
// may reference without declaring them.
//
// v0.8.0 removed `Domain.spatial`, so a coordinate has NO declaration site in
// the schema: it is named directly in an expression (`ic(u) ~ 0.5*(1 +
// tanh((x - 0.3)/0.15))`, tests/valid/initial_conditions/
// expression_ignition_front_1d.esm), as the `wrt` of a spatial `D` and as the
// `dim` of a node that carries one. It is a coordinate of the domain, not an entry of any
// `variables` block — reporting it as an undefined variable rejects a valid
// file.
var conventionalCoordinateNames = []string{"x", "y", "z", "lon", "lat", "lev"}

// coordinateNames returns the implicitly-declared coordinate namespace: the
// conventional axis names plus every axis the document itself names — the `dim`
// of a spatial operator and the `wrt` of a SPATIAL derivative (a `wrt` naming
// the independent variable is time, credited separately).
func coordinateNames(file *ESMFile) map[string]bool {
	coords := map[string]bool{}
	if file != nil {
		coords = nodeAxisNames(file)
	}
	for _, name := range conventionalCoordinateNames {
		coords[name] = true
	}
	return coords
}

// documentCoordinateNames returns the coordinate names in scope in every
// equation of the document (esm-spec §4.9.1): (i) each key of `index_sets` and
// (ii) each axis a node names.
func documentCoordinateNames(file *ESMFile) map[string]bool {
	coords := nodeAxisNames(file)
	for name := range file.IndexSets {
		coords[name] = true
	}
	return coords
}

// nodeAxisNames returns every axis an expression node of the document names:
// its `dim`, or a `wrt` other than the independent variable.
func nodeAxisNames(file *ESMFile) map[string]bool {
	coords := map[string]bool{}
	indep := fileIndepVar(file)
	var walk func(Expression)
	walk = func(e Expression) {
		node, ok := asExprNode(e)
		if !ok {
			return
		}
		if node.Dim != nil && *node.Dim != "" {
			coords[*node.Dim] = true
		}
		if node.Wrt != nil && *node.Wrt != "" && *node.Wrt != indep {
			coords[*node.Wrt] = true
		}
		_, _ = mapExprChildren(node, func(child Expression) (Expression, error) {
			walk(child)
			return child, nil
		})
	}
	for _, model := range file.Models {
		for _, eq := range model.Equations {
			walk(eq.LHS)
			walk(eq.RHS)
		}
		for name := range model.Variables {
			v := model.Variables[name]
			for _, site := range VariableExprSites(&v) {
				walk(site.Expr)
			}
		}
	}
	return coords
}

// validateModel checks model-specific structural rules.
func (s *structuralScan) validateModel(modelName string, model *Model) {
	basePath := fmt.Sprintf("/models/%s", escapeJSONPointerSegment(modelName))

	isCoupled := s.coupled[modelName]
	allVars := s.validateModelReferences(modelName, model, basePath)

	// esm-spec §8.5: a `data` update's `source` MUST name a declared
	// `data_sources` entry. This is the only way left to misname a source — a
	// source is not a coupling endpoint any more — so it is the whole of
	// `data_source_undefined`.
	s.validateUpdateSources(modelName, model, basePath)

	// `guesses` seed a nonlinear solve; they name variables the equations did
	// not reach.
	s.validateGuesses(model.Guesses, allVars, basePath, modelName)

	// An inline test's assertion `reference` (§6.6.5) is an expression over the
	// model's own variables.
	s.validateTestRefs(model.Tests, allVars, basePath, modelName)

	// esm-spec §6.3.1: what an equation's left-hand side may name.
	s.validateLHSRules(modelName, modelName, lhsScopeOfModel(model), basePath)

	// Equation-unknown balance (esm-spec §4.9.4), over the model and its inline
	// subsystems. Skipped for a model a coupling entry names: its unknowns may
	// be driven by equations another system contributes, so it is counted at
	// flatten, after composition.
	if !isCoupled {
		s.validateEquationUnknownBalance(modelName, model, basePath)
	}
	// esm 2.5.0 (esm-spec §11.4.3): document-level over-determination of the
	// initialization system.
	s.validateInitializationOverdetermination(model, basePath)

	// `missing_observed_expr` is RETIRED. The variable `expression` field it
	// named no longer exists: an observed unknown is defined by an equation, so
	// an observed with nothing defining it is an UNBALANCED SYSTEM
	// (`equation_count_mismatch`, esm-spec §4.9.4), not a malformed declaration.
	// tests/invalid/unknown_without_equation*.esm pins that in isolation.

	// A model's declared `system_kind`, when present, must agree with the
	// §6.3.1 derivation.
	s.validateSystemKind(modelName, model, basePath)

	// esm-spec §4.9.1.1. A `variables` key spelled with a globally-scoped name
	// is unreachable — creditIndependentVariable above puts the independent
	// variable into scope by NAME, ahead of the declaration map, so every reader
	// gets the clock instead of the declared quantity (issue #200).
	validateReservedDeclarationNames(s, model.Variables,
		basePath+"/variables", fmt.Sprintf("Model '%s'", modelName), "variable")
	// A subsystem is a model, so its `variables` map is a declaration map too —
	// and a MOUNTED subsystem is exactly the shape issue #200 was reported in.
	// Subsystems are held untyped, so the walk is over raw JSON.
	validateReservedSubsystemNames(s, model.Subsystems, basePath+"/subsystems")
	// esm-spec §6.3: inline array data is a shaped variable's value, so on a
	// variable with no `shape` it has nothing to fill, and on one with a shape
	// it must match it.
	validateArrayDefaults(s, model, basePath, modelName)

	for i, event := range model.DiscreteEvents {
		event := event
		eventPath := fmt.Sprintf("%s/discrete_events/%d", basePath, i)
		s.validateDiscreteEvent(&event, allVars, eventPath, model, modelName)
	}
	for i, event := range model.ContinuousEvents {
		event := event
		s.validateContinuousEvent(&event, allVars,
			fmt.Sprintf("%s/continuous_events/%d", basePath, i), model, modelName)
	}

	// F-6 static aggregate checks: join-key type, undeclared index set, and
	// relational-node-in-continuous. These are decidable from this single
	// document (they inspect the aggregate nodes against the model's own state
	// variables and the document `index_sets` registry) and run regardless of
	// whether the model is coupled. See validate_static_checks.go.
	s.validateModelStaticAggregateChecks(modelName, model, basePath)

	// esm-spec §4.3.4 "Broadcast compatibility": the operands of a bare
	// array-level expression align by index-set NAME, and one carrying a set the
	// result does not have is `array_shape_mismatch`. Both shapes are declared,
	// so the finding is static. See validate_array_shapes.go.
	s.validateArrayBroadcastShapes(modelName, model, basePath)

	// esm-spec §6.3 `shape`: a whole-variable equation's right-hand side covers
	// the declared shape. See shape_cover.go.
	s.validateDeclaredShapeCover(modelName, model, basePath)

	// esm-spec §4.3.1.1 "Causal self-reference (recurrence) along one axis": an
	// equation defining an array-shaped unknown may read that same array at a
	// strictly earlier position along one axis, and a self-read that is NOT well
	// founded is `recurrence_not_wellfounded` / `recurrence_unsupported_form`.
	// CONFORMANCE_SPEC §5.19.5 gives the two non-executing bindings the same
	// rejection duty as the three executing ones, so this static check is the
	// whole of the construct in Go. See validate_recurrence.go.
	s.validateRecurrences(modelName, model, basePath)

	// esm-spec §4.9.6 "An observed dependency cycle": the model's observed
	// definitions induce a dependency graph over the observed names, and a cycle
	// in it means no evaluation order satisfies every definition. Decidable from
	// the equations alone, so it is a hard structural error here rather than
	// something a build stumbles over and misattributes to an innocent name
	// (issue #181). Runs AFTER validateRecurrences, whose §4.3.1.1 candidates own
	// their self-edge. See validate_observed_cycle.go.
	s.validateObservedCycles(modelName, model, basePath)
}

// validateModelReferences checks reference integrity at every reference
// site of a top-level model and its inline subsystems, except the bounds
// (validateVariableBounds) and the event, guess and test sites validateModel
// walks with the scope returned: each equation and each variable `update`
// expression is read in the component that carries it (esm-spec §4.6). Flatten
// runs the same walk (unresolvedReferenceError), so the two refuse the same
// names.
func (s *structuralScan) validateModelReferences(modelName string, model *Model, basePath string) referenceScope {
	isCoupled := s.coupled[modelName]

	// A COUPLED model — operator-composed or a coupling target — resolves its
	// references against the DOCUMENT-WIDE declared names plus the §6.4 `_var`
	// placeholder: `operator_compose`/`couple` merge the participating systems'
	// scopes, so a cross-system bare reference is legitimate, while a name declared
	// NOWHERE in the document is still an `undefined_variable` (F-1). Only
	// equation-unknown balance stays gated (below) — a coupled model's unknowns
	// may be driven by equations another system contributes. Mirrors Python
	// `global_symbols` and TS `documentDeclaredNames`.
	var allVars referenceScope
	if isCoupled {
		allVars = s.documentWideScope()
	} else {
		local := make(map[string]bool, len(model.Variables))
		for name := range model.Variables {
			local[name] = true
		}
		s.creditIndexSetNames(local)
		s.creditIndependentVariable(local)
		s.creditCoordinateNames(local)
		s.creditCallbackVariables(local, modelName)
		allVars = referenceScope{names: local}
	}

	// Reference integrity runs for EVERY model (F-1).
	for i, eq := range model.Equations {
		s.withEqIndex(i, func() {
			s.validateEquationRefs(eq, allVars, fmt.Sprintf("%s/equations/%d", basePath, i), modelName)
		})
	}

	// An inline subsystem's equations are read in the subsystem's own scope
	// (esm-spec §4.6), at every depth. A coupled model's subsystems share its
	// merged-scope leniency and are not walked here.
	if !isCoupled {
		s.validateSubsystemEquationRefs(modelName, basePath, model.Subsystems)
	}

	// A PARAMETER's `update` carries Expression positions of its own — the
	// trigger `when`, the new-value `expression`, and a data binding's
	// `unit_conversion` — and each is a reference site like any other (esm-spec
	// §4.9.5). An observed unknown's defining expression is no longer here at
	// all: it is an ordinary equation, already checked above.
	//
	// Every one of them, `unit_conversion` included, is read in the scope of
	// the component declaring the variable, by the same first-segment rule as
	// its equations (esm-spec §4.6, Q-150): a name of another component is
	// reached by a dotted reference, never bare.
	s.validateVariableUpdateRefs(model, allVars, basePath, modelName)

	return allVars
}

// validateVariableUpdateRefs checks the references in every variable
// `update` expression of model, the component whose scoped name is system,
// against scope.
func (s *structuralScan) validateVariableUpdateRefs(model *Model, scope referenceScope, basePath, system string) {
	for _, varName := range sortedKeys(model.Variables) {
		variable := model.Variables[varName]
		for _, site := range VariableExprSites(&variable) {
			s.validateExpressionVariables(site.Expr, scope,
				fmt.Sprintf("%s/variables/%s%s", basePath, escapeJSONPointerSegment(varName), site.Path), system)
		}
	}
}

// validateExpressionVariables checks that every variable referenced in an
// expression tree is declared (or resolves as a scoped reference).
func (s *structuralScan) validateExpressionVariables(expr Expression, allVars referenceScope, path, currentSystem string) {
	switch e := expr.(type) {
	case string:
		if allVars.has(e) {
			return
		}
		if s.file != nil && strings.Contains(e, ".") {
			if !s.scopedReferenceResolves(e, currentSystem) {
				message := fmt.Sprintf("Unresolved scoped reference '%s'", e)
				if head, rest, _ := strings.Cut(e, "."); s.localSubsystemHead(currentSystem, head) {
					// esm-spec §4.6: read below the component only, no fallback.
					message = fmt.Sprintf("Scoped reference '%s' cannot be resolved: '%s' is a subsystem of '%s', "+
						"which declares no '%s'", e, head, currentSystem, rest)
				}
				s.addErr(StructuralError{
					Path:    path,
					Code:    ErrorUnresolvedScopedRef,
					Message: message,
					Details: map[string]any{
						"variable":       e,
						"current_system": currentSystem,
					},
				})
			}
			return
		}
		s.addErr(StructuralError{
			Path:    path,
			Code:    s.undefinedNameCode(),
			Message: fmt.Sprintf("Undefined variable '%s'", s.qualifiedName(currentSystem, e)),
			Details: map[string]any{
				"variable":       e,
				"current_system": currentSystem,
			},
		})
	case ExprNode:
		s.validateExprNodeChildren(e, allVars, path, currentSystem)
	case *ExprNode:
		if e != nil {
			s.validateExprNodeChildren(*e, allVars, path, currentSystem)
		}
	case map[string]any:
		// A raw (un-normalized) operator node reached through a non-`args`
		// sidecar child (expr/filter/key/lower/upper/values/axes/bindings):
		// UnmarshalExpression normalizes only `args`, so those fields keep their
		// decoded-JSON shape and an operator node inside them arrives as a map.
		// Normalize it and descend; a non-operator object carries no references.
		if node, ok := rawExprNode(e); ok {
			s.validateExprNodeChildren(node, allVars, path, currentSystem)
		}
	case []any:
		// A raw nested array reached through a sidecar child; check each element.
		// The error path stays at the containing expression FIELD (path is not
		// deepened) — a reference-integrity finding is reported at the field the
		// bad name lives in (`/models/M/equations/0/rhs`), never at the leaf
		// position inside the tree (§7.1.2; the shared corpus and TypeScript pin
		// the field, and anyPathMatches likewise credits it).
		for _, el := range e {
			s.validateExpressionVariables(el, allVars, path, currentSystem)
		}
	case float64, float32, int, int32, int64, json.Number:
		// Numeric literals are always valid. float64/int64 are the shapes the
		// JSON unmarshaler emits for normalized `args`; json.Number appears in
		// raw sidecar children, which retain their decoded-JSON shape.
	case bool, nil:
		// Boolean / null literal leaves, reachable only through raw sidecar
		// children (e.g. a filter-predicate literal) — never a reference.
	default:
		s.addErr(StructuralError{
			Path:    path,
			Code:    CodeUnknownExpressionType,
			Message: fmt.Sprintf("Unknown expression type: %T", e),
			Details: map[string]any{"type": fmt.Sprintf("%T", e)},
		})
	}
}

// validateSubsystemEquationRefs checks reference integrity in the equations
// and variable `update` expressions of every inline model subsystem below the
// component prefix, at every depth: a bare name must be one the subsystem
// declares, and a dotted name must resolve by the first-segment rule read from
// the subsystem (esm-spec §4.6, Q-150).
// A reaction-system or unresolved `{"ref": …}` subsystem is not walked.
func (s *structuralScan) validateSubsystemEquationRefs(prefix, basePath string, subsystems map[string]any) {
	for _, name := range sortedKeys(subsystems) {
		raw := subsystems[name]
		var sub Model
		switch child := raw.(type) {
		case Model:
			sub = child
		case *Model:
			if child == nil {
				continue
			}
			sub = *child
		case ReactionSystem, *ReactionSystem:
			continue
		default:
			object := subsystemObject(raw)
			if object == nil || isReactionSystemMap(object) || object["ref"] != nil {
				continue
			}
			var ok bool
			sub, ok = decodeSubsystemAs[Model](raw)
			if !ok {
				continue
			}
		}
		subPrefix, subPath := prefix+"."+name, basePath+"/subsystems/"+escapeJSONPointerSegment(name)
		scope := make(map[string]bool, len(sub.Variables))
		for v := range sub.Variables {
			scope[v] = true
		}
		s.creditIndexSetNames(scope)
		s.creditIndependentVariable(scope)
		s.creditCoordinateNames(scope)
		for i, eq := range sub.Equations {
			s.withEqIndex(i, func() {
				s.validateEquationRefs(eq, referenceScope{names: scope}, fmt.Sprintf("%s/equations/%d", subPath, i), subPrefix)
			})
		}
		s.validateVariableUpdateRefs(&sub, referenceScope{names: scope}, subPath, subPrefix)
		s.validateSubsystemEquationRefs(subPrefix, subPath, sub.Subsystems)
	}
}

// scopedReferenceResolves reports whether the dotted reference ref, written
// in the component whose scoped name is currentSystem, resolves by the
// first-segment rule of esm-spec §4.6. It reads the scoped-name index, built
// once per scan, so a reference into a subsystem costs no re-decode of it.
func (s *structuralScan) scopedReferenceResolves(ref, currentSystem string) bool {
	ix := s.scopedNameIndex()
	return ix.declared[ix.resolve(currentSystem, ref)]
}

// localSubsystemHead reports whether head is a subsystem key of the component
// whose scoped name is currentSystem, at any depth.
func (s *structuralScan) localSubsystemHead(currentSystem, head string) bool {
	return s.scopedNameIndex().subsystems[currentSystem+"."+head]
}

// creditIndexSetNames marks every document-scoped `index_sets` registry name as
// in-scope in allVars. Index-set names are a legitimate non-variable identifier
// namespace a `faq` may reference (RFC semiring-faq-unified-ir §5.2); the
// full-child descent in validateExprNodeChildren would otherwise flag them as
// undefined. No-op when no file/registry is attached.
func (s *structuralScan) creditIndexSetNames(allVars map[string]bool) {
	if s.file == nil {
		return
	}
	for name := range s.file.IndexSets {
		allVars[name] = true
	}
}

// creditCallbackVariables marks every name a CALLBACK coupling injects into
// `system` as in-scope.
//
// `coupling[i].config.callback_variables[j].name` is a genuine DECLARATION SITE
// (esm-spec §4.9.5, conformance row (k)): a callback injects the named forcing
// into its `target_system`, which then references it from ordinary equations —
// `external_temperature_forcing` in tests/coupling/callback_examples.esm is
// declared nowhere else. A reference check that knows only about
// `models[M].variables` reports every such forcing as an undefined variable and
// rejects a valid document.
//
// Config is an untyped `map[string]any` (types.go), so the shape is read
// defensively: a callback whose config omits `target_system`, or whose
// `callback_variables` are malformed, simply credits nothing.
func (s *structuralScan) creditCallbackVariables(allVars map[string]bool, system string) {
	if s.callbackNames == nil {
		s.indexCallbackVariables()
	}
	for name := range s.callbackNames[system] {
		allVars[name] = true
	}
}

func (s *structuralScan) indexCallbackVariables() {
	s.callbackNames = make(map[string]map[string]bool)
	if s.file == nil {
		return
	}
	for _, coupling := range s.file.Coupling {
		callback, ok := coupling.(CallbackCoupling)
		if !ok {
			continue
		}
		target, _ := callback.Config["target_system"].(string)
		if target == "" {
			continue
		}
		// A dotted target ("Atmosphere.Chemistry") injects into the named subsystem;
		// credit the ROOT system too, which is the one being validated here.
		if root, _, found := strings.Cut(target, "."); found {
			target = root
		}
		vars, ok := callback.Config["callback_variables"].([]any)
		if !ok {
			continue
		}
		for _, entry := range vars {
			cv, ok := entry.(map[string]any)
			if !ok {
				continue
			}
			if name, ok := cv["name"].(string); ok && name != "" {
				if s.callbackNames[target] == nil {
					s.callbackNames[target] = make(map[string]bool)
				}
				s.callbackNames[target][name] = true
			}
		}
	}
}

// creditIndependentVariable marks the document's independent variable — `t` by
// default, or whatever `domain.independent_variable` names — as in-scope.
//
// It is not an entry of any `variables` block, but it is a perfectly legal
// reference: a time-dependent forcing or event trigger spells `sin(t)` /
// `t > 300`, and every `D(v, t)` names it in `wrt`. Without crediting it the
// reference check reported the independent variable itself as an undefined
// variable (tests/valid/events_all_types.esm, cadence/pure_pointwise.esm, …).
func (s *structuralScan) creditIndependentVariable(allVars map[string]bool) {
	allVars[s.indep] = true
}

// creditCoordinateNames marks the document's spatial coordinate names as
// in-scope. Like the independent variable, a coordinate belongs to the DOMAIN,
// not to any `variables` block — v0.8.0 removed `Domain.spatial`, so it has no
// declaration site at all — yet an expression may name it directly (the `x` of
// an expression initial condition, the `wrt` of a spatial `D`). See coordinateNames.
func (s *structuralScan) creditCoordinateNames(allVars map[string]bool) {
	for name := range s.coords {
		allVars[name] = true
	}
}

// lhsTargetSymbols returns the index symbols an equation's left-hand side binds
// around the variable it defines or differentiates: the loop symbols of
// `faq{i}(y[i])`, the subscripts of `index(y, i)`, under a `D` or not. They are
// in scope on the right-hand side.
func lhsTargetSymbols(lhs Expression) map[string]bool {
	symbols := map[string]bool{}
	for {
		node, ok := asExprNode(lhs)
		if !ok {
			return symbols
		}
		switch {
		case node.Op == OpDerivative && len(node.Args) > 0:
			lhs = node.Args[0]
			continue
		case node.Op == "faq":
			lhs = node.Expr
		case node.Op == "index":
			lhs = nil
		default:
			return symbols
		}
		for _, symbol := range boundIndexSymbols(node) {
			symbols[symbol] = true
		}
	}
}

// referenceScope layers local binders over declarations without copying them.
type referenceScope struct {
	names  map[string]bool
	parent *referenceScope
}

func (s referenceScope) with(names map[string]bool) referenceScope {
	return referenceScope{names: names, parent: &s}
}

func (s referenceScope) has(name string) bool {
	for scope := &s; scope != nil; scope = scope.parent {
		if scope.names[name] {
			return true
		}
	}
	return false
}

// validateExprNodeChildren descends every reference-bearing child of an operator
// node by walking exprRefChildren (expr_walk.go) — the reference-integrity view
// of the mapExprChildren KEYSTONE, so this check covers the same field set the
// rewriter does, minus the two payload slots (`attrs`, `output`) whose strings
// are scheme/output NAMES rather than variable references.
//
// It used to be a hand-rolled descent listing fields by hand, which is precisely
// how the sidecars went unchecked: descending only `args` silently accepted an
// undefined variable hidden in an aggregate body (`expr`), an aggregate
// `filter`/`key`, integral `lower`/`upper` bounds, a `makearray` `values` list,
// an `apply_operator` `bindings` map, a
// `ranges` loop bound, or a makearray `regions` bound. Routing through the
// keystone makes that class of omission structurally impossible: a NEW
// expression-bearing field on ExprNode is either a reference child or a declared
// payload slot, and TestExprRefChildrenCoverTheKeystone fails the build if it is
// neither.
//
// Index symbols the node BINDS (see boundIndexSymbols) are added to the in-scope
// set for the descent so a bound loop index — the `i` of `index(u, i)`, an
// aggregate's contraction variable, an integral's integration variable — is not
// mis-reported as undefined.
func (s *structuralScan) validateExprNodeChildren(node ExprNode, allVars referenceScope, path, currentSystem string) {
	scope := allVars
	if bound := boundIndexSymbols(node); len(bound) > 0 {
		names := make(map[string]bool, len(bound))
		for _, sym := range bound {
			names[sym] = true
		}
		scope = allVars.with(names)
	}

	// An `enum` node's args are STRING LITERALS, not sub-expressions: esm-spec
	// §4.5 defines them as [enum_name, symbol], both resolved against the
	// top-level `enums` registry — a different namespace from the variables, and
	// one already validated at load (lowerExprNodeEnums, codes `unknown_enum` /
	// `unknown_enum_symbol`). Reading them as variable references would report the
	// enum `season` and the symbol `summer` as undefined variables.
	if node.Op == OpEnum {
		return
	}

	// esm-spec §4.3.4: a `broadcast` node's `fn` MUST name a scalar operator, and
	// the operand count must be one that operator accepts.
	//
	// This rides the reference walker deliberately. `broadcast.fn` is a NAME
	// embedded in an expression, exactly like the variable names this walk
	// resolves, and every expression-bearing block of the document already routes
	// through here — model equations, `initialization_equations`, `guesses`,
	// `tests[].reference`, parameter `update` rules, event conditions and
	// affects, reaction rates, constraint equations, and a data binding's
	// `unit_conversion`. A
	// separate pass would have had to re-enumerate all of them, and would have
	// drifted. Mirrors Rust structural.rs `check_broadcast_fn_node`.
	if node.Op == opBroadcast {
		s.checkBroadcastFnNode(node, path)
	}

	// The error path stays at the containing expression FIELD: a bad reference
	// found anywhere inside this operator tree is reported at the field the tree
	// is rooted in (`/models/M/equations/0/rhs`, `/models/M/guesses/y`,
	// `/reaction_systems/R/reactions/0/rate`), NOT at its leaf position
	// (`.../rhs/args/0`). That is the granularity §7.1.2 requires and the one the
	// shared corpus and TypeScript pin; child.Path still tags each child for the
	// keystone-coverage test, but it is not appended to the diagnostic pointer.
	for _, child := range exprRefChildren(node) {
		s.validateExpressionVariables(child.Child, scope, path, currentSystem)
	}
}

// boundIndexSymbols returns the index / iteration symbols an operator node BINDS
// for its own child expressions — names that are loop positions or invented keys
// rather than declared variables. validateExprNodeChildren adds them to the
// in-scope set for the descent so a bound loop index (the `i` in `index(u, i)`,
// the `e` an aggregate contracts over, an integral's integration variable) is
// not mis-reported as an undefined variable.
//
// Mirrors Rust `bound_index_symbols` (src/structural.rs) and TS
// `indexSymbolsAt` (validate/expr-utils.ts). Binder sources:
//
//   - OutputIdx     — aggregate surviving (free) index names
//   - Ranges keys   — aggregate contraction loop variables
//   - Var           — the integral integration variable
//   - Args[1:]      — `index(array, i, j, …)` element positions (bare names)
//   - Values        — a makearray's grid indices (collectFreeSubscripts)
//   - Bindings keys — apply_operator formal parameter names
func boundIndexSymbols(node ExprNode) []string {
	var syms []string
	for _, idx := range node.OutputIdx {
		if name, ok := idx.(string); ok {
			syms = append(syms, name)
		}
	}
	for k := range node.Ranges {
		syms = append(syms, k)
	}
	if node.Var != nil {
		syms = append(syms, *node.Var)
	}
	switch node.Op {
	case "index":
		// index(array, pos1, pos2, …): the positions after the array head that
		// are bare names are bound index symbols.
		for i := 1; i < len(node.Args); i++ {
			if name, ok := node.Args[i].(string); ok {
				syms = append(syms, name)
			}
		}
	case "makearray":
		// A stencil's grid indices are written only as subscripts: the `i` of
		// `index(u, i)` in one value is the `i` of `index(u, i + 1)` in another.
		symbols := map[string]bool{}
		collectFreeSubscripts(node, nil, symbols)
		for symbol := range symbols {
			syms = append(syms, symbol)
		}
	}
	for k := range node.Bindings {
		syms = append(syms, k)
	}
	return syms
}

// collectFreeSubscripts adds to out each bare `index` subscript under node that
// no `faq` or `integral` between them binds.
func collectFreeSubscripts(node ExprNode, bound map[string]bool, out map[string]bool) {
	bound = expressionBoundNames(node, bound)
	if node.Op == "index" {
		for _, arg := range node.Args[min(1, len(node.Args)):] {
			if name, ok := arg.(string); ok && !bound[name] {
				out[name] = true
			}
		}
	}
	for _, child := range exprRefChildren(node) {
		if inner, ok := asExprNode(child.Child); ok {
			collectFreeSubscripts(inner, bound, out)
		}
	}
}

// rawExprNode normalizes a raw decoded-JSON object (map[string]any) that
// represents an operator node into an ExprNode. Sidecar child fields
// (expr/filter/key/lower/upper/values/axes/bindings) are NOT normalized by
// UnmarshalExpression — only `args` is — so an operator node nested inside one
// of them is reached as a decoded map rather than an ExprNode. Routing it back
// through UnmarshalExpression (the same re-marshal path decode.go uses for
// nested args) yields an ExprNode whose own `args` are normalized; its sidecar
// children remain raw and are re-normalized on further descent. Returns
// (ExprNode{}, false) for a map that is not an operator node (no "op") or that
// fails to normalize.
func rawExprNode(m map[string]any) (ExprNode, bool) {
	if _, hasOp := m["op"]; !hasOp {
		return ExprNode{}, false
	}
	b, err := json.Marshal(m)
	if err != nil {
		return ExprNode{}, false
	}
	expr, err := UnmarshalExpression(b)
	if err != nil {
		return ExprNode{}, false
	}
	return asExprNode(expr)
}

// validateAffectTarget checks that an event affect's LHS target variable is
// declared (or resolves as a scoped reference). kind is "affect" or
// "affect_neg" (selects the message suffix) and eventType is "discrete" or
// "continuous" (recorded in Details).
func (s *structuralScan) validateAffectTarget(lhs string, allVars referenceScope, currentSystem, lhsPath, kind, eventType string) {
	if allVars.has(lhs) {
		return
	}
	suffix := "in affect equation"
	if kind == "affect_neg" {
		suffix = "in affect_neg equation"
	}
	if s.file != nil && strings.Contains(lhs, ".") {
		if _, resolved := resolveScopedReference(lhs, s.file, currentSystem); !resolved {
			s.addErr(StructuralError{
				Path:    lhsPath,
				Code:    ErrorUnresolvedScopedRef,
				Message: fmt.Sprintf("Unresolved scoped reference '%s' %s", lhs, suffix),
				Details: map[string]any{
					"variable":       lhs,
					"current_system": currentSystem,
					"event_type":     eventType,
				},
			})
		}
		return
	}
	s.addErr(StructuralError{
		Path:    lhsPath,
		Code:    ErrorEventVarUndeclared,
		Message: fmt.Sprintf("Undefined variable '%s' %s", s.qualifiedName(currentSystem, lhs), suffix),
		Details: map[string]any{
			"variable":       lhs,
			"current_system": currentSystem,
			"event_type":     eventType,
		},
	})
}

// validateEventAffectsUnknown reports `event_affects_parameter` when an event
// affect's LHS names a PARAMETER of the enclosing model.
//
// esm 1.0.0 removes `discrete_parameters` and the event `functional_affect`:
// events affect UNKNOWNS only, and a parameter that changes during a run declares
// its own `update` block (esm-spec §5.4). So the defect the 0.x
// `invalid_discrete_param` / `undeclared_discrete_parameter` pair described is
// now one diagnostic keyed off the AFFECTS TARGET, and it fires from either
// event kind — the fixture pair invalid_discrete_param.esm (condition trigger)
// and invalid_discrete_param_not_parameter.esm (periodic trigger) is what pins
// that it does not key off the trigger.
//
// `remedy` names the `update.kind` that expresses the same intent legally, which
// is why the trigger IS consulted — not to decide whether to report, but to say
// what to write instead.
func (s *structuralScan) validateEventAffectsUnknown(lhs string, model *Model, path, currentSystem, eventName, eventType, triggerType, remedy string) {
	if model == nil {
		return
	}
	v, declared := model.Variables[lhs]
	if !declared || v.Type != VarTypeParameter {
		return
	}
	name := eventName
	if name == "" {
		name = "<unnamed>"
	}
	if remedy == "" {
		remedy = "declare the change as the parameter's own update (esm-spec 5.4)"
	}
	details := map[string]any{
		"variable":      lhs,
		"variable_type": VarTypeParameter,
		"event_name":    name,
		"event_type":    eventType,
		"remedy":        remedy,
	}
	if triggerType != "" {
		details["trigger_type"] = triggerType
	}
	s.addErr(StructuralError{
		Path: path,
		Code: ErrorEventAffectsParameter,
		Message: fmt.Sprintf(
			"Event '%s' affects '%s', which is a parameter; an event may affect unknowns only",
			name, s.qualifiedName(currentSystem, lhs)),
		Details: details,
	})
}

// discreteTriggerRemedy renders the `update` rule that legally expresses what a
// discrete event was trying to do to a parameter.
func discreteTriggerRemedy(trigger DiscreteEventTrigger, target string) string {
	switch trigger.Type {
	case "periodic":
		if trigger.Interval != nil {
			return fmt.Sprintf(
				"declare the change as update: {kind: \"schedule\", interval: %s} on '%s' (esm-spec 5.4)",
				formatCanonicalFloat(*trigger.Interval), target)
		}
		return fmt.Sprintf("declare the change as update: {kind: \"schedule\", interval} on '%s' (esm-spec 5.4)", target)
	case "preset_times":
		return fmt.Sprintf("declare the change as update: {kind: \"schedule\", times} on '%s' (esm-spec 5.4)", target)
	case "condition":
		return fmt.Sprintf("declare the change as update: {kind: \"condition\", when} on '%s' (esm-spec 5.4)", target)
	}
	return ""
}

// validateDiscreteEvent validates discrete event structure.
func (s *structuralScan) validateDiscreteEvent(event *DiscreteEvent, allVars referenceScope, path string, model *Model, currentSystem string) {
	if event.Trigger.Type == "condition" && event.Trigger.Expression != nil {
		s.validateExpressionVariables(event.Trigger.Expression, allVars, fmt.Sprintf("%s/trigger/expression", path), currentSystem)
	}
	for i, affect := range event.Affects {
		affectPath := fmt.Sprintf("%s/affects/%d", path, i)
		s.validateAffectTarget(affect.LHS, allVars, currentSystem, fmt.Sprintf("%s/lhs", affectPath), "affect", "discrete")
		// The finding is carried by the AFFECT ENTRY, not by its `lhs` scalar:
		// tests/invalid/expected_errors.json pins
		// `/models/M/discrete_events/0/affects/0`.
		s.validateEventAffectsUnknown(affect.LHS, model, affectPath, currentSystem, event.Name, "discrete",
			event.Trigger.Type, discreteTriggerRemedy(event.Trigger, affect.LHS))
		s.validateExpressionVariables(affect.RHS, allVars, fmt.Sprintf("%s/rhs", affectPath), currentSystem)
	}
}

// validateContinuousEvent validates continuous event structure.
func (s *structuralScan) validateContinuousEvent(event *ContinuousEvent, allVars referenceScope, path string, model *Model, currentSystem string) {
	name := ""
	if event.Name != nil {
		name = *event.Name
	}
	for i, condition := range event.Conditions {
		s.validateExpressionVariables(condition, allVars, fmt.Sprintf("%s/conditions/%d", path, i), currentSystem)
	}
	crossingRemedy := func(target string) string {
		return fmt.Sprintf("declare the change as update: {kind: \"crossing\", when, direction} on '%s' (esm-spec 5.4)", target)
	}
	for i, affect := range event.Affects {
		affectPath := fmt.Sprintf("%s/affects/%d", path, i)
		s.validateAffectTarget(affect.LHS, allVars, currentSystem, fmt.Sprintf("%s/lhs", affectPath), "affect", "continuous")
		s.validateEventAffectsUnknown(affect.LHS, model, affectPath, currentSystem, name, "continuous", "", crossingRemedy(affect.LHS))
		s.validateExpressionVariables(affect.RHS, allVars, fmt.Sprintf("%s/rhs", affectPath), currentSystem)
	}
	for i, affect := range event.AffectNeg {
		affectPath := fmt.Sprintf("%s/affect_neg/%d", path, i)
		s.validateAffectTarget(affect.LHS, allVars, currentSystem, fmt.Sprintf("%s/lhs", affectPath), "affect_neg", "continuous")
		s.validateEventAffectsUnknown(affect.LHS, model, affectPath, currentSystem, name, "continuous", "", crossingRemedy(affect.LHS))
		s.validateExpressionVariables(affect.RHS, allVars, fmt.Sprintf("%s/rhs", affectPath), currentSystem)
	}
}

// validateEquationUnknownBalance emits `equation_count_mismatch` when a
// top-level model's equation count does not match its unknown count, both
// taken over the model and its inline subsystems at every depth (esm-spec
// §4.9.4, "Where the balance is checked").
//
// Two kinds of model are skipped, because their equations only balance after
// composition, where flatten counts them (checkFlattenedBalance): a model a
// coupling entry names, which the caller skips, and an operator model (§6.4),
// one whose equations mention `_var`, skipped here.
func (s *structuralScan) validateEquationUnknownBalance(modelName string, model *Model, basePath string) {
	bal, balanced := computeEquationBalance(model)
	if balanced {
		return
	}
	details := map[string]any{
		"unknowns":  bal.Unknowns,
		"equations": bal.Equations,
	}
	if len(bal.MissingEquationsFor) > 0 {
		details["missing_equations_for"] = bal.MissingEquationsFor
	}
	s.addErr(StructuralError{
		Path: basePath,
		Code: ErrorEquationCountMismatch,
		Message: fmt.Sprintf("Number of equations (%d) does not match number of unknowns (%d)",
			bal.Equations, len(bal.Unknowns)),
		Details: details,
	})
}

// EquationBalance is the outcome of the esm-spec §4.9.4 balance check.
type EquationBalance struct {
	// Unknowns are the unknowns the model and its inline subsystems declare,
	// as paths relative to the model (`x`, `Sub.x`), sorted.
	Unknowns []string
	// Equations is the number of non-`ic` equations the model and its inline
	// subsystems hold, all those writing one arrayed unknown counted as one.
	Equations int
	// MissingEquationsFor names the unknowns that no equation LHS credits — the
	// diagnostic detail that preserves the discriminating power of the removed
	// `missing_observed_expr`, since it names exactly the unknowns that code used
	// to name.
	MissingEquationsFor []string
	// ExtraEquationsFor names non-unknown targets an equation LHS credits.
	ExtraEquationsFor []string
}

// balanceComponent is one model of a top-level model's subtree: the model
// itself (prefix "") or an inline subsystem (prefix "Sub." / "Sub.Inner.").
type balanceComponent struct {
	prefix string
	model  Model
}

// balanceSubtree collects a model and every inline MODEL subsystem below it,
// depth first in key order. A reaction-system subsystem contributes nothing
// (the equations it lowers to are derived one per emitted species, esm-spec
// §4.9.4), and neither does an unresolved `{"ref": …}` subsystem.
func balanceSubtree(prefix string, model Model, out []balanceComponent) []balanceComponent {
	out = append(out, balanceComponent{prefix: prefix, model: model})
	for _, name := range sortedKeys(model.Subsystems) {
		raw, ok := model.Subsystems[name].(map[string]any)
		if !ok || isReactionSystemMap(raw) {
			continue
		}
		if _, unresolved := raw["ref"]; unresolved {
			continue
		}
		if sub, ok := decodeSubsystemAs[Model](raw); ok {
			out = balanceSubtree(prefix+name+".", sub, out)
		}
	}
	return out
}

// isOperatorModel reports whether any equation of the components mentions the
// §6.4 `_var` placeholder: an operator model, which balances only once
// composed.
func isOperatorModel(components []balanceComponent) bool {
	for _, c := range components {
		for _, eq := range c.model.Equations {
			if exprHasVarPlaceholder(eq.LHS) || exprHasVarPlaceholder(eq.RHS) {
				return true
			}
		}
	}
	return false
}

// computeEquationBalance implements esm-spec §4.9.4 for one top-level model:
// the check is UNKNOWNS vs EQUATIONS, not ODE-states vs time-derivative
// equations, counted over the model together with its inline subsystems at
// every depth. A subsystem is counted with its top-level model and never on
// its own, because a parent may write an equation for a subsystem's unknown
// (`D(Sub.x) ~ …`) and the two only balance together.
//
// Since esm 1.0.0 it is also the only thing it COULD be. `unknown` is the
// declared type, and ODE-state-ness is derived from the very equations being
// counted (§6.3.1), so counting derivatives here would be circular as well as
// wrong: it undercounted every algebraic equation, reporting "0 ODE equations,
// 2 unknowns" for the perfectly balanced 2x2 system in
// tests/valid/nonlinear_isorropia_shape.esm.
//
// An equation is CREDITED whichever form its LHS takes:
//
//   - a derivative LHS (`D(x)/dt ~ …`), including the ARRAY FORM where the
//     derivative sits inside an aggregate's contracted body;
//   - a bare-variable LHS (`x ~ …`) — an observed or algebraic definition;
//   - an EXPRESSION LHS (`H*H*SO4 ~ Ksp`) — an implicit algebraic constraint,
//     which credits no single variable but is still an equation.
//
// An arrayed unknown counts once, and so do all the equations writing it
// together (esm-spec §4.9.4 item 1, Q-149).
//
// The imbalance therefore triggers on the COUNT. `MissingEquationsFor` is the
// per-variable diagnostic detail, not the trigger: a system can be square and
// still leave one unknown undefined, and that is a different defect.
//
// An initialization equation (one mentioning `ic`, §11.4) is never counted.
// An operator model (one whose equations mention `_var`, §6.4) is not checked:
// it reports balanced. A coupled model is skipped by the CALLER
// (validateModel).
func computeEquationBalance(model *Model) (EquationBalance, bool) {
	var bal EquationBalance
	components := balanceSubtree("", *model, nil)
	if isOperatorModel(components) {
		return bal, true
	}

	unknowns := make(map[string]bool)
	for _, c := range components {
		for varName, variable := range c.model.Variables {
			if variable.Type == VarTypeUnknown {
				unknowns[c.prefix+varName] = true
				bal.Unknowns = append(bal.Unknowns, c.prefix+varName)
			}
		}
	}
	sort.Strings(bal.Unknowns)

	// An arrayed unknown — one declaring a shape, or one an equation writes
	// element-wise — counts as one unknown, and every equation writing it as
	// one equation between them (Q-149); whether their regions cover it
	// exactly once is checked at flatten, where the extents are known.
	arrayed := make(map[string]bool)
	for _, c := range components {
		for varName, variable := range c.model.Variables {
			if variable.Type == VarTypeUnknown && len(variable.Dims()) > 0 {
				arrayed[c.prefix+varName] = true
			}
		}
		for _, eq := range c.model.Equations {
			if targets := equationCreditTargets(eq); len(targets) == 1 && writesElements(eq.LHS) {
				if local, ok := balanceTargetPath(c, targets[0]); ok {
					arrayed[local] = true
				}
			}
		}
	}
	arrayedWritten := make(map[string]bool)

	credited := make(map[string]bool)
	extraSet := make(map[string]bool)
	for _, c := range components {
		for _, eq := range c.model.Equations {
			// An initialization equation (one that mentions `ic` anywhere,
			// esm-spec §11.4) holds at the start of the run only: it has the
			// separate balance of §11.4.3 and does not count here (§11.4.4
			// "Balance"). An explicit initial condition still CREDITS its
			// target: an unknown held at its initial value and exported through
			// a coupling is defined, not missing
			// (tests/valid/wildfire_atmosphere_ocean.esm's wind_u/wind_v).
			targets := equationCreditTargets(eq)
			if isInitializationEquation(eq.LHS, eq.RHS) {
				targets = nil
				if target, _, ok := explicitInitialCondition(eq.LHS, eq.RHS); ok {
					targets = []string{target}
				}
			} else if local, ok := arrayedWriteTarget(c, targets, arrayed); ok {
				if !arrayedWritten[local] {
					arrayedWritten[local] = true
					bal.Equations++
				}
			} else {
				bal.Equations++
			}
			for _, target := range targets {
				// A target read from the top level (`D(Chemistry.O3, t)`)
				// drives a variable another system owns and says nothing about
				// this model's balance.
				local, ok := balanceTargetPath(c, target)
				if !ok {
					continue
				}
				if unknowns[local] {
					credited[local] = true
				} else {
					extraSet[local] = true
				}
			}
		}
	}

	for _, name := range bal.Unknowns {
		if !credited[name] {
			bal.MissingEquationsFor = append(bal.MissingEquationsFor, name)
		}
	}
	for name := range extraSet {
		bal.ExtraEquationsFor = append(bal.ExtraEquationsFor, name)
	}
	sort.Strings(bal.ExtraEquationsFor)

	return bal, bal.Equations == len(bal.Unknowns)
}

// arrayedWriteTarget is the arrayed unknown an equation of component c writes,
// as a path relative to the top-level model, when its one credit target is
// one.
func arrayedWriteTarget(c balanceComponent, targets []string, arrayed map[string]bool) (string, bool) {
	if len(targets) != 1 {
		return "", false
	}
	local, ok := balanceTargetPath(c, targets[0])
	return local, ok && arrayed[local]
}

// balanceTargetPath is an equation target written in component c as a path
// relative to the top-level model, by the reading of esm-spec §4.6
// "References inside a component": a bare name is c's own, a dotted name whose
// first segment is a key of c's `subsystems` map is below c, and any other
// dotted name is read from the top level and is not the model's (false).
func balanceTargetPath(c balanceComponent, target string) (string, bool) {
	head, _, dotted := strings.Cut(target, ".")
	if !dotted {
		return c.prefix + target, true
	}
	if _, local := c.model.Subsystems[head]; local {
		return c.prefix + target, true
	}
	return "", false
}

// equationCreditTargets returns the local variable names an equation's LHS
// credits, in any of the three §4.9.4 LHS forms. An EXPRESSION LHS credits none,
// which is correct: it constrains its unknowns implicitly.
func equationCreditTargets(eq Equation) []string {
	if derivatives := countDerivatives(eq.LHS); len(derivatives) > 0 {
		out := make([]string, 0, len(derivatives))
		for name := range derivatives {
			out = append(out, name)
		}
		sort.Strings(out)
		return out
	}
	// A non-differential equation credits the variable its LHS assigns to: a
	// bare-variable or element-wise definition (`v ~ f(…)`,
	// `index(v,i) ~ aggregate(…)`).
	target := extractVariableFromLHS(eq.LHS)
	if target == "" {
		return nil
	}
	return []string{target}
}

// validateSystemKind reports `system_kind_mismatch` when a model's DECLARED
// `system_kind` contradicts the esm-spec §6.3.1 derivation. A model that
// declares nothing is not checked — the derivation simply IS its kind.
func (s *structuralScan) validateSystemKind(modelName string, model *Model, basePath string) {
	declared := DeclaredSystemKind(model)
	if declared == nil {
		return
	}
	derived := SystemKind(model)
	if *declared == derived {
		return
	}
	s.addErr(StructuralError{
		Path: fmt.Sprintf("%s/system_kind", basePath),
		Code: ErrorSystemKindMismatch,
		Message: fmt.Sprintf(
			"Model declares system_kind %q but its equations and parameter updates derive %q",
			*model.SystemKind, derived),
		Details: map[string]any{
			"model":    modelName,
			"declared": *model.SystemKind,
			"derived":  derived,
		},
	})
}

// validateUpdateSources reports `data_source_undefined` for every `data` update
// whose `source` names no declared `data_sources` entry (esm-spec §8.5).
func (s *structuralScan) validateUpdateSources(modelName string, model *Model, basePath string) {
	available := make([]string, 0, len(s.file.DataSources))
	for name := range s.file.DataSources {
		available = append(available, name)
	}
	sort.Strings(available)

	for _, varName := range sortedKeys(model.Variables) {
		v := model.Variables[varName]
		rules := v.UpdateRules()
		for i, rule := range rules {
			if rule.Kind != UpdateKindData {
				continue
			}
			if _, ok := s.file.DataSources[rule.Source]; ok {
				continue
			}
			path := fmt.Sprintf("%s/variables/%s/update", basePath, escapeJSONPointerSegment(varName))
			if len(rules) > 1 {
				path = fmt.Sprintf("%s/%d", path, i)
			}
			s.addErr(StructuralError{
				Path: path,
				Code: ErrorDataSourceUndefined,
				Message: fmt.Sprintf(
					"Parameter update names data source '%s', which the document does not declare",
					rule.Source),
				Details: map[string]any{
					"variable":          varName,
					"model":             modelName,
					"source":            rule.Source,
					"available_sources": available,
				},
			})
		}
	}
}

// validateRecordAxes reports `record_axis_invalid` (esm-spec §8.5.1 rule 1)
// for every index set that carries `"records": true` with a size other than 2.
// A size still held as a metaparameter expression is not decidable here and is
// skipped; the schema refuses the flag on any kind but `interval`.
func (s *structuralScan) validateRecordAxes() {
	for _, name := range sortedKeys(s.file.IndexSets) {
		set := s.file.IndexSets[name]
		if set.Records == nil || !*set.Records || set.Size == nil || *set.Size == 2 {
			continue
		}
		s.addErr(StructuralError{
			Path: "/index_sets/" + escapeJSONPointerSegment(name),
			Code: ErrorRecordAxisInvalid,
			Message: fmt.Sprintf(
				"Index set '%s' is a record axis (\"records\": true), so its size must be 2 (the record at or before the query time and its successor); it is %d",
				name, *set.Size),
			Details: map[string]any{"index_set": name, "size": *set.Size},
		})
	}
}

// recordAxisState reports whether name is a RECORD AXIS: an `interval` index
// set carrying `"records": true` (esm-spec §8.5.1). decided is false when that
// cannot be known yet: the document does not declare name while an unmounted
// `{ref}` (unmountedRefs) could still declare it (esm-spec §4.7). Its size is
// rule 1's business (validateRecordAxes), not this test's.
func recordAxisState(file *ESMFile, name string, unmountedRefs bool) (isRecord, decided bool) {
	set, ok := file.IndexSets[name]
	if !ok {
		return false, !unmountedRefs
	}
	return set.Kind == "interval" && set.Records != nil && *set.Records, true
}

// hasUnmountedRefs reports whether the document still holds a `{ref}` mount: a
// subsystem, at any depth of a model or reaction system, that is still a
// `{"ref": …}` edge. Mounting one merges its file's `index_sets` into the
// document's (esm-spec §4.7), so an undeclared index set may still arrive.
func hasUnmountedRefs(file *ESMFile) bool {
	var walk func(raw any) bool
	walk = func(raw any) bool {
		if _, _, isRef := extractRefWithBindings(raw); isRef {
			return true
		}
		m, _ := raw.(map[string]any)
		subs, _ := m["subsystems"].(map[string]any)
		for _, sub := range subs {
			if walk(sub) {
				return true
			}
		}
		return false
	}
	for _, model := range file.Models {
		for _, sub := range model.Subsystems {
			if walk(sub) {
				return true
			}
		}
	}
	for _, rs := range file.ReactionSystems {
		for _, sub := range rs.Subsystems {
			if walk(sub) {
				return true
			}
		}
	}
	return false
}

// declaredShapeOf is the declared shape of the variable a scoped name
// `Model[.Sub…].var` (or a reaction system's `System[.Sub…].parameter` or
// `…species`) names (empty for a scalar). found is false when the declaration
// cannot be reached: no such component, subsystem or variable, or a path that
// runs through a subsystem still held as an unresolved `ref`. Such a target is
// not decidable (esm-spec §8.5.1), which is not the same as empty. Subsystems
// are read as raw JSON, never decoded.
func declaredShapeOf(file *ESMFile, scoped string) (shape []string, found bool) {
	parts := strings.Split(scoped, ".")
	if len(parts) < 2 {
		return nil, false
	}
	name, path := parts[len(parts)-1], parts[1:len(parts)-1]
	var subsystems map[string]any
	var table string
	if model, ok := file.Models[parts[0]]; ok {
		if len(path) == 0 {
			v, ok := model.Variables[name]
			return v.Dims(), ok
		}
		subsystems, table = model.Subsystems, "variables"
	} else if rs, ok := file.ReactionSystems[parts[0]]; ok {
		if len(path) == 0 {
			if p, ok := rs.Parameters[name]; ok {
				return p.Dims(), true
			}
			_, ok := rs.Species[name]
			return nil, ok
		}
		subsystems, table = rs.Subsystems, "parameters"
	} else {
		return nil, false
	}
	var node map[string]any
	for _, seg := range path {
		var ok bool
		node, ok = subsystems[seg].(map[string]any)
		if !ok {
			return nil, false
		}
		table = recordDeclarationTable(node, table)
		subsystems, _ = node["subsystems"].(map[string]any)
	}
	if _, _, isRef := extractRefWithBindings(node); isRef {
		return nil, false
	}
	tables := []string{table}
	if table == "parameters" {
		tables = []string{"parameters", "species"}
	}
	for _, table := range tables {
		vars, _ := node[table].(map[string]any)
		decl, ok := vars[name].(map[string]any)
		if !ok {
			continue
		}
		dims, _ := decl["shape"].([]any)
		for _, d := range dims {
			s, ok := d.(string)
			if !ok {
				return nil, false
			}
			shape = append(shape, s)
		}
		return shape, true
	}
	return nil, false
}

// sourceIsTimeVarying reports whether source declares a `temporal` block with
// a non-empty `start` (esm-spec §8.5.1 rule 3): one without is time-invariant
// and has no successor record.
func sourceIsTimeVarying(source *DataSource) bool {
	return source.Temporal != nil && source.Temporal.Start != nil && *source.Temporal.Start != ""
}

// paramToVarTargets maps the `from` of every `variable_map` entry in coupling
// whose transform is `param_to_var` to the `to` of each such entry, in
// coupling order. Built once per pass, so a parameter's record shapes cost one
// lookup rather than a coupling scan.
func paramToVarTargets(coupling []CouplingEntry) map[string][]string {
	out := map[string][]string{}
	for _, entry := range coupling {
		var vm VariableMapCoupling
		switch e := entry.(type) {
		case VariableMapCoupling:
			vm = e
		case *VariableMapCoupling:
			if e == nil {
				continue
			}
			vm = *e
		default:
			continue
		}
		if vm.TransformKind() == "param_to_var" {
			out[vm.From] = append(out[vm.From], vm.To)
		}
	}
	return out
}

// hasCouplingImport reports whether coupling holds a `coupling_import` entry,
// whose edges exist only once flatten expands it (esm-spec §10.10).
func hasCouplingImport(coupling []CouplingEntry) bool {
	for _, entry := range coupling {
		if entry != nil && entry.CouplingType() == "coupling_import" {
			return true
		}
	}
	return false
}

// recordsPerSampleSite is one `update` rule carrying a `from` binding, on a
// variable of a model or a parameter of a reaction system, top-level or in an
// inline subsystem at any depth.
type recordsPerSampleSite struct {
	// scoped is the variable's scoped name, `Component[.Sub…].var`.
	scoped  string
	varName string
	// shape is the variable's declared shape, empty for a scalar.
	shape []string
	// shapeDeclared is true when the variable declares a `shape` at all — `[]`
	// included, which is a scalar buffer. Only an ABSENT shape takes its
	// `param_to_var` targets' (esm-spec §8.5.1).
	shapeDeclared bool
	rule          ParameterUpdate
	// path is the rule's JSON Pointer: the variable's `/update`, or
	// `/update/<i>` when `update` is an array of rules.
	path string
}

// visitUpdateRules visits each rule carrying a `from` binding of the variable
// declared at varPath.
func visitUpdateRules(scoped, varName, varPath string, update any, shape *[]string, dims []string, visit func(recordsPerSampleSite)) {
	_, isArray := update.([]ParameterUpdate)
	for i, rule := range updateSpecRules(update) {
		if rule.From == nil {
			continue
		}
		path := varPath + "/update"
		if isArray {
			path = fmt.Sprintf("%s/%d", path, i)
		}
		visit(recordsPerSampleSite{
			scoped:        scoped,
			varName:       varName,
			shape:         dims,
			shapeDeclared: shape != nil,
			rule:          rule,
			path:          path,
		})
	}
}

// recordDeclarationTable selects the table that holds parameters in a raw
// subsystem, defaulting to the parent's table for partial maps.
func recordDeclarationTable(node map[string]any, parentTable string) string {
	if isReactionSystemMap(node) {
		return "parameters"
	}
	if _, hasVariables := node["variables"]; hasVariables {
		return "variables"
	}
	return parentTable
}

// walkRawSubsystemSites visits the sites of raw (inline) subsystem raw and of
// its own subsystems, recursively, in sorted order. The subsystem's kind
// selects the declaration table, with the parent's table as the default for
// partial maps. Only declarations with an `update` key are decoded. An
// unresolved `ref` has no declarations to visit.
func walkRawSubsystemSites(raw any, table, scope, basePath string, visit func(recordsPerSampleSite)) {
	if _, _, isRef := extractRefWithBindings(raw); isRef {
		return
	}
	node, ok := raw.(map[string]any)
	if !ok {
		return
	}
	table = recordDeclarationTable(node, table)
	vars, _ := node[table].(map[string]any)
	for _, name := range sortedKeys(vars) {
		decl, ok := vars[name].(map[string]any)
		if !ok || decl["update"] == nil {
			continue
		}
		varPath := basePath + "/" + table + "/" + name
		if table == "parameters" {
			p, ok := decodeSubsystemAs[Parameter](decl)
			if ok {
				visitUpdateRules(scope+"."+name, name, varPath, p.Update, p.Shape, p.Dims(), visit)
			}
			continue
		}
		v, ok := decodeSubsystemAs[ModelVariable](decl)
		if ok {
			visitUpdateRules(scope+"."+name, name, varPath, v.Update, v.Shape, v.Dims(), visit)
		}
	}
	subs, _ := node["subsystems"].(map[string]any)
	for _, name := range sortedKeys(subs) {
		walkRawSubsystemSites(subs[name], table, scope+"."+name, basePath+"/subsystems/"+escapeJSONPointerSegment(name), visit)
	}
}

// walkRecordsPerSampleSites visits every site of every model and reaction
// system of file, top-level and in inline subsystems at any depth, components
// in sorted order and declarations in sorted order within each.
func walkRecordsPerSampleSites(file *ESMFile, visit func(recordsPerSampleSite)) {
	for _, modelName := range sortedKeys(file.Models) {
		model := file.Models[modelName]
		basePath := "/models/" + escapeJSONPointerSegment(modelName)
		for _, varName := range sortedKeys(model.Variables) {
			v := model.Variables[varName]
			visitUpdateRules(modelName+"."+varName, varName, basePath+"/variables/"+escapeJSONPointerSegment(varName),
				v.Update, v.Shape, v.Dims(), visit)
		}
		for _, name := range sortedKeys(model.Subsystems) {
			walkRawSubsystemSites(model.Subsystems[name], "variables", modelName+"."+name,
				basePath+"/subsystems/"+escapeJSONPointerSegment(name), visit)
		}
	}
	for _, rsName := range sortedKeys(file.ReactionSystems) {
		rs := file.ReactionSystems[rsName]
		basePath := "/reaction_systems/" + escapeJSONPointerSegment(rsName)
		for _, pName := range sortedKeys(rs.Parameters) {
			p := rs.Parameters[pName]
			visitUpdateRules(rsName+"."+pName, pName, basePath+"/parameters/"+escapeJSONPointerSegment(pName),
				p.Update, p.Shape, p.Dims(), visit)
		}
		for _, name := range sortedKeys(rs.Subsystems) {
			walkRawSubsystemSites(rs.Subsystems[name], "parameters", rsName+"."+name,
				basePath+"/subsystems/"+escapeJSONPointerSegment(name), visit)
		}
	}
}

// recordShape is one record shape of a data-fed parameter (esm-spec §8.5.1):
// its own declared `shape` (target ""), or the declared `shape` of the
// `param_to_var` target it was read from.
type recordShape struct {
	shape  []string
	target string
}

// recordPass is what one pass over a document's record shapes knows, computed
// once: the `param_to_var` edges of the coupling it judges against, whether
// an empty record shape is final (atFlatten, or no `coupling_import` could
// still bring a target), and whether an undeclared index set may still be
// declared by an unmounted `{ref}`.
type recordPass struct {
	file          *ESMFile
	targets       map[string][]string
	atFlatten     bool
	pendingImport bool
	unmountedRefs bool
}

func newRecordPass(file *ESMFile, coupling []CouplingEntry, atFlatten bool) *recordPass {
	return &recordPass{
		file:          file,
		targets:       paramToVarTargets(coupling),
		atFlatten:     atFlatten,
		pendingImport: !atFlatten && hasCouplingImport(file.Coupling),
		unmountedRefs: hasUnmountedRefs(file),
	}
}

// siteRecordShapes is every record shape of the parameter at site that can be
// decided (esm-spec §8.5.1 "The record shape"): its declared `shape` when it
// declares one, `[]` included; otherwise the declared `shape` of each
// `param_to_var` target it is the `from` of, and the empty shape when there is
// none. A target whose declaration cannot be reached is not decidable and is
// skipped, never read as empty.
//
// decided is false when no record shape could be decided: every target was
// unreachable, or — at structural validation — the parameter has no inline
// target while the document's `coupling` holds a `coupling_import`, whose
// expanded edges could still bring one. Flatten passes the expanded sequence,
// so there the empty shape is final.
func (p *recordPass) siteRecordShapes(site recordsPerSampleSite) (shapes []recordShape, decided bool) {
	if site.shapeDeclared {
		return []recordShape{{shape: site.shape}}, true
	}
	targets := p.targets[site.scoped]
	if len(targets) == 0 {
		if p.pendingImport {
			return nil, false
		}
		return []recordShape{{}}, true
	}
	for _, to := range targets {
		if shape, found := declaredShapeOf(p.file, to); found {
			shapes = append(shapes, recordShape{shape: shape, target: to})
		}
	}
	return shapes, len(shapes) > 0
}

// describeRecordShape names a record shape in a diagnostic message.
func describeRecordShape(sh recordShape) string {
	if sh.target == "" {
		return fmt.Sprintf("its record shape %v", sh.shape)
	}
	return fmt.Sprintf("its record shape %v (from param_to_var target '%s')", sh.shape, sh.target)
}

// recordFinding is one esm-spec §8.5.1 finding at a `data` rule.
type recordFinding struct {
	code    string
	message string
	details map[string]any
}

// recordShapeFindings checks one `data` rule of a data-fed parameter against
// the record shapes that can be decided (siteRecordShapes) — esm-spec §8.5.1
// rules 2 and 3 and `records_per_sample_invalid` case 2 — and returns the
// number of records the parameter receives (0 when that is not decidable):
//
//   - `record_axis_misplaced` when a record shape names a known record axis at
//     a position other than first, or the parameter's decidable record shapes
//     disagree about beginning with one. Nothing else is checked then: the
//     record count is not well defined.
//   - `record_axis_time_invariant_source` when the parameter receives two
//     records from a source with no `temporal` block or no `temporal.start`.
//   - `records_per_sample_invalid` when the deprecated written value (the
//     rule's own, else the source's) disagrees with the count.
//
// A record shape whose first entry names an index set an unmounted `{ref}`
// could still declare is not decidable and is skipped (esm-spec §8.5.1 "When
// rules 2 and 3 are checked"). Validation and flatten both call this:
// validation against the inline coupling, flatten against the sequence after
// `coupling_import` expansion.
func (p *recordPass) recordShapeFindings(site recordsPerSampleSite, source *DataSource) ([]recordFinding, int) {
	shapes, decided := p.siteRecordShapes(site)
	if !decided {
		return nil, 0
	}
	for _, sh := range shapes {
		for i, dim := range sh.shape {
			if isRecord, _ := recordAxisState(p.file, dim, p.unmountedRefs); i > 0 && isRecord {
				details := map[string]any{"variable": site.varName, "shape": sh.shape, "index_set": dim}
				if sh.target != "" {
					details["target"] = sh.target
				}
				return []recordFinding{{
					code: ErrorRecordAxisMisplaced,
					message: fmt.Sprintf(
						"Data-fed parameter '%s' names record axis '%s' at position %d of %s; a record axis may only be the first entry of a record shape",
						site.scoped, dim, i+1, describeRecordShape(sh)),
					details: details,
				}}, 0
			}
		}
	}
	var withAxis, without []string
	var first *recordShape
	for i, sh := range shapes {
		begins, known := false, true
		if len(sh.shape) > 0 {
			begins, known = recordAxisState(p.file, sh.shape[0], p.unmountedRefs)
		}
		if !known {
			continue
		}
		if first == nil {
			first = &shapes[i]
		}
		if begins {
			withAxis = append(withAxis, sh.target)
		} else {
			without = append(without, sh.target)
		}
	}
	if first == nil {
		return nil, 0
	}
	if len(withAxis) > 0 && len(without) > 0 {
		return []recordFinding{{
			code: ErrorRecordAxisMisplaced,
			message: fmt.Sprintf(
				"Data-fed parameter '%s' has several record shapes that disagree about beginning with a record axis: param_to_var targets %v begin with one, %v do not",
				site.scoped, withAxis, without),
			details: map[string]any{"variable": site.varName, "targets_with_record_axis": withAxis, "targets_without_record_axis": without},
		}}, 0
	}
	count := 1
	if len(withAxis) > 0 {
		count = 2
	}
	var out []recordFinding
	if count == 2 && !sourceIsTimeVarying(source) {
		out = append(out, recordFinding{
			code: ErrorRecordAxisTimeInvariantSource,
			message: fmt.Sprintf(
				"Data-fed parameter '%s' receives two records (%s begins with a record axis) from data source '%s', which is time-invariant (it declares no temporal start) and so has no successor record",
				site.scoped, describeRecordShape(*first), site.rule.Source),
			details: map[string]any{"variable": site.varName, "source": site.rule.Source},
		})
	}
	if written := writtenRecordsPerSample(site.rule.From, source); written != nil && *written != count {
		out = append(out, recordFinding{
			code: ErrorRecordsPerSampleInvalid,
			message: fmt.Sprintf(
				"Data-fed parameter '%s' is written with records_per_sample %d, but %s gives it %d record(s): two exactly when the first entry is a record axis (an interval index set with \"records\": true)",
				site.scoped, *written, describeRecordShape(*first), count),
			details: map[string]any{"variable": site.varName, "written": *written, "records": count},
		})
	}
	return out, count
}

// validateRecordsPerSample checks, for every `update` rule of every model and
// reaction system, top-level and in inline subsystems at any depth, esm-spec
// §8.5.1: `records_per_sample_invalid` for `from.records_per_sample` on a rule
// that is not `data`, and, on a `data` rule, rules 2 and 3 and the agreement of
// a deprecated written count (recordShapeFindings), against every record shape
// the loaded document lets validation decide. What it cannot decide — a target
// arriving through a `coupling_import`, or an index set an unmounted `{ref}`
// could declare — is left to flatten (checkRecordShapesAfterImports).
func (s *structuralScan) validateRecordsPerSample() {
	pass := newRecordPass(s.file, s.file.Coupling, false)
	walkRecordsPerSampleSites(s.file, func(site recordsPerSampleSite) {
		rule := site.rule
		if rule.Kind != UpdateKindData {
			if rule.From.RecordsPerSample != nil {
				s.addErr(StructuralError{
					Path: site.path,
					Code: ErrorRecordsPerSampleInvalid,
					Message: fmt.Sprintf(
						"Parameter '%s' sets from.records_per_sample on a '%s' rule; only a 'data' rule names a source to read records from",
						site.scoped, rule.Kind),
					Details: map[string]any{"variable": site.varName, "kind": rule.Kind},
				})
			}
			return
		}
		source, ok := s.file.DataSources[rule.Source]
		if !ok {
			return // data_source_undefined reports it
		}
		findings, _ := pass.recordShapeFindings(site, &source)
		for _, f := range findings {
			s.addErr(StructuralError{Path: site.path, Code: f.code, Message: f.message, Details: f.details})
		}
	})
}

// checkRecordShapesAfterImports re-checks esm-spec §8.5.1 rules 2 and 3 and
// the agreement of a deprecated written count at flatten, against coupling,
// the sequence after `coupling_import` expansion, for every data-fed parameter
// at any depth. Structural validation could not see an imported edge, so this
// is where such a record shape is first decidable. A non-`data` rule carrying
// `from.records_per_sample` is validation's alone and is not judged here. It
// returns the first refusal, naming the rule pointer, and otherwise the number
// of records each data-fed parameter receives, keyed by its scoped name (the
// loader_fields count).
func checkRecordShapesAfterImports(file *ESMFile, coupling []CouplingEntry) (map[string]int, error) {
	counts := map[string]int{}
	pass := newRecordPass(file, coupling, true)
	var refusal error
	walkRecordsPerSampleSites(file, func(site recordsPerSampleSite) {
		if refusal != nil || site.rule.Kind != UpdateKindData {
			return
		}
		source, ok := file.DataSources[site.rule.Source]
		if !ok {
			return
		}
		findings, count := pass.recordShapeFindings(site, &source)
		if len(findings) > 0 {
			refusal = &ExpressionTemplateError{
				Code:    findings[0].code,
				Message: fmt.Sprintf("%s: %s", site.path, findings[0].message),
				Path:    site.path,
			}
			return
		}
		if count == 0 {
			count = 1
		}
		counts[site.scoped] = count
	})
	if refusal != nil {
		return nil, refusal
	}
	return counts, nil
}

// rawUpdateSites appends the pointer of every rule of the raw `update` value
// of the declaration at varPath that writes `from.records_per_sample`.
func rawUpdateSites(update any, varPath string, out []string) []string {
	written := func(rule any) bool {
		r, _ := rule.(map[string]any)
		from, _ := r["from"].(map[string]any)
		_, ok := from["records_per_sample"]
		return ok
	}
	if rules, ok := update.([]any); ok {
		for i, rule := range rules {
			if written(rule) {
				out = append(out, fmt.Sprintf("%s/update/%d/from/records_per_sample", varPath, i))
			}
		}
	} else if written(update) {
		out = append(out, varPath+"/update/from/records_per_sample")
	}
	return out
}

// rawSubsystemSites scans raw subsystem raw, and its own subsystems at any
// depth, for the deprecated `from.records_per_sample` without decoding it.
func rawSubsystemSites(raw any, table, basePath string, out []string) []string {
	node, ok := raw.(map[string]any)
	if !ok {
		return out
	}
	if _, isRef := node["ref"]; isRef {
		return out
	}
	vars, _ := node[table].(map[string]any)
	for name, decl := range vars {
		d, _ := decl.(map[string]any)
		if update, ok := d["update"]; ok {
			out = rawUpdateSites(update, basePath+"/"+table+"/"+name, out)
		}
	}
	subs, _ := node["subsystems"].(map[string]any)
	for name, sub := range subs {
		out = rawSubsystemSites(sub, table, basePath+"/subsystems/"+escapeJSONPointerSegment(name), out)
	}
	return out
}

// typedUpdateSites appends the pointer of every rule of a decoded `update`
// that writes `from.records_per_sample`.
func typedUpdateSites(update any, varPath string, out []string) []string {
	_, isArray := update.([]ParameterUpdate)
	for i, rule := range updateSpecRules(update) {
		if rule.From == nil || rule.From.RecordsPerSample == nil {
			continue
		}
		if isArray {
			out = append(out, fmt.Sprintf("%s/update/%d/from/records_per_sample", varPath, i))
		} else {
			out = append(out, varPath+"/update/from/records_per_sample")
		}
	}
	return out
}

// DeprecatedRecordsPerSampleSites lists, sorted, the JSON pointers at which a
// loaded document writes the deprecated `records_per_sample` (esm-spec §8.3,
// §8.5.1; removed at esm 3.0.0): `/data_sources/<S>/temporal/records_per_sample`,
// `/models/<M>[/subsystems/<S>…]/variables/<v>/update[/<i>]/from/records_per_sample`
// and
// `/reaction_systems/<R>[/subsystems/<S>…]/parameters/<p>/update[/<i>]/from/records_per_sample`
// (`/<i>` only for an array-form update). These are the places the load-time
// `deprecated_records_per_sample` warning names. It runs on every load, so a
// subsystem is scanned as raw JSON for the key, never decoded.
func DeprecatedRecordsPerSampleSites(file *ESMFile) []string {
	if file == nil {
		return nil
	}
	var out []string
	for name, source := range file.DataSources {
		if source.Temporal != nil && source.Temporal.RecordsPerSample != nil {
			out = append(out, "/data_sources/"+escapeJSONPointerSegment(name)+"/temporal/records_per_sample")
		}
	}
	for modelName, model := range file.Models {
		basePath := "/models/" + escapeJSONPointerSegment(modelName)
		for varName, v := range model.Variables {
			out = typedUpdateSites(v.Update, basePath+"/variables/"+escapeJSONPointerSegment(varName), out)
		}
		for name, sub := range model.Subsystems {
			out = rawSubsystemSites(sub, "variables", basePath+"/subsystems/"+escapeJSONPointerSegment(name), out)
		}
	}
	for rsName, rs := range file.ReactionSystems {
		basePath := "/reaction_systems/" + escapeJSONPointerSegment(rsName)
		for pName, p := range rs.Parameters {
			out = typedUpdateSites(p.Update, basePath+"/parameters/"+escapeJSONPointerSegment(pName), out)
		}
		for name, sub := range rs.Subsystems {
			out = rawSubsystemSites(sub, "parameters", basePath+"/subsystems/"+escapeJSONPointerSegment(name), out)
		}
	}
	sort.Strings(out)
	return out
}

// warnDeprecatedRecordsPerSample emits the one `deprecated_records_per_sample`
// load warning (CONFORMANCE_SPEC `deprecated_records_per_sample`) when file
// writes the deprecated field anywhere. Called once, by each top-level load
// entry point, after refs are mounted.
func warnDeprecatedRecordsPerSample(file *ESMFile) {
	sites := DeprecatedRecordsPerSampleSites(file)
	if len(sites) == 0 {
		return
	}
	fmt.Fprintf(os.Stderr,
		"warning: %s: `records_per_sample` is deprecated and is removed at esm 3.0.0; "+
			"the number of records a data-fed parameter receives is said by its record shape, "+
			"two when its first axis is an interval index set with \"records\": true (esm-spec §8.5.1). "+
			"Written at: %s.\n", codeDeprecatedRecordsPerSample, strings.Join(sites, ", "))
}

// reservedDeclarationNames maps every name a declaration map may NOT spell to
// the reason it is reserved (esm-spec §4.9.1.1).
//
// Two symbols, both GLOBALLY scoped: the document's independent variable and
// the §6.4 operator placeholder. Exactly the pair creditIndependentVariable and
// the `_var` concession put into scope ahead of the declaration maps, and the
// same set the sibling `reserved_index_symbol` binder rule uses — §4.9.1.1 is
// its normative home, so the two rules cannot drift apart. (That sibling rule
// is currently implemented only in the Rust binding; this one is in all five.)
//
// Spatial coordinate names are deliberately NOT here: they are coordinates only
// in a coordinate position (§11.4), and tests/valid/units_dimensional_analysis.esm
// declares `x` as an ordinary position variable.
func (s *structuralScan) reservedDeclarationNames() map[string]string {
	indep := s.indep
	if indep == "" {
		indep = DefaultIndepVar
	}
	return map[string]string{
		indep:                  "independent_variable",
		operatorPlaceholderVar: "operator_placeholder",
	}
}

// validateReservedDeclarationNames emits `reserved_variable_name` for every key
// of one declaration map spelled with a globally-scoped name.
//
// The declaration does not shadow the implicit symbol — the implicit symbol
// shadows it, so every reader of the name silently receives the simulation
// clock (or the operand placeholder) instead of the declared quantity. It is a
// free function rather than a method because Go methods cannot take type
// parameters, and the three declaration maps hold three different value types.
func validateReservedDeclarationNames[V any](
	s *structuralScan, decls map[string]V, containerPath, owner, kind string,
) {
	reserved := s.reservedDeclarationNames()
	for _, name := range sortedKeys(decls) {
		why, ok := reserved[name]
		if !ok {
			continue
		}
		role := "the document's independent variable"
		if why == "operator_placeholder" {
			role = "the operator-model placeholder"
		}
		s.addErr(StructuralError{
			Path: fmt.Sprintf("%s/%s", containerPath, name),
			Code: ErrorReservedVariableName,
			Message: fmt.Sprintf("%s declares a %s named '%s', which is %s",
				owner, kind, name, role),
			Details: map[string]any{
				"name":        name,
				"reserved_as": why,
			},
		})
	}
}

// validateReservedSubsystemNames applies the §4.9.1.1 rule to every INLINE
// subsystem of a model, recursively.
//
// A subsystem is a model, so its `variables` map declares symbols of the
// assembled system exactly as the parent's does; the reported failure in issue
// #200 was a subsystem mount. `Model.Subsystems` is `map[string]any` because an
// entry may also be an unresolved `{"ref": …}` — which carries no `variables`
// key and so contributes nothing — so the walk is over raw decoded JSON.
func validateReservedSubsystemNames(s *structuralScan, subsystems map[string]any, basePath string) {
	for _, name := range sortedKeys(subsystems) {
		sub, ok := subsystems[name].(map[string]any)
		if !ok {
			continue
		}
		subPath := fmt.Sprintf("%s/%s", basePath, name)
		if vars, ok := sub["variables"].(map[string]any); ok {
			validateReservedDeclarationNames(s, vars, subPath+"/variables",
				fmt.Sprintf("Model '%s'", name), "variable")
		}
		if nested, ok := sub["subsystems"].(map[string]any); ok {
			validateReservedSubsystemNames(s, nested, subPath+"/subsystems")
		}
	}
}

// declarationKeyErrors checks every key of one declaration map against the
// two rules on a walked key (esm-spec §4.9.1.3, §4.9.1.6): a key containing `.`
// is `dotted_declaration_key`, an empty key is `empty_declaration_key`, each at
// the key's pointer (`/models/` for an empty model key). kind names the map's
// entries in the message ("Model", "Variable", ...).
//
// The sibling of validateReservedDeclarationNames, and a free function for the
// same reason: Go methods cannot take type parameters, and the maps it is
// handed hold typed declarations or raw decoded JSON.
func declarationKeyErrors[V any](decls map[string]V, containerPath, kind string) []StructuralError {
	var errs []StructuralError
	for _, name := range sortedKeys(decls) {
		var code, message string
		switch {
		case name == "":
			code = ErrorEmptyDeclarationKey
			message = fmt.Sprintf("%s key is empty, which is not a usable scoped path segment", kind)
		case strings.Contains(name, "."):
			code = ErrorDottedDeclarationKey
			message = fmt.Sprintf("%s key '%s' contains '.', which a scoped reference cannot reach", kind, name)
		default:
			continue
		}
		errs = append(errs, StructuralError{
			Path:    containerPath + "/" + escapeJSONPointerSegment(name),
			Code:    code,
			Message: message,
			Details: map[string]any{"name": name},
		})
	}
	return errs
}

// componentKeyErrors applies declarationKeyErrors to one component held as raw
// decoded JSON — a model or a reaction system, top-level or an inline
// subsystem — and to its inline subsystems at any depth. An unresolved
// `{"ref": …}` subsystem carries none of these maps and contributes nothing.
func componentKeyErrors(comp map[string]any, path string) []StructuralError {
	var errs []StructuralError
	for _, field := range []struct{ key, kind string }{
		{"variables", "Variable"}, {"species", "Species"}, {"parameters", "Parameter"},
	} {
		if decls, ok := comp[field.key].(map[string]any); ok {
			errs = append(errs, declarationKeyErrors(decls, path+"/"+field.key, field.kind)...)
		}
	}
	if subs, ok := comp["subsystems"].(map[string]any); ok {
		errs = append(errs, subsystemKeyErrors(subs, path+"/subsystems")...)
	}
	return errs
}

// subsystemKeyErrors checks a `subsystems` map's keys and walks each inline
// entry (componentKeyErrors).
func subsystemKeyErrors(subs map[string]any, path string) []StructuralError {
	errs := declarationKeyErrors(subs, path, "Subsystem")
	for _, name := range sortedKeys(subs) {
		if sub, ok := subs[name].(map[string]any); ok {
			errs = append(errs, componentKeyErrors(sub, path+"/"+escapeJSONPointerSegment(name))...)
		}
	}
	return errs
}

// independentVariableErrors emits `dotted_independent_variable` at
// `/domain/independent_variable` when the document's independent variable
// contains `.` (esm-spec §4.9.1.5): every flat name of a declared variable
// contains a `.`, so a dotted time symbol could spell one of them.
func independentVariableErrors(name string) []StructuralError {
	if !strings.Contains(name, ".") {
		return nil
	}
	return []StructuralError{{
		Path:    "/domain/independent_variable",
		Code:    ErrorDottedIndependentVariable,
		Message: fmt.Sprintf("Independent variable '%s' contains '.', which a flat variable name can spell", name),
		Details: map[string]any{"name": name},
	}}
}

// rawNameErrors applies the name rules of esm-spec §4.9.1.3, §4.9.1.5 and
// §4.9.1.6 to a document held as raw decoded JSON. It is what a load refuses
// with, and what ValidateText reports for a document the schema refuses: the
// schema's `ComponentKey` and `independent_variable` patterns catch the same
// names, but the pinned finding is this structural one at the name's pointer.
func rawNameErrors(view map[string]any) []StructuralError {
	var errs []StructuralError
	if domain, ok := view["domain"].(map[string]any); ok {
		if iv, ok := domain["independent_variable"].(string); ok {
			errs = append(errs, independentVariableErrors(iv)...)
		}
	}
	for _, section := range []struct{ key, kind string }{
		{"models", "Model"}, {"reaction_systems", "Reaction system"},
	} {
		comps, ok := view[section.key].(map[string]any)
		if !ok {
			continue
		}
		errs = append(errs, declarationKeyErrors(comps, "/"+section.key, section.kind)...)
		for _, name := range sortedKeys(comps) {
			if comp, ok := comps[name].(map[string]any); ok {
				errs = append(errs, componentKeyErrors(comp, "/"+section.key+"/"+escapeJSONPointerSegment(name))...)
			}
		}
	}
	if roles, ok := view["coupling_roles"].(map[string]any); ok {
		errs = append(errs, declarationKeyErrors(roles, "/coupling_roles", "Coupling role")...)
	}
	return errs
}

// fileNameErrors is rawNameErrors over a parsed document. A document loaded
// from text never has such a name (load refuses it), so this guards one built
// or edited in code. Subsystems are held as raw JSON and go through the same
// walk.
func fileNameErrors(file *ESMFile) []StructuralError {
	var errs []StructuralError
	if file.Domain != nil && file.Domain.IndependentVariable != nil {
		errs = independentVariableErrors(*file.Domain.IndependentVariable)
	}
	errs = append(errs, declarationKeyErrors(file.Models, "/models", "Model")...)
	for _, name := range sortedKeys(file.Models) {
		model := file.Models[name]
		path := "/models/" + escapeJSONPointerSegment(name)
		errs = append(errs, declarationKeyErrors(model.Variables, path+"/variables", "Variable")...)
		errs = append(errs, subsystemKeyErrors(model.Subsystems, path+"/subsystems")...)
	}
	errs = append(errs, declarationKeyErrors(file.ReactionSystems, "/reaction_systems", "Reaction system")...)
	for _, name := range sortedKeys(file.ReactionSystems) {
		system := file.ReactionSystems[name]
		path := "/reaction_systems/" + escapeJSONPointerSegment(name)
		errs = append(errs, declarationKeyErrors(system.Species, path+"/species", "Species")...)
		errs = append(errs, declarationKeyErrors(system.Parameters, path+"/parameters", "Parameter")...)
		errs = append(errs, subsystemKeyErrors(system.Subsystems, path+"/subsystems")...)
	}
	return append(errs, declarationKeyErrors(file.CouplingRoles, "/coupling_roles", "Coupling role")...)
}

// nameRuleSections is the esm-spec section each name-rule code cites in a
// refusal.
var nameRuleSections = map[string]string{
	ErrorDottedDeclarationKey:      "§4.9.1.3",
	ErrorDottedIndependentVariable: "§4.9.1.5",
	ErrorEmptyDeclarationKey:       "§4.9.1.6",
}

// nameRuleError is the refusal a load or a flatten makes for rawNameErrors /
// fileNameErrors findings: the first finding's code and pointer, every
// finding's message, or nil when there is none.
func nameRuleError(errs []StructuralError) error {
	if len(errs) == 0 {
		return nil
	}
	msgs := make([]string, len(errs))
	for i, e := range errs {
		msgs[i] = e.Path + ": " + e.Message
	}
	return &ExpressionTemplateError{
		Code:    errs[0].Code,
		Message: strings.Join(msgs, "; ") + " (esm-spec " + nameRuleSections[errs[0].Code] + ")",
		Path:    errs[0].Path,
	}
}

// duplicateComponentKeyErrors emits `duplicate_component_key` for every key
// present in both the top-level `models` and `reaction_systems` maps (esm-spec
// §4.9.1.4), at the reaction system's pointer. The first segment of a scoped
// reference is looked up in either map, so a shared key leaves `X.c`
// ambiguous. Generic, like dottedKeyErrors, so the load-time check over raw
// decoded JSON and the check over a parsed document share it.
func duplicateComponentKeyErrors[M, R any](models map[string]M, systems map[string]R) []StructuralError {
	if len(models) == 0 || len(systems) == 0 {
		return nil
	}
	var shared []string
	for name := range systems {
		if _, ok := models[name]; ok {
			shared = append(shared, name)
		}
	}
	sort.Strings(shared)
	var errs []StructuralError
	for _, name := range shared {
		errs = append(errs, StructuralError{
			Path: "/reaction_systems/" + escapeJSONPointerSegment(name),
			Code: ErrorDuplicateComponentKey,
			Message: fmt.Sprintf("Reaction system key '%s' is also a model key; top-level models "+
				"and reaction systems share one namespace", name),
			Details: map[string]any{"name": name},
		})
	}
	return errs
}

// duplicateComponentKeyError is the first duplicateComponentKeyErrors finding
// as the error a load or flatten refuses with, or nil when there is none.
func duplicateComponentKeyError[M, R any](models map[string]M, systems map[string]R) error {
	return firstDuplicateComponentKeyError(duplicateComponentKeyErrors(models, systems))
}

func rawDuplicateComponentKeyErrors(view map[string]any) []StructuralError {
	models, _ := view["models"].(map[string]any)
	systems, _ := view["reaction_systems"].(map[string]any)
	return duplicateComponentKeyErrors(models, systems)
}

func firstDuplicateComponentKeyError(errs []StructuralError) error {
	if len(errs) == 0 {
		return nil
	}
	return withETPath(newETErr(ErrorDuplicateComponentKey, errs[0].Message+" (esm-spec §4.9.1.4)"), errs[0].Path)
}

// validateArrayDefaults checks every variable of a model whose `default` is
// inline array data (esm-spec §6.3), then walks the model's inline subsystems:
// with no `shape` it is `array_default_without_shape`, and with one the data
// must match it (`inline_array_shape_mismatch`, checkInlineArrayShape).
//
// Inline array data is a SHAPED variable's value: its nesting is matched against
// the declared shape, so with no shape (omitted, null or empty) there is nothing
// for the array to fill and no scalar reading of it. decode.go keeps any array
// `default` as nested []any, which is what this looks for.
func validateArrayDefaults(s *structuralScan, model *Model, basePath, component string) {
	for _, name := range sortedKeys(model.Variables) {
		v := model.Variables[name]
		s.checkArrayDefault(v.Default, v.Dims(), basePath, component, name, fmt.Sprint(v.Type))
	}
	validateArrayDefaultSubsystems(s, model.Subsystems, basePath+"/subsystems", component)
}

// validateArrayDefaultSubsystems applies validateArrayDefaults to every INLINE
// subsystem, recursively. Subsystems are held as raw decoded JSON (an entry may
// be an unresolved `{"ref": …}`, which has no `variables`).
func validateArrayDefaultSubsystems(s *structuralScan, subsystems map[string]any, basePath, parent string) {
	for _, name := range sortedKeys(subsystems) {
		sub, ok := subsystems[name].(map[string]any)
		if !ok {
			continue
		}
		subPath := fmt.Sprintf("%s/%s", basePath, name)
		if vars, ok := sub["variables"].(map[string]any); ok {
			for _, vname := range sortedKeys(vars) {
				v, ok := vars[vname].(map[string]any)
				if !ok {
					continue
				}
				var shape []string
				if axes, ok := v["shape"].([]any); ok {
					for _, axis := range axes {
						if axisName, ok := axis.(string); ok {
							shape = append(shape, axisName)
						}
					}
				}
				varType, _ := v["type"].(string)
				s.checkArrayDefault(v["default"], shape, subPath, scopedName(parent, name), vname, varType)
			}
		}
		if nested, ok := sub["subsystems"].(map[string]any); ok {
			validateArrayDefaultSubsystems(s, nested, subPath+"/subsystems", scopedName(parent, name))
		}
	}
}

// checkArrayDefault checks one variable's `default` when it is inline array data.
func (s *structuralScan) checkArrayDefault(value any, shape []string, modelPath, component, name, varType string) {
	data, isArray := value.([]any)
	switch {
	case !isArray:
	case len(shape) == 0:
		s.addArrayDefaultWithoutShape(modelPath, component, name, varType)
	default:
		s.checkInlineArrayShape(data, shape, name, fmt.Sprintf("Variable '%s'", scopedName(component, name)),
			fmt.Sprintf("%s/variables/%s/default", modelPath, escapeJSONPointerSegment(name)), "§6.3")
	}
}

// addArrayDefaultWithoutShape records one `array_default_without_shape` finding,
// pointing at the offending `default` field.
func (s *structuralScan) addArrayDefaultWithoutShape(modelPath, component, name, varType string) {
	s.addErr(StructuralError{
		Path: fmt.Sprintf("%s/variables/%s/default", modelPath, escapeJSONPointerSegment(name)),
		Code: ErrorArrayDefaultWithoutShape,
		Message: fmt.Sprintf("Variable '%s' has inline array data as its default but declares "+
			"no shape; inline array data is a shaped variable's value (esm-spec §6.3)", scopedName(component, name)),
		Details: map[string]any{
			"variable":      name,
			"variable_type": varType,
		},
	})
}

// countDerivatives returns, per variable, how many time derivatives of it an
// expression carries. It walks EVERY expression-bearing field (the shared
// field-preserving walk), so it finds the `D` an array-form equation hides in an
// aggregate's `expr`, not just a `D` at the root of `args`. Mirrors TS
// countDerivatives (validate/expr-utils.ts).
//
// Only STRUCTURAL time derivatives count; a SPATIAL `D` (a `wrt` naming a
// coordinate) is a rewrite target, not an ODE. The axis is the literal `t`
// (esm-spec §4.2), read through the shared derivativeIsTemporal so this check,
// the classifier and the DAE contract cannot answer it differently — this site
// used to resolve it against `domain.independent_variable` instead
// (EarthSciAST#407).
func countDerivatives(expr Expression) map[string]int {
	derivatives := map[string]int{}

	var walk func(Expression)
	walk = func(e Expression) {
		node, ok := asExprNode(e)
		if !ok {
			return
		}
		if len(node.Args) > 0 && derivativeIsTemporal(node) {
			if target := extractVariableFromLHS(node.Args[0]); target != "" {
				derivatives[target]++
			}
		}
		_, _ = mapExprChildren(node, func(child Expression) (Expression, error) {
			walk(child)
			return child, nil
		})
	}
	walk(expr)

	return derivatives
}

// reactionScope is what an expression of a reaction system, at any depth, may
// name bare: its own species and parameters, plus the document-scoped names a
// model's scope also has (see validateModelReferences). systemName is the
// system's scoped name.
func (s *structuralScan) reactionScope(systemName string, system *ReactionSystem) referenceScope {
	// Combined names available to rate expressions (species + parameters, plus
	// the document-scoped `index_sets` names — see validateModel).
	allVars := make(map[string]bool)
	for name := range system.Species {
		allVars[name] = true
	}
	for name := range system.Parameters {
		allVars[name] = true
	}
	s.creditIndexSetNames(allVars)
	s.creditIndependentVariable(allVars)
	s.creditCoordinateNames(allVars)
	root, _, _ := strings.Cut(systemName, ".")
	s.creditCallbackVariables(allVars, root)
	return referenceScope{names: allVars}
}

// validateReactionReferences checks the references in a reaction system's rates
// and constraint equations, read in the scope of the system (esm-spec §4.6,
// §4.9.5). Flatten runs the same walk (unresolvedReferenceError), so the two
// refuse the same names.
//
// A rate may name a species or parameter of the system, or reach another
// component by a scoped reference; a bare name it does not declare is
// `undefined_parameter`. A constraint equation is the same site as a model's
// equation, so there it is `undefined_variable`.
func (s *structuralScan) validateReactionReferences(systemName string, system *ReactionSystem, basePath string) {
	scope := s.reactionScope(systemName, system)
	for i, reaction := range system.Reactions {
		s.withUndefinedCode(ErrorUndefinedParameter, func() {
			s.validateExpressionVariables(reaction.Rate, scope, fmt.Sprintf("%s/reactions/%d/rate", basePath, i), systemName)
		})
	}
	for i, eq := range system.ConstraintEquations {
		s.validateEquationRefs(eq, scope, fmt.Sprintf("%s/constraint_equations/%d", basePath, i), systemName)
	}
}

// forEachReactionSubsystem calls visit for each inline subsystem of a reaction
// system, with its scoped name and JSON pointer, in key order.
func forEachReactionSubsystem(systemName string, system *ReactionSystem, basePath string, visit func(name string, sub *ReactionSystem, path string)) {
	for _, key := range sortedKeys(system.Subsystems) {
		if sub, ok := decodeSubsystemAs[ReactionSystem](system.Subsystems[key]); ok {
			visit(systemName+"."+key, &sub, basePath+"/subsystems/"+escapeJSONPointerSegment(key))
		}
	}
}

// validateReactionSystem checks the structural rules of a reaction system, whose
// scoped name is systemName, and of its inline subsystems.
func (s *structuralScan) validateReactionSystem(systemName string, system *ReactionSystem, basePath string) {
	allSpecies := make(map[string]bool)
	for speciesName := range system.Species {
		allSpecies[speciesName] = true
	}
	scope := s.reactionScope(systemName, system)

	// esm-spec §4.9.1.1, the same rule as for a model's `variables`: a species
	// and a reaction parameter become symbols of the derived ODE system exactly
	// as a `variables` entry does (§7.4), so all three declaration maps collide
	// with the globally-scoped names identically.
	owner := fmt.Sprintf("Reaction system '%s'", systemName)
	validateReservedDeclarationNames(s, system.Species, basePath+"/species", owner, "species")
	validateReservedDeclarationNames(s, system.Parameters, basePath+"/parameters", owner, "parameter")

	for i, reaction := range system.Reactions {
		reactionPath := fmt.Sprintf("%s/reactions/%d", basePath, i)

		// A reaction with neither substrates nor products carries no mass
		// transfer and is rejected.
		if len(reaction.Substrates) == 0 && len(reaction.Products) == 0 {
			s.addErr(StructuralError{
				Path:    reactionPath,
				Code:    ErrorNullReaction,
				Message: "Reaction has no substrates and no products",
				Details: map[string]any{
					"reaction_index": i,
					"system":         systemName,
				},
			})
		}

		// Legacy-only warnings: duplicate substrate/product species. These have
		// no code-bearing representation and are surfaced only on the legacy
		// (message-oriented) validation surface.
		s.reportDuplicateSpecies(reaction.Substrates, "substrates", reactionPath, systemName)
		s.reportDuplicateSpecies(reaction.Products, "products", reactionPath, systemName)

		for j, substrate := range reaction.Substrates {
			if !allSpecies[substrate.Species] {
				s.addErr(StructuralError{
					Path:    fmt.Sprintf("%s/substrates/%d/species", reactionPath, j),
					Code:    ErrorUndefinedSpecies,
					Message: fmt.Sprintf("Undefined species '%s' in reaction substrate", s.qualifiedName(systemName, substrate.Species)),
					Details: map[string]any{
						"species":         substrate.Species,
						"system":          systemName,
						"reaction_index":  i,
						"substrate_index": j,
					},
				})
			}
		}
		for j, product := range reaction.Products {
			if !allSpecies[product.Species] {
				s.addErr(StructuralError{
					Path:    fmt.Sprintf("%s/products/%d/species", reactionPath, j),
					Code:    ErrorUndefinedSpecies,
					Message: fmt.Sprintf("Undefined species '%s' in reaction product", s.qualifiedName(systemName, product.Species)),
					Details: map[string]any{
						"species":        product.Species,
						"system":         systemName,
						"reaction_index": i,
						"product_index":  j,
					},
				})
			}
		}
	}

	s.validateReactionReferences(systemName, system, basePath)

	// A reaction system's EVENTS and inline TESTS are reference sites over its
	// species + parameters, the same sites as a model's.
	// A reaction system has no `variables` map, so there is no parameter for an
	// affect to write and `event_affects_parameter` cannot arise here; the nil
	// model turns that check off while leaving reference integrity on.
	for i, event := range system.DiscreteEvents {
		event := event
		eventPath := fmt.Sprintf("%s/discrete_events/%d", basePath, i)
		s.validateDiscreteEvent(&event, scope, eventPath, nil, systemName)
	}
	for i, event := range system.ContinuousEvents {
		event := event
		s.validateContinuousEvent(&event, scope,
			fmt.Sprintf("%s/continuous_events/%d", basePath, i), nil, systemName)
	}
	s.validateTestRefs(system.Tests, scope, basePath, systemName)

	// v0.8.0 §11.4.1: an `ic` equation MUST NOT appear inside a reaction
	// system's `constraint_equations`. A reaction system has no `equations`
	// field and hosts no ICs — a species' initial value is its scalar
	// `species.default`, or a scoped-reference `ic` equation in a MODEL. The
	// document is schema-valid (`constraint_equations` is an array of Equation
	// and `ic` is a legal op) but is rejected here structurally.
	for i, eq := range system.ConstraintEquations {
		// An initialization equation: one that mentions `ic` anywhere (§11.4).
		ics := icArgsOf(eq.RHS, icArgsOf(eq.LHS, nil))
		if len(ics) == 0 {
			continue
		}
		species := ""
		if len(ics[0]) > 0 {
			if sp, ok := ics[0][0].(string); ok {
				species = sp
			}
		}
		s.addErr(StructuralError{
			Path: fmt.Sprintf("%s/constraint_equations/%d", basePath, i),
			Code: ErrorICInReactionSystem,
			Message: "ic equation not allowed in a reaction system; a reaction system has no equations " +
				"field and hosts no ic equations (ICs are model-hosted: species.default, or a " +
				"scoped-reference ic equation in a model, spec §11.4.1)",
			Details: map[string]any{
				"system":                    systemName,
				"species":                   species,
				"constraint_equation_index": i,
			},
		})
	}
	forEachReactionSubsystem(systemName, system, basePath, s.validateReactionSystem)
}

// reportDuplicateSpecies records a warning-level StructuralError for each
// species that appears more than once in a substrate/product list. side is
// "substrates" or "products". The finding is advisory — it does not invalidate
// the document — and is surfaced on both validation surfaces.
func (s *structuralScan) reportDuplicateSpecies(entries []SubstrateProduct, side, reactionPath, systemName string) {
	seen := make(map[string]int)
	for i, entry := range entries {
		if first, exists := seen[entry.Species]; exists {
			s.addWarning(
				CodeDuplicateReactionSpecies,
				fmt.Sprintf("%s/%s", reactionPath, side),
				fmt.Sprintf("Species '%s' appears multiple times in %s (positions %d and %d)", s.qualifiedName(systemName, entry.Species), side, first, i),
				map[string]any{"species": entry.Species, "side": side, "positions": []int{first, i}},
			)
		}
		seen[entry.Species] = i
	}
}

// validateCouplingReferences validates that coupling entries reference declared systems.
func (s *structuralScan) validateCouplingReferences() {
	allSystems := couplableSystemNames(s.file)

	for i, coupling := range s.file.Coupling {
		basePath := fmt.Sprintf("/coupling/%d", i)

		switch c := coupling.(type) {
		case OperatorComposeCoupling:
			s.validateCouplingSystems(c.Systems[:], allSystems, basePath, "operator_compose", i)
			s.validateTranslateEndpoints(c, basePath, i)
		case CouplingCouple:
			s.validateCouplingSystems(c.Systems[:], allSystems, basePath, "couple", i)
			// A CONNECTOR EQUATION's `expression` is the flux/transfer law of the
			// couple — an expression over FULLY QUALIFIED references into the coupled
			// systems (§4.6). It was never reference-checked, so a connector naming a
			// variable that does not exist in either system was accepted.
			for j, ceq := range c.Connector.Equations {
				if ceq.Expression == nil {
					continue
				}
				s.validateExpressionVariables(ceq.Expression, s.couplingScope(),
					fmt.Sprintf("%s/connector/equations/%d/expression", basePath, j), "")
			}
		case VariableMapCoupling:
			// from/to are scoped references ("System.var", or a deeper
			// "Model.Subsystem.var") — see validateCouplingEndpoint.
			s.validateCouplingEndpoint(c.From, allSystems, fmt.Sprintf("%s/from", basePath), "from", i)
			s.validateCouplingEndpoint(c.To, allSystems, fmt.Sprintf("%s/to", basePath), "to", i)
			// `transform` is a UNION: the legacy string KIND ("param_to_var") — which
			// is a transform name, not a reference, and must not be read as one — or
			// the widened Expression form, which names variables and must be checked.
			if c.TransformIsExpression() {
				s.validateExpressionVariables(c.Transform, s.couplingScope(),
					fmt.Sprintf("%s/transform", basePath), "")
			}
			// F-6 domain_unit_mismatch: an identity mapping between two variables
			// whose declared units differ is invalid (esm-spec §4.7.6). See
			// validate_static_checks.go.
			s.checkVariableMapUnits(c, basePath, i)
		case OperatorApplyCoupling:
			// `operator_apply` was removed in v0.3.0 along with the top-level
			// `operators` block. Surface a structural error if a v0.2.x file
			// reaches this validator via direct unmarshaling.
			s.addErr(StructuralError{
				Path:    fmt.Sprintf("%s/operator", basePath),
				Code:    ErrorUndefinedOperator,
				Message: fmt.Sprintf("'operator_apply' coupling has been removed (v0.3.0); referenced operator '%s'", c.Operator),
				Details: map[string]any{
					"operator":       c.Operator,
					"coupling_type":  "operator_apply",
					"coupling_index": i,
				},
			})
		case CallbackCoupling:
			// Validated by schema; no additional structural checks needed.
		case EventCoupling:
			// A CROSS-SYSTEM event may affect UNKNOWNS ONLY, exactly as a
			// model-local one may (esm-spec §5.4). The target is a scoped
			// reference, so the owning component has to be resolved first.
			for j, affect := range c.Affects {
				s.validateCouplingEventAffectsUnknown(affect.LHS,
					fmt.Sprintf("%s/affects/%d", basePath, j), c.EventType)
			}
			for j, affect := range c.AffectNeg {
				s.validateCouplingEventAffectsUnknown(affect.LHS,
					fmt.Sprintf("%s/affect_neg/%d", basePath, j), c.EventType)
			}
		}
	}
}

// validateImportedCouplingEdges validates the edges each `coupling_import`
// expands to (esm-spec §10.10.3).
//
// validateCouplingReferences walks the SOURCE `coupling` slice, where an import
// is still `{type, ref, bind}` and its edges do not exist, so a mis-bind — a
// structurally complete `bind` that points a role at a component lacking a
// variable the library references — used to pass Validate and surface only at
// flatten. Here each import is expanded on its own, against the base the loader
// recorded on the document, and its edges go through the same scoped-reference
// check as a hand-authored edge. A finding is re-pointed at the import entry and
// names the library, the role and the bound component. An import that cannot be
// expanded at all (a missing library, an unbound role, ...) is left to flatten,
// which owns those §10.11 diagnostics.
func (s *structuralScan) validateImportedCouplingEdges() {
	// Expanding reads the library from disk; without the base the loader
	// recorded on the document, the ref would resolve against the working
	// directory, so a document with no known location is left to flatten.
	if s.file == nil || s.file.couplingImportBase == "" {
		return
	}
	allSystems := couplableSystemNames(s.file)
	for i, entry := range s.file.Coupling {
		imp, ok := entry.(CouplingImport)
		if !ok {
			continue
		}
		single := *s.file
		single.Coupling = []CouplingEntry{entry}
		edges, err := expandCouplingImports(&single, CouplingImportOptions{})
		if err != nil || len(edges) == 0 {
			continue
		}
		sub := &structuralScan{file: s.file, indep: s.indep, coupled: s.coupled, coords: s.coords}
		for _, edge := range edges {
			switch edge := edge.(type) {
			case VariableMapCoupling:
				sub.validateCouplingEndpoint(edge.From, allSystems, "", "from", i)
				sub.validateCouplingEndpoint(edge.To, allSystems, "", "to", i)
			case OperatorComposeCoupling:
				if len(edge.Translate) != 0 {
					sub.scopedNames = s.scopedNameIndex()
					sub.validateTranslateEndpoints(edge, "", i)
				}
			}
		}
		if len(sub.errors) == 0 {
			continue
		}
		rolesByComponent := make(map[string][]string)
		for role, component := range imp.Bind {
			rolesByComponent[component] = append(rolesByComponent[component], role)
		}
		roleLabels := make(map[string]string)
		for _, se := range sub.errors {
			if se.Code != ErrorUnresolvedScopedRef {
				continue
			}
			ref, _ := se.Details["reference"].(string)
			component := boundComponentFor(rolesByComponent, ref)
			role, labeled := roleLabels[component]
			if roles, bound := rolesByComponent[component]; bound && !labeled {
				sort.Strings(roles)
				role = strings.Join(roles, ", ")
				roleLabels[component] = role
			}
			se.Path = fmt.Sprintf("/coupling/%d", i)
			se.Message = fmt.Sprintf("coupling_import '%s' binds role '%s' to '%s', which does not provide '%s' referenced by the library: %s",
				imp.Ref, role, component, ref, se.Message)
			details := map[string]any{}
			for k, v := range se.Details {
				details[k] = v
			}
			details["coupling_import"] = imp.Ref
			details["role"] = role
			details["bound_component"] = component
			se.Details = details
			s.addErr(se)
		}
	}
}

// boundComponentFor names the component a `bind` points a role at for `ref`.
// A bind value may be a dotted subsystem path (`Parent.Child`,
// esm-spec §10.10.1), so the LONGEST bound component that prefixes the reference
// wins; a reference no bind covers falls back to its own head segment.
func boundComponentFor(rolesByComponent map[string][]string, ref string) string {
	component := ref
	for component != "" {
		if _, ok := rolesByComponent[component]; ok {
			break
		}
		dot := strings.LastIndexByte(component, '.')
		if dot < 0 {
			break
		}
		component = component[:dot]
	}
	return component
}

// validateCouplingEventAffectsUnknown reports `event_affects_parameter` for a
// CROSS-SYSTEM event whose affect target is a parameter (esm-spec §5.4). The
// target is a dotted scoped reference (`ChemModel.k`), so the owning component
// is resolved from the path root; a target that resolves to no declared variable
// is somebody else's diagnostic (`unresolved_scoped_ref`) and is left alone here.
func (s *structuralScan) validateCouplingEventAffectsUnknown(lhs, path, eventType string) {
	if s.file == nil || lhs == "" {
		return
	}
	root, tail, dotted := strings.Cut(lhs, ".")
	if !dotted {
		return
	}
	model, ok := s.file.Models[root]
	if !ok {
		return
	}
	v, declared := model.Variables[tail]
	if !declared || v.Type != VarTypeParameter {
		return
	}
	s.addErr(StructuralError{
		Path: path,
		Code: ErrorEventAffectsParameter,
		Message: fmt.Sprintf(
			"Cross-system event affects '%s', which is a parameter; an event may affect unknowns only",
			lhs),
		Details: map[string]any{
			"variable":      lhs,
			"variable_type": VarTypeParameter,
			"coupling_type": "event",
			"event_type":    eventType,
			"remedy":        "declare the change as the parameter's own update (esm-spec 5.4)",
		},
	})
}

// validateCouplingEndpoint checks one end of a `variable_map` coupling.
//
// A coupling endpoint is a SCOPED REFERENCE of ARBITRARY DEPTH (esm-spec §4.6):
// "Transport.u" names a variable of a top-level system, and
// "Meteorology.Temperature.surface_temp" names one inside a nested subsystem.
// Splitting on '.' and reading segment [0] as the system and [1] as the variable
// cannot see past the first level: it validated only that "Meteorology" exists
// and never checked that the rest of the path resolves at all.
//
// The whole path is therefore resolved with resolveScopedReference, which walks
// the subsystem chain to any depth (and knows that a data loader is a scopable
// namespace too). What is reported depends on WHERE it failed:
//
//   - the root system does not exist    → `undefined_system` (the coupling names
//     a system the document does not have) AND `unresolved_scoped_ref` (the
//     reference does not resolve). The shared corpus pins the same shape under
//     both codes — undefined_system.esm and unresolved_scoped_ref.esm are the
//     same defect — so both are emitted.
//   - the system exists, the tail does not → `unresolved_scoped_ref`
//     (tests/invalid/unresolved_scoped_ref_missing_variable.esm).
func (s *structuralScan) validateCouplingEndpoint(ref string, allSystems map[string]bool, path, direction string, couplingIndex int) {
	if ref == "" {
		return
	}
	root, _, dotted := strings.Cut(ref, ".")
	if !dotted {
		// A bare endpoint names a system directly.
		if !allSystems[ref] {
			s.addUndefinedSystem(ref, ref, path, direction, couplingIndex)
		}
		return
	}
	if s.file == nil {
		return
	}
	if _, resolved := resolveScopedReference(ref, s.file, ""); resolved {
		return
	}
	// It did not resolve. Does the ROOT of the path name a system at all?
	rootExists := allSystems[root] || subsystemPathExists(ref, s.file)
	if !rootExists {
		s.addUndefinedSystem(root, ref, path, direction, couplingIndex)
	}
	s.addErr(StructuralError{
		Path:    path,
		Code:    ErrorUnresolvedScopedRef,
		Message: fmt.Sprintf("Unresolved scoped reference '%s' in coupling (%s)", ref, direction),
		Details: map[string]any{
			"variable":       ref,
			"reference":      ref,
			"system":         root,
			"coupling_type":  "variable_map",
			"coupling_index": couplingIndex,
			"direction":      direction,
		},
	})
}

// validateTranslateEndpoints reports `unresolved_scoped_ref` for every
// `operator_compose` `translate` endpoint that names no declared variable
// (esm-spec §10.2 "Every endpoint names a variable"). Endpoints are qualified
// and the `_var` placeholder value exempted as in flatten
// (unresolvedTranslateEndpoints).
func (s *structuralScan) validateTranslateEndpoints(c OperatorComposeCoupling, basePath string, couplingIndex int) {
	if s.file == nil || len(c.Translate) == 0 {
		return
	}
	declared := s.scopedNameIndex().declared
	resolves := func(name string) bool { return declared[name] }
	for _, ref := range unresolvedTranslateEndpoints(c, s.file.declarationOrder(basePath+"/translate"), resolves) {
		root, _, _ := strings.Cut(ref, ".")
		s.addErr(StructuralError{
			Path:    basePath,
			Code:    ErrorUnresolvedScopedRef,
			Message: fmt.Sprintf("Unresolved scoped reference '%s' in operator_compose translate", ref),
			Details: map[string]any{
				"variable":       ref,
				"reference":      ref,
				"system":         root,
				"coupling_type":  "operator_compose",
				"coupling_index": couplingIndex,
				"location":       "translate",
			},
		})
	}
}

// addUndefinedSystem records a coupling entry that names a system the document
// does not declare.
func (s *structuralScan) addUndefinedSystem(system, ref, path, direction string, couplingIndex int) {
	s.addErr(StructuralError{
		Path:    path,
		Code:    ErrorUndefinedSystem,
		Message: fmt.Sprintf("Undefined system '%s' in coupling (%s '%s')", system, direction, ref),
		Details: map[string]any{
			"system":         system,
			"reference":      ref,
			"coupling_type":  "variable_map",
			"coupling_index": couplingIndex,
			"direction":      direction,
			"expected_in":    "models, reaction_systems",
		},
	})
}

// validateSubsystemRefs reports every subsystem entry that is still an
// UNRESOLVED `{"ref": …}` object at validation time.
//
// LoadPath() resolves refs (and fails loudly with `unresolved_subsystem_ref` /
// `ambiguous_subsystem_ref` when it cannot), so a ref that survives to
// validation means the document was never resolved against a base path — the
// reference is, as far as the validator can see, unresolved. Mirrors TS
// validate/coupling-checks.ts `validateSubsystemRefs`.
func (s *structuralScan) validateSubsystemRefs() {
	if s.file == nil {
		return
	}
	// A top-level `models.<k>` / `reaction_systems.<k>` `{ref}` mount edge that
	// was never resolved decoded to an EMPTY component; it is the same
	// unresolved ref at the other attachment point.
	for _, modelName := range sortedKeys(s.file.Models) {
		if ref := s.file.Models[modelName].unresolvedMountRef; ref != "" {
			s.flagUnresolvedTopLevelMount("models", modelName, ref)
		}
	}
	for _, systemName := range sortedKeys(s.file.ReactionSystems) {
		if ref := s.file.ReactionSystems[systemName].unresolvedMountRef; ref != "" {
			s.flagUnresolvedTopLevelMount("reaction_systems", systemName, ref)
		}
	}
	for _, modelName := range sortedKeys(s.file.Models) {
		s.flagRefSubsystems(s.file.Models[modelName].Subsystems,
			fmt.Sprintf("/models/%s/subsystems", escapeJSONPointerSegment(modelName)), modelName)
	}
	for _, systemName := range sortedKeys(s.file.ReactionSystems) {
		s.flagRefSubsystems(s.file.ReactionSystems[systemName].Subsystems,
			fmt.Sprintf("/reaction_systems/%s/subsystems", escapeJSONPointerSegment(systemName)), systemName)
	}
}

func (s *structuralScan) flagUnresolvedTopLevelMount(section, name, ref string) {
	s.addErr(StructuralError{
		Path: fmt.Sprintf("/%s/%s", section, name),
		Code: CodeUnresolvedSubsystemRef,
		Message: fmt.Sprintf("Top-level mount reference '%s' could not be resolved — "+
			"resolve subsystem refs (Load, or ResolveSubsystemRefs) before validating", ref),
		Details: map[string]any{
			"ref":   ref,
			"mount": name,
			"block": section,
		},
	})
}

func (s *structuralScan) flagRefSubsystems(subsystems map[string]any, pathPrefix, parent string) {
	for _, name := range sortedKeys(subsystems) {
		ref, _, isRef := extractRefWithBindings(subsystems[name])
		if !isRef {
			continue
		}
		s.addErr(StructuralError{
			Path: fmt.Sprintf("%s/%s", pathPrefix, name),
			Code: CodeUnresolvedSubsystemRef,
			Message: fmt.Sprintf("Subsystem reference '%s' could not be resolved — "+
				"resolve subsystem refs (Load, or ResolveSubsystemRefs) before validating", ref),
			Details: map[string]any{
				"ref":       ref,
				"subsystem": name,
				"parent":    parent,
			},
		})
	}
}

// validateCircularReferences reports ONE cycle among observed unknowns that
// crosses a scope boundary (esm-spec §4.9.7).
//
// It is §4.9.6's observed graph built over the whole document. The nodes are the
// observed unknowns (§6.3.1) of every model, top-level and subsystems at every
// depth, by full scoped name (`ModelA.a`, `ModelN.Sub.c`). `V → W` when `W`
// occurs free in `V`'s defining RHS — the walk observedDefinitionReads shares
// with `observed_cycle` — and resolves to a node by the reference-integrity
// precedence (scopedNameIndex): `V`'s own (sub)model's names, then a path
// relative to its own subsystems, then a top-level path (§4.6). Only
// an observed is computed during an evaluation, so only a read of one orders
// anything: states, parameters, reaction-system species, algebraic unknowns,
// unknowns with no defining equation (a `variable_map` alias target among
// them) and unresolved names are not nodes. A two-model state-read loop
// (tests/valid/cross_model_state_reads.esm) and two models that read each
// other's observeds without any chain of definitions closing
// (tests/valid/cross_model_observed_reads_no_loop.esm) are therefore valid.
//
// A cycle whose nodes all lie in one scope is that scope's `observed_cycle`,
// reported elsewhere, so it is skipped. The traversal is pinned: roots and
// successors in lexicographic order of scoped name, the first back edge
// `V → W` closing the cycle `W … V W` along the search path. A dependency
// cycle is carried by no single model, so the pointer is the `/models`
// container (§7.1.2).
//
// The check runs over the RESOLVED document. A subsystem still held as a
// `{"ref": …}` here has already been reported by validateSubsystemRefs
// (`unresolved_subsystem_ref`); its observeds are unknown, so it contributes
// no nodes and a cycle through it cannot be seen until it is resolved.
func (s *structuralScan) validateCircularReferences() {
	if s.file == nil || len(s.file.Models) == 0 {
		return
	}
	graph := crossScopeObservedGraph(s.file, s.scopedNameIndex())
	cycle := firstCrossScopeCycle(graph)
	if len(cycle) == 0 {
		return
	}
	s.addErr(StructuralError{
		Path: "/models",
		Code: ErrorCircularDependency,
		Message: fmt.Sprintf("Circular dependency among observeds: %s. Each is defined "+
			"by an equation whose right-hand side reads the next, across a model or "+
			"subsystem boundary, so no evaluation order computes them (esm-spec §4.9.7).",
			strings.Join(cycle, " → ")),
		Details: map[string]any{"cycle": cycle},
	})
}

// documentObservedReads maps every observed of every model and inline
// subsystem, by full scoped name, to the full scoped names its defining RHS
// reads (observedDefinitionReads, per scope). An unknown that some equation
// differentiates through a dotted name is an ODE state of its component, not
// an observed, and has no entry. It also returns each scope's §4.3.1.2
// recurrence groups, by full scoped name. It is the edge set of the §4.9.7
// graph and of the §6.3.2 bound-circularity walk.
func documentObservedReads(file *ESMFile, ix *scopedNameIndex) (map[string]map[string]bool, [][]string) {
	type scope struct {
		prefix string
		reads  map[string]map[string]bool
	}
	var scopes []scope
	// Unknowns an equation puts under `D(·, t)` through a dotted name: ODE
	// states of the component that name resolves into (resolved from the
	// differentiating equation's own scope, as any read is), whichever
	// component's equation differentiates them. A bare derivative target is
	// already excluded by its own model's classification
	// (observedDefinitionReads).
	externalStates := map[string]bool{}

	// esm-spec §4.3.1.2: each scope's recurrence groups, by full scoped name.
	var scopedGroups [][]string
	var walk func(prefix string, m *Model)
	walk = func(prefix string, m *Model) {
		scopes = append(scopes, scope{prefix, observedDefinitionReads(m, file, prefix, ix)})
		for _, g := range recurrenceGroups(m, file) {
			var members []string
			for _, n := range sortedKeysOfSet(g) {
				members = append(members, prefix+"."+n)
			}
			scopedGroups = append(scopedGroups, members)
		}
		for _, eq := range m.Equations {
			for name := range derivativeTargets(eq.LHS) {
				if strings.Contains(name, ".") {
					externalStates[ix.resolve(prefix, name)] = true
				}
			}
		}
		for _, subName := range sortedKeys(m.Subsystems) {
			raw := m.Subsystems[subName]
			if _, _, isRef := extractRefWithBindings(raw); isRef {
				continue // reported as unresolved_subsystem_ref; see validateCircularReferences
			}
			if sub, ok := decodeSubsystemAs[Model](raw); ok {
				walk(prefix+"."+subName, &sub)
			}
		}
	}
	for _, name := range sortedKeys(file.Models) {
		m := file.Models[name]
		walk(name, &m)
	}

	reads := map[string]map[string]bool{}
	for _, sc := range scopes {
		for v, refs := range sc.reads {
			if full := sc.prefix + "." + v; !externalStates[full] {
				reads[full] = refs
			}
		}
	}
	return reads, scopedGroups
}

// crossScopeObservedGraph builds the §4.9.7 graph: scoped observed name → its
// sorted successors.
func crossScopeObservedGraph(file *ESMFile, ix *scopedNameIndex) map[string][]string {
	reads, scopedGroups := documentObservedReads(file, ix)
	graph := make(map[string][]string, len(reads))
	for from, refs := range reads {
		successors := map[string]bool{}
		for to := range refs {
			if _, isObserved := reads[to]; isObserved {
				successors[to] = true
			}
		}
		graph[from] = sortedKeysOfSet(successors)
	}
	// esm-spec §4.3.1.2: a recurrence group is swept as ONE unit, so here it is
	// one node — its first member — carrying every member's external reads.
	// CONTRACTED rather than stripped of its internal edges: a cycle that leaves
	// the group through another scope and comes back (`a ->(group) b -> X.c -> a`)
	// is a real cycle, and dropping `a -> b` would hide it.
	for _, members := range scopedGroups {
		inGroup := map[string]bool{}
		var present []string
		for _, m := range members {
			if _, ok := graph[m]; ok {
				present = append(present, m)
				inGroup[m] = true
			}
		}
		if len(present) == 0 {
			continue
		}
		rep := present[0]
		merged := map[string]bool{}
		for _, m := range present {
			for _, s := range graph[m] {
				if !inGroup[s] {
					merged[s] = true
				}
			}
			delete(graph, m)
		}
		graph[rep] = sortedKeysOfSet(merged)
		for n, succ := range graph {
			hit := false
			kept := map[string]bool{}
			for _, s := range succ {
				if inGroup[s] {
					hit = true
				} else {
					kept[s] = true
				}
			}
			if !hit {
				continue
			}
			if n != rep {
				kept[rep] = true
			}
			graph[n] = sortedKeysOfSet(kept)
		}
	}
	return graph
}

// firstCrossScopeCycle runs the pinned §4.9.7 search: depth-first, roots and
// successors in lexicographic order. The first back edge `V → W` whose cycle
// `W … V W` spans more than one scope is the answer; a back edge whose cycle
// lies in one scope is that scope's `observed_cycle` and is passed over.
func firstCrossScopeCycle(graph map[string][]string) []string {
	visited := map[string]bool{}
	inStack := map[string]bool{}
	var cycle []string

	var dfs func(node string, path []string) bool
	dfs = func(node string, path []string) bool {
		visited[node] = true
		inStack[node] = true
		path = append(path, node)
		for _, succ := range graph[node] {
			if inStack[succ] {
				start := 0
				for i, p := range path {
					if p == succ {
						start = i
						break
					}
				}
				candidate := append(append([]string{}, path[start:]...), succ)
				if spansScopes(candidate) {
					cycle = candidate
					return true
				}
				continue
			}
			if !visited[succ] && dfs(succ, path) {
				return true
			}
		}
		inStack[node] = false
		return false
	}
	for _, root := range sortedKeys(graph) {
		if !visited[root] && dfs(root, nil) {
			return cycle
		}
	}
	return nil
}

// spansScopes reports whether the scoped names lie in more than one model or
// subsystem (the scope is a name with its last segment removed).
func spansScopes(names []string) bool {
	scopeOf := func(n string) string {
		if i := strings.LastIndex(n, "."); i >= 0 {
			return n[:i]
		}
		return ""
	}
	for _, n := range names[1:] {
		if scopeOf(n) != scopeOf(names[0]) {
			return true
		}
	}
	return false
}

// sortedKeysOfSet returns the members of a string set in deterministic order.
func sortedKeysOfSet(set map[string]bool) []string {
	out := make([]string, 0, len(set))
	for k := range set {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

// couplableSystemNames returns every name a coupling entry may legally reference
// as a "system": a model or a reaction system.
//
// A `data_sources` entry is NOT one. Before esm 1.0.0 a loader was a first-class
// coupling endpoint and `variable_map` wired its variables into a model; from
// 1.0.0 a source exposes no variables and cannot be a coupling endpoint at all
// (esm-spec §8), so naming one here must be `undefined_system` — external data
// reaches a model through a parameter of that model.
func couplableSystemNames(file *ESMFile) map[string]bool {
	names := make(map[string]bool, len(file.Models)+len(file.ReactionSystems))
	for name := range file.Models {
		names[name] = true
	}
	for name := range file.ReactionSystems {
		names[name] = true
	}
	return names
}

// validateCouplingSystems reports undefined systems for the list-based coupling
// kinds (operator_compose, couple).
//
// A `systems` entry may name a SUBSYSTEM by its dotted path
// ("AtmosphericChemistry.Aerosols"), which is a legal coupling endpoint, so a
// dotted name that resolves through the subsystem hierarchy is accepted too.
func (s *structuralScan) validateCouplingSystems(systems []string, allSystems map[string]bool, basePath, couplingType string, couplingIndex int) {
	for j, sysName := range systems {
		if allSystems[sysName] {
			continue
		}
		if s.file != nil && strings.Contains(sysName, ".") && subsystemPathExists(sysName, s.file) {
			continue
		}
		s.addErr(StructuralError{
			// The pointer names the `systems` FIELD of the coupling entry, not the
			// individual bad element (§7.1.2; undefined_system.esm pins
			// `/coupling/0/systems`, matching TypeScript).
			Path:    fmt.Sprintf("%s/systems", basePath),
			Code:    ErrorUndefinedSystem,
			Message: fmt.Sprintf("Undefined system '%s' in coupling", sysName),
			Details: map[string]any{
				"system":         sysName,
				"coupling_type":  couplingType,
				"coupling_index": couplingIndex,
				"system_index":   j,
			},
		})
	}
}

// validateDataSourceReferences validates `data_sources` registry entries.
//
// A source is pure ingest configuration from esm 1.0.0: it declares no variables
// and no units, so the three per-variable checks that used to live here have no
// subject any more. What a source still owes is its structural `kind` and a
// `source.url_template` to locate files by. Reference integrity for a data
// binding's `unit_conversion` moved WITH the binding, onto the consuming
// parameter (see validateModel).
func (s *structuralScan) validateDataSourceReferences() {
	for sourceName, src := range s.file.DataSources {
		basePath := fmt.Sprintf("/data_sources/%s", escapeJSONPointerSegment(sourceName))

		if src.Kind == "" {
			s.addErr(StructuralError{
				Path:    fmt.Sprintf("%s/kind", basePath),
				Code:    CodeMissingDataSourceKind,
				Message: "Data source kind is required",
				Details: map[string]any{"source": sourceName},
			})
		}
		if src.Source.URLTemplate == "" {
			s.addErr(StructuralError{
				Path:    fmt.Sprintf("%s/source/url_template", basePath),
				Code:    CodeMissingDataSourceURLTemplate,
				Message: "Data source source.url_template is required",
				Details: map[string]any{"source": sourceName},
			})
		}
	}
}
