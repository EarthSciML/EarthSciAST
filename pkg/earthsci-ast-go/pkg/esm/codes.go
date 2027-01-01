package esm

// codes.go is the single home for this binding's diagnostic-code vocabulary,
// plus the spec enum literals (variable types, op names, system kinds, render
// formats, the default independent variable) that are otherwise typed by hand
// at dozens of sites.
//
// It holds the stable §9.6.6 / §10.11 diagnostic codes the audit flagged as
// repeated across the package (metaparameter_type_error appears 21×,
// operator_import_unresolved 10×, operator_import_unknown_name 10×,
// operator_import_name_conflict 10×, coupling_library_illegal_payload 6×) AND
// the structural-validation codes — including the `Error*` block that used to
// be declared in validate.go, moved here verbatim (same names, same values, so
// no wire-visible change) so that a reader looking for "what codes can this
// binding emit" has exactly one file to open. Every declaration below is
// referenced from its call sites; none is spelled as a bare literal any more.
//
// It is at parity with the peer bindings' single registries — TypeScript's
// ERROR_CODES and Python's ErrorCode — and holds every code raised through
// newETErr (the §9.6 expression-template, §9.7 template-import/metaparameter,
// §10.9-§10.11 coupling-library and §4.7 subsystem-ref vocabularies), which are
// a cross-binding wire contract and must stay spelled identically everywhere.
//
// Still declared next to the logic that raises them, deliberately, because each
// is a self-contained subsystem vocabulary documented against that subsystem's
// rules rather than against the shared vocabulary: cadence.go's CodeCadence*,
// edit.go's CodeEdit*, reference_graph.go's CodeRef*, op_registry.go's
// CodeInvalidBroadcastFn, units.go's UnitFinding*, validate_static_checks.go's
// four F-6 codes and validate_array_shapes.go's CodeArrayShapeMismatch (whose
// file headers enumerate them), and the non-code literal sets
// (lower_expression_templates.go's applyExpressionTemplateOp,
// template_imports.go's templateComponentKinds).

// --- Diagnostic codes: §9.7 template imports / §9.6.6 metaparameters
// (raised via newETErr from template_imports.go and subsystem_ref.go). ---
const (
	CodeMetaparamTypeError         = "metaparameter_type_error"
	CodeTemplateImportUnresolved   = "operator_import_unresolved"
	CodeTemplateImportUnknownName  = "operator_import_unknown_name"
	CodeTemplateImportNameConflict = "operator_import_name_conflict"
	CodeTemplateImportCycle        = "operator_import_cycle"

	// CodeTemplateImportVersionTooOld: a file declaring esm < 0.8.0 carries
	// `operator_imports`, top-level `operators`, or
	// `metaparameters` (esm-spec §9.6.5).
	CodeTemplateImportVersionTooOld = "operator_import_version_too_old"
	// CodeTemplateImportIndexSetConflict: a merged `index_sets` name collides
	// with a non-deep-equal definition (esm-spec §9.7.5). This binding does not
	// raise it yet; the constant exists because the §9.6.6 table is
	// cross-language uniform.
	CodeTemplateImportIndexSetConflict = "operator_import_index_set_conflict"

	// CodeTemplateImportNotLibrary: an `import` resolves to a file that is not a
	// template library (it declares components, or declares no
	// `operators` / `coupling_roles` block at all).
	CodeTemplateImportNotLibrary = "operator_import_not_library"
	// CodeTemplateImportIsCouplingLibrary: a template `import` resolves to a
	// COUPLING library (§10.9). The two library kinds are imported through
	// different blocks and are not interchangeable.
	CodeTemplateImportIsCouplingLibrary = "operator_import_is_coupling_library"
	// CodeTemplateLibraryIllegalPayload: a document carries top-level
	// `operators` beside `models` / `reaction_systems` /
	// `data_sources` / `coupling` / `domain`, which a template-library file
	// never declares (esm-spec §9.7.1).
	CodeTemplateLibraryIllegalPayload = "operator_library_illegal_payload"
	// CodeTemplateImportRenameInvalid: an import's `rename` / `rebind` entry is
	// malformed — not an object, or an entry whose key or value is not a
	// non-empty string.
	CodeTemplateImportRenameInvalid = "operator_import_rename_invalid"
	// CodeTemplateImportRenameUnknownName: a `rename` key names nothing the
	// imported library exports.
	CodeTemplateImportRenameUnknownName = "operator_import_rename_unknown_name"
	// CodeTemplateImportRenameCollision: a `rename` target collides with a name
	// already in scope (another import's export, or a local declaration).
	CodeTemplateImportRenameCollision = "operator_import_rename_collision"
	// CodeTemplateImportRebindUnknownName: a `rebind` key names no metaparameter
	// the imported library declares.
	CodeTemplateImportRebindUnknownName = "operator_import_rebind_unknown_name"
	// CodeTemplateInjectTargetUnknown: an injection `target` names a component
	// the document does not declare.
	CodeTemplateInjectTargetUnknown = "operator_inject_target_unknown"
	// CodeTemplateInjectTargetNotComponent: an injection `target` resolves to
	// something that is not an injectable component.
	CodeTemplateInjectTargetNotComponent = "operator_inject_target_not_component"

	// CodeMetaparamUnbound: a metaparameter reachable in an expanded template
	// body has no binding — neither from the `metaparameters` block nor from an
	// import's `rebind` (esm-spec §9.6.6).
	CodeMetaparamUnbound = "metaparameter_unbound"
	// CodeMetaparamNameConflict: a metaparameter name collides with a name
	// already bound in the scope the template expands into (esm-spec §9.6.6).
	CodeMetaparamNameConflict = "metaparameter_name_conflict"
)

// --- Diagnostic codes: §9.6 expression templates — declaration, application
// and body expansion (raised via newETErr from lower_expression_templates.go,
// out_of_line_templates.go and template_compose.go). ---
const (
	// CodeApplyExpressionTemplateInvalidDeclaration: an
	// `apply_operator` node is structurally malformed — a missing or
	// non-string `template`, a `bindings` payload that is not an object, or a
	// binding entry whose key is not a non-empty string.
	CodeApplyExpressionTemplateInvalidDeclaration = "operator_invalid_definition"
	// CodeApplyExpressionTemplateUnknownTemplate: an
	// `apply_operator` names a template neither declared locally nor
	// exported by any import in scope.
	CodeApplyExpressionTemplateUnknownTemplate = "operator_unknown_definition"
	// CodeApplyExpressionTemplateBindingsMismatch: the supplied `bindings` do
	// not match the template's declared parameters — a missing parameter, or a
	// binding naming a parameter the template does not declare.
	CodeApplyExpressionTemplateBindingsMismatch = "operator_bindings_mismatch"
	// CodeApplyExpressionTemplateRecursiveBody: a template's body applies the
	// template itself, directly or through a cycle of applications.
	CodeApplyExpressionTemplateRecursiveBody = "operator_recursive_body"
	// CodeTemplateBodyExpansionTooDeep: nested template application exceeded the
	// expansion depth budget — the non-cyclic guard against unbounded growth.
	CodeTemplateBodyExpansionTooDeep = "operator_body_expansion_too_deep"
	// CodeTemplateConstraintUnknownIndexSet: a template's `constraints` entry
	// names an index set absent from the document `index_sets` registry.
	CodeTemplateConstraintUnknownIndexSet = "operator_constraint_unknown_index_set"
	// CodeTemplateBodyReferencesCouplingRewrittenVariable: formerly the
	// flatten-time refusal of a surviving registry body that named a variable
	// a coupling rule rewrote. Flatten now closes every carried body (esm-spec
	// §10.7): a name a body read is a parameter each reference binds, where
	// the rewrite reaches it, so flatten no longer raises it. The constant
	// stays because the code vocabulary is uniform across bindings.
	CodeTemplateBodyReferencesCouplingRewrittenVariable = "operator_body_references_coupling_rewritten_variable"
	// CodeAmbiguousOutputName: an output name that matches no variable exactly
	// and whose last dotted segment is shared by more than one variable
	// (CONFORMANCE_SPEC §5.17.4). This binding has no output derivation; the
	// constant exists because the code vocabulary is uniform across bindings.
	CodeAmbiguousOutputName = "ambiguous_output_name"
	// CodeMakearrayRegionInverted: a `makearray` region bound pair has
	// stop < start - 1 (esm-spec §4.3.2).
	CodeMakearrayRegionInverted = "makearray_region_inverted"
	// CodeMakearrayRegionOutOfRange: a non-empty `makearray` region starts
	// below position 1 on some axis (esm-spec §4.3.2).
	CodeMakearrayRegionOutOfRange = "makearray_region_out_of_range"
	// CodeIndexSetSizeNegative: an `interval` index set has a negative integer
	// size (esm-spec §9.7.6).
	CodeIndexSetSizeNegative = "index_set_size_negative"
	// CodeApplyExpressionTemplateVersionTooOld: a file declaring esm < 0.4.0
	// carries `operators` or `apply_operator`.
	CodeApplyExpressionTemplateVersionTooOld = "operator_version_too_old"
	// codeOperatorArityMismatch: a call of a defined operator survives the
	// rewrite while definitions of it are in scope and none takes the call's
	// operand count (esm-spec §9.6.12 "Arity"). Load error.
	codeOperatorArityMismatch = "operator_arity_mismatch"
	// codeOperatorFreeNameCaptured: a loop around a call binds the name of a
	// declared variable that the definition's body spells (esm-spec §9.6.3
	// constraint 5). Load error, or a flatten error for the transform of a
	// coupling library.
	codeOperatorFreeNameCaptured = "operator_free_name_captured"
	// codeOperatorArgumentCaptured: a call passes a declared variable for a
	// parameter that the definition's body reads inside a loop of that name
	// (esm-spec §9.6.3 constraint 5). Load error, or a flatten error for the
	// transform of a coupling library.
	codeOperatorArgumentCaptured = "operator_argument_captured"
	// codeOperatorFieldBoundToCall: a call or another expression is passed for a
	// parameter that fills a scalar field of the definition's body (esm-spec §9.6.3 constraint 5). Load
	// error, or a flatten error for the transform of a coupling library.
	codeOperatorFieldBoundToCall = "operator_field_bound_to_call"
	// codeOperatorDefinesCoreOp: a definition whose `defines`, written or
	// inferred, is the name of a core operator (esm-spec §9.6.12 "Core names
	// are reserved"). Load error.
	codeOperatorDefinesCoreOp = "operator_defines_core_op"
	// codeDefinitionUnitMismatch: a definition's body unit disagrees with its
	// unit expression or with the fixed unit expression of `partial` /
	// `integral` (esm-spec §9.6.12 "Units"). A validation error, or a warning
	// when the body's unit is undeterminable.
	codeDefinitionUnitMismatch = "definition_unit_mismatch"
	// codeDeprecatedField: the load-time WARNING for a document spelling the
	// fields `expression_templates` / `expression_template_imports`, read as
	// `operators` / `operator_imports` (esm-spec §9.6.12 "Old names").
	codeDeprecatedField = "deprecated_field"
	// CodeICSystemUnbalanced / CodeICSystemUnsolved: esm 2.5.0 (esm-spec
	// §11.4.3) build-time codes of the simulating bindings for an
	// initialization system that does not balance or whose solve does not
	// converge. Go does not simulate; registered so the registry lists the
	// whole vocabulary.
	CodeICSystemUnbalanced = "ic_system_unbalanced"
	CodeICSystemUnsolved   = "ic_system_unsolved"
	// CodeICInvalidArgument: esm 2.5.0 (esm-spec §4.2), an `ic` whose argument
	// is neither a variable reference nor D of one, refused at load.
	CodeICInvalidArgument = "ic_invalid_argument"
	// codeOperatorInjectTargetIsLoader: registered for the uniform code
	// vocabulary; this binding folds the case into
	// CodeTemplateInjectTargetNotComponent.
	codeOperatorInjectTargetIsLoader = "operator_inject_target_is_loader"
	// codeOperatorBodyReferencesPushdownRewrittenVariable: registered for the
	// uniform code vocabulary; this binding has no projection-pushdown desugar.
	codeOperatorBodyReferencesPushdownRewrittenVariable = "operator_body_references_pushdown_rewritten_variable"
	// CodeRewriteRuleNonterminating: the rewrite fixpoint did not converge
	// within MAX_REWRITE_PASSES passes (esm-spec §9.6.3).
	CodeRewriteRuleNonterminating = "rewrite_rule_nonterminating"
	// CodeSolverVersionTooOld: a top-level `solver` block in a file declaring
	// esm < 1.1.0 (esm-spec §2.2.4).
	CodeSolverVersionTooOld = "solver_version_too_old"
	// CodeSolverExternalVersionTooOld: `solver.external` in a file declaring
	// esm < 1.3.0 (esm-spec §2.2.4).
	CodeSolverExternalVersionTooOld = "solver_external_version_too_old"
	// CodeSolverExternalUnresolved: `solver.external` carries `${`
	// (esm-spec §2.2.6).
	CodeSolverExternalUnresolved = "solver_external_unresolved"
	// CodeSolverTimeSpanVersionTooOld: `solver.time_span` in a file declaring
	// esm < 1.3.0 (esm-spec §2.2.4).
	CodeSolverTimeSpanVersionTooOld = "solver_time_span_version_too_old"
	// CodeSolverTimeSpanInvalid: `solver.time_span` does not describe an
	// interval -- `end` not after `start`, a timestamp naming no calendar day,
	// or an unreadable time origin (esm-spec §2.2.7).
	CodeSolverTimeSpanInvalid = "solver_time_span_invalid"
	// CodeTimestampMalformed, CodeTimestampNoCalendarDay and
	// CodeTimeOriginInvalid: the causes the §2.2.7 clock accessors
	// (`time_origin`, `timestamp_to_seconds`; API_SPEC §5.8) report, one code
	// each -- a timestamp not in the `solver.time_span` bound form, one whose
	// day is not in its month, and an unreadable `domain.temporal` origin. Go
	// does not simulate and carries no clock accessor, so nothing here raises
	// them; the constants keep the vocabulary uniform across the five
	// registries.
	CodeTimestampMalformed     = "timestamp_malformed"
	CodeTimestampNoCalendarDay = "timestamp_no_calendar_day"
	CodeTimeOriginInvalid      = "time_origin_invalid"
)

// --- Diagnostic codes: §10.9-§10.11 coupling libraries / coupling_import
// (raised via newETErr from coupling_imports.go). ---
const (
	// CodeCouplingLibraryIllegalPayload: a coupling library file carries a
	// payload §10.11 forbids there (a component, a non-`coupling_roles` block,
	// or a role entry of the wrong shape).
	CodeCouplingLibraryIllegalPayload = "coupling_library_illegal_payload"
	// CodeCouplingLibraryNestedImport: a coupling library itself declares a
	// coupling `import`; §10.11 admits no nesting.
	CodeCouplingLibraryNestedImport = "coupling_library_nested_import"
	// CodeCouplingImportUnresolved: a `coupling_import` names a file that does
	// not exist, is not readable, or was never resolved before use.
	CodeCouplingImportUnresolved = "coupling_import_unresolved"
	// CodeCouplingImportNotLibrary: a `coupling_import` resolves to a file that
	// is not a coupling library.
	CodeCouplingImportNotLibrary = "coupling_import_not_library"
	// CodeCouplingImportUnknownRole: a `coupling_import` binds a role the
	// imported library does not declare.
	CodeCouplingImportUnknownRole = "coupling_import_unknown_role"
	// CodeCouplingImportRoleUnbound: a role the imported library declares is
	// left unbound by the importing document.
	CodeCouplingImportRoleUnbound = "coupling_import_role_unbound"
	// CodeCouplingImportBindNotAComponent: a role binding names something that
	// is not a component of the importing document.
	CodeCouplingImportBindNotAComponent = "coupling_import_bind_not_a_component"
	// CodeCouplingEdgeUnknownRole: a coupling edge inside the library references
	// a role name the library does not declare.
	CodeCouplingEdgeUnknownRole = "coupling_edge_unknown_role"
	// CodeCouplingRoleUnused: a role the library declares is referenced by none
	// of its coupling edges, so binding it could have no effect.
	CodeCouplingRoleUnused = "coupling_role_unused"
)

// --- Diagnostic codes: §4.8.5 declared units on a `const` node (raised via
// newETErr from units.go). ---
const (
	// CodeConstUnitsVersionTooOld: a document declaring esm < 1.2.0 carries
	// `units` on an expression node.
	CodeConstUnitsVersionTooOld = "const_units_version_too_old"
)

// --- Diagnostic codes: §6.3.2 variable bounds `lb` / `ub` (the version gate
// raised via newETErr, the rest by the structural scan; variable_bounds.go). An
// unresolved bound reference is the shared `undefined_variable`. ---
const (
	// CodeVariableBoundsVersionTooOld: a document declaring esm < 2.1.0 carries
	// `lb` or `ub` on a model variable.
	CodeVariableBoundsVersionTooOld = "variable_bounds_version_too_old"
	// CodeVariableBoundShapeMismatch: a referenced bound's declared shape is
	// neither scalar nor the bounded variable's.
	CodeVariableBoundShapeMismatch = "variable_bound_shape_mismatch"
	// CodeVariableBoundCircular: a bound refers to the variable it bounds, or
	// to an observed whose definition depends on it.
	CodeVariableBoundCircular = "variable_bound_circular"
	// CodeVariableBoundsInverted: both bounds are numbers and `lb > ub`.
	CodeVariableBoundsInverted = "variable_bounds_inverted"
)

// --- Diagnostic codes: §10.3 / esm-libraries-spec §4.7.2 `couple` connector
// semantics (raised from flatten.go's applyCouple). ---
const (
	// CodeCoupleMultiplicativeNoTendency: a `couple` connector equation applies
	// the `multiplicative` transform to a `to` target that has no `D(to)`
	// equation in the flattened system — a parameter, an observed, an algebraic
	// unknown, or an undefined name. Both esm-spec §10.3 and §4.7.2 define
	// `multiplicative` against the target's EXISTING ODE right-hand side, so
	// there is nothing to multiply and the operation has no meaning. Silently
	// dropping the connector equation — what this binding did before — is the
	// one outcome a coupling mis-specification must not have: the document
	// declares a coupling and the flattened system carries no trace of it.
	CodeCoupleMultiplicativeNoTendency = "couple_multiplicative_no_tendency"

	// CodeCoupleAdditiveNoTendency: a `couple` connector equation applies the
	// `additive` transform (also the default when `transform` is absent) to a
	// `to` target with no `D(to)` equation in the flattened system — a
	// parameter, an observed, an algebraic unknown, an unknown with no
	// equation, or an undeclared name. esm-spec §10.3 and §4.7.2 define
	// `additive`, like `multiplicative`, against the target's EXISTING tendency;
	// an additive term neither creates one nor is dropped.
	CodeCoupleAdditiveNoTendency = "couple_additive_no_tendency"

	// CodeCoupleReplacementNotAlgebraic: a `couple` connector equation applies
	// the `replacement` transform to a `to` target that is not an unknown
	// without a tendency — a state with a `D(to)` equation, a parameter, or an
	// undeclared name. `replacement` replaces an algebraic value (esm-spec
	// §10.3, §4.7.2), and such a target has none.
	CodeCoupleReplacementNotAlgebraic = "couple_replacement_not_algebraic"

	// CodeOperatorComposeNoMerge is an ERROR (esm-libraries-spec §4.7.1 step 5):
	// an `operator_compose` entry merged NONE of the equations Systems[1]
	// authored, which makes it indistinguishable from an entry that is not
	// there — the operator integrates a private decoupled system from its own
	// defaults, the other system receives no contribution, and the only evidence
	// is a state count one too high. An operator that genuinely contributes only
	// states of its own declares that with `require_match: false` and is then
	// permitted.
	CodeOperatorComposeNoMerge = "operator_compose_no_merge"
	// CodeOperatorComposePartialMerge is WARNING-level: some but not all of
	// Systems[1]'s equations landed. Unlike a zero merge this is
	// indistinguishable from an operator that legitimately contributes states of
	// its own ALONGSIDE the ones it does merge, so the format cannot call it a
	// defect; an author who knows better says so with `require_match`.
	CodeOperatorComposePartialMerge = "operator_compose_partial_merge"

	// CodeOperatorComposeAmbiguousBareName: the bare-name fallback (§4.7.1
	// step 3) would unify two STATE variables. Each carries its own INITIAL
	// CONDITION and the merge keeps only one, so the choice decides what the
	// flattened system integrates from — and the document, which bound them on a
	// shared local name alone, has not expressed it. Deciding it silently is how
	// flipping an entry's `systems` order came to change the answer. A match
	// where only ONE side is a state is not ambiguous: the state owns it.
	CodeOperatorComposeAmbiguousBareName = "operator_compose_ambiguous_bare_name"

	// The intermediates of an operator model that depend on `_var`, one instance
	// per matched state (esm-spec §6.4, "Intermediate equations"): a reference
	// gives the authored name of one with several instances; the instances'
	// scope is a subsystem's; an unknown that is no observed, or an event or
	// update handler, would have to be repeated.
	CodePlaceholderInstanceAmbiguous  = "placeholder_instance_ambiguous"
	CodePlaceholderScopeNameTaken     = "placeholder_scope_name_taken"
	CodePlaceholderUnknownNotRepeated = "placeholder_unknown_not_repeated"
	// CodePlaceholderAxisMissing: a matched state lacks an index set that the
	// operator model's `placeholder` declares; CodePlaceholderVersionTooOld: the
	// field in a file declaring esm < 2.8.0 (esm-spec §6.4, "Axes of `_var`").
	CodePlaceholderAxisMissing   = "placeholder_axis_missing"
	CodePlaceholderVersionTooOld = "placeholder_version_too_old"

	// CodeVariableMapTransformMissingFrom: a `variable_map` expression
	// transform does not reference the entry's `from` variable, the data-flow
	// edge the entry declares (esm-spec §10.4). Refused at flatten.
	CodeVariableMapTransformMissingFrom = "variable_map_transform_missing_from"

	// CodeOperatorComposeRequireMatchUnmatched: an `operator_compose` entry
	// declared `require_match: true` and one of Systems[1]'s equations found no
	// equation of Systems[0] to land on (esm-libraries-spec §4.7.1 step 5). A
	// PARTIAL match fails too: there is no "some is enough" reading an author
	// could rely on — the seven-of-twelve-species case is exactly the defect the
	// flag exists to catch. Refused at FLATTEN, not at validate: the document is
	// schema-valid and structurally valid, and only the merge knows the answer.
	CodeOperatorComposeRequireMatchUnmatched = "operator_compose_require_match_unmatched"
)

// --- Diagnostic codes: §4.7 subsystem refs. Shared with the structural
// validator, which reports the same two conditions for a document whose refs
// were never resolved (tests/invalid/subsystem_ref_not_found.esm,
// subsystem_ref_ambiguous.esm; the names are pinned by
// tests/invalid/expected_errors.json). ---
const (
	// CodeUnresolvedSubsystemRef: a subsystem `ref` names a file that does not
	// exist / is not readable, or that was never resolved before validation.
	CodeUnresolvedSubsystemRef = "unresolved_subsystem_ref"
	// CodeAmbiguousSubsystemRef: a subsystem `ref` resolves to a file holding
	// other than exactly one top-level system; §4.7 requires exactly one.
	CodeAmbiguousSubsystemRef = "ambiguous_subsystem_ref"
	// CodeSubsystemRefIsTemplateLibrary: a subsystem `ref` resolves to a
	// TEMPLATE library (§9.7) rather than to a document declaring a system.
	CodeSubsystemRefIsTemplateLibrary = "subsystem_ref_is_operator_library"
	// CodeSubsystemRefIsCouplingLibrary: a subsystem `ref` resolves to a
	// COUPLING library (§10.9) rather than to a document declaring a system.
	CodeSubsystemRefIsCouplingLibrary = "subsystem_ref_is_coupling_library"
	// CodeSubsystemIndexSetConflict: a referenced subsystem declares an index
	// set that conflicts with a same-named set already in the parent document.
	CodeSubsystemIndexSetConflict = "subsystem_index_set_conflict"
	// CodeSubsystemIndexSetRenameUnknownName: a mount edge's
	// `index_set_rename` names an index set the RESOLVED mounted document does
	// not declare (esm-spec §4.7 "Mount-edge index-set renaming") — the
	// mount-edge mirror of `operator_import_rename_unknown_name`.
	CodeSubsystemIndexSetRenameUnknownName = "subsystem_index_set_rename_unknown_name"
	// CodeSubsystemIndexSetRenameUnsupportedMountForm: `index_set_rename` on a
	// mount form that does not implement it (esm-spec §4.7 "Mount-edge
	// index-set renaming", "Where it applies"). The field is a legal
	// `SubsystemRef` property at either mount form, but a binding whose
	// top-level `models.<k>` `{ref}` inliner cannot apply it MUST say so rather
	// than merge the leaf under its pre-rename axis names. Go applies
	// `index_set_rename` at every mount form, so it never raises this; the
	// constant exists because the code table is cross-language uniform.
	CodeSubsystemIndexSetRenameUnsupportedMountForm = "subsystem_index_set_rename_unsupported_mount_form"

	// CodeLiftOverInvalid / CodeLiftOverUnsupported: a §4.7 mount edge's
	// `lift_over` is malformed, or lifts a component whose equations cannot be
	// written per cell.
	CodeLiftOverInvalid     = "lift_over_invalid"
	CodeLiftOverUnsupported = "lift_over_unsupported"

	// CodeMountFormUnsupported: a §4.7 `{ref}` mount at a form a binding does
	// not implement (esm-spec §4.7 "Two mount forms, one mechanism"), refused at
	// load and pointing at the entry rather than decoded as an empty component.
	// Every binding implements both mount forms, so none raises it now; the
	// constant exists because the code table is cross-language uniform.
	CodeMountFormUnsupported = "mount_form_unsupported"
	// CodeElementTypeUncarried: a declared working precision reaches a construct
	// that cannot carry it (esm-spec §4.7 "Working precision crosses a mount",
	// §11.3.1) — a mounted leaf's `domain.element_type` that must be written onto
	// a reaction system, whose species and parameters have no per-variable
	// `element_type`.
	CodeElementTypeUncarried = "element_type_uncarried"
	// CodePrecisionChoiceConflict: an external precision choice conflicts with declarations (§11.3.3 P4).
	CodePrecisionChoiceConflict = "precision_choice_conflict"
	// CodeKeyPrecisionUnspecified: a variable with unspecified precision is used as a key (§11.3.3 P8).
	CodeKeyPrecisionUnspecified = "key_precision_unspecified"
	// CodeKeyPrecisionInsufficient: a binary32 key whose build-time values
	// binary32 cannot all represent (§11.3.3 P8). Go does not evaluate, so it
	// never raises it.
	CodeKeyPrecisionInsufficient = "key_precision_insufficient"
	// CodeOperatorParamUnread: a definition parameter its body never names, a
	// validation warning (esm-spec §9.6.1, §9.6.6).
	CodeOperatorParamUnread = "operator_param_unread"
	// CodeToleranceBelowWorkingPrecision: a relative tolerance below 2⁻²² for
	// a Float32 state (esm-spec §11.3.2), or for binary32 state storage chosen
	// by an external consumer (§11.3.3 P7). Go does not integrate, so it never
	// raises it; the constant exists because the code table is cross-language
	// uniform.
	CodeToleranceBelowWorkingPrecision = "tolerance_below_working_precision"
)

// --- Diagnostic codes: running an arrayed definition (esm-spec §6.3.1). ---
const (
	// CodeIndexedDefinitionUnsupportedForm: a bare-index observed definition
	// `index(V, k…) ~ rhs` outside the runnable form (the RHS is not a `faq`
	// whose `output_idx` names the subscripts in order), refused when a
	// simulating binding builds the model. Go does not simulate, so it never
	// raises this; the constant exists because the code table is
	// cross-language uniform.
	CodeIndexedDefinitionUnsupportedForm = "indexed_definition_unsupported_form"
)

// --- Diagnostic codes: structural validation, per ESM Libraries Spec Section
// 3.4. The names and values are pinned by tests/invalid/expected_errors.json. ---
const (
	ErrorEquationCountMismatch = "equation_count_mismatch"
	ErrorUndefinedVariable     = "undefined_variable"
	ErrorUndefinedSpecies      = "undefined_species"
	// ErrorUndefinedParameter: a bare name in a reaction rate that the system
	// does not declare.
	ErrorUndefinedParameter  = "undefined_parameter"
	ErrorUndefinedSystem     = "undefined_system"
	ErrorUndefinedOperator   = "undefined_operator"
	ErrorUnresolvedScopedRef = "unresolved_scoped_ref"
	// ErrorEventAffectsParameter is raised when an event `affects` LHS names a
	// PARAMETER. From esm 1.0.0 events affect unknowns only: a parameter that
	// changes during a run carries its own `update` block (esm-spec §5.4), so
	// there is no `discrete_parameters` list to be missing from and the write is
	// wrong outright rather than wrong-unless-declared.
	ErrorEventAffectsParameter = "event_affects_parameter"
	// ErrorEquationDefinesParameter is raised when an equation's left-hand side
	// names a PARAMETER — bare, indexed, inside a `faq`, or through a scoped
	// reference into a subsystem (esm-spec §6.3.1). An equation defines unknowns
	// only.
	ErrorEquationDefinesParameter = "equation_defines_parameter"
	// ErrorUnboundIndexSymbol is raised when a string subscript of an `index`
	// on an equation's left-hand side names no declared variable or
	// metaparameter and no `faq` binds it (esm-spec §6.3.1).
	ErrorUnboundIndexSymbol = "unbound_index_symbol"
	// ErrorDataSourceUndefined is raised when a parameter's `update.source` names
	// no declared `data_sources` entry (esm-spec §8.5).
	ErrorDataSourceUndefined = "data_source_undefined"
	// ErrorRecordsPerSampleInvalid is raised for the deprecated
	// `from.records_per_sample` on a rule that is not `data`, or for a written
	// `records_per_sample` (the rule's own, else the source's
	// `temporal.records_per_sample`) that disagrees with the number of records
	// the parameter's record shape gives it (esm-spec 8.5.1).
	ErrorRecordsPerSampleInvalid = "records_per_sample_invalid"
	// ErrorRecordAxisInvalid is raised for an index set carrying
	// `"records": true` whose size is not 2 (esm-spec 8.5.1 rule 1).
	ErrorRecordAxisInvalid = "record_axis_invalid"
	// ErrorRecordAxisMisplaced is raised when a data-fed parameter's record
	// shape names a record axis anywhere but first, or its several record
	// shapes disagree about beginning with one (esm-spec 8.5.1 rule 2).
	ErrorRecordAxisMisplaced = "record_axis_misplaced"
	// ErrorRecordAxisTimeInvariantSource is raised when a data-fed parameter's
	// record shape begins with a record axis while its source declares no
	// `temporal` block or no `temporal.start` (esm-spec 8.5.1 rule 3).
	ErrorRecordAxisTimeInvariantSource = "record_axis_time_invariant_source"
	// ErrorSystemKindMismatch is raised when a model's declared `system_kind`
	// contradicts the esm-spec §6.3.1 derivation.
	ErrorSystemKindMismatch = "system_kind_mismatch"
	ErrorNullReaction       = "null_reaction"
	ErrorEventVarUndeclared = "event_var_undeclared"
	ErrorUnitInconsistency  = "unit_inconsistency"
	ErrorICInReactionSystem = "ic_in_reaction_system"
	// ErrorUnitParseError is a declared unit string that denotes no real unit
	// ("not_a_unit"). It is a defect in the FILE — a hard error, distinct from
	// `unit_inconsistency` (a provable dimensional mismatch between two
	// resolvable units) — and is the code the shared corpus pins for
	// tests/invalid/unparseable_unit.esm.
	ErrorUnitParseError = "unit_parse_error"
	// CodeParseError is a text that is not an ESM document in the source format
	// it was read as (ParseMarkdown / ParseTypst, CONFORMANCE §5.58): an unknown
	// word, an unbalanced delimiter, a display with no `=`, an unclosed container.
	// A removed operator in such a text is `removed_op` instead.
	CodeParseError = "parse_error"
	// ErrorCircularDependency is a cycle in the cross-model reference graph:
	// ModelA's equations reference ModelB's variables and vice versa
	// (tests/invalid/circular_coupling.esm).
	ErrorCircularDependency = "circular_dependency"
	// ErrorReservedVariableName is a DECLARATION — a `variables` key, a species,
	// or a reaction parameter — spelled with a globally-scoped name: the
	// document's independent variable (`domain.independent_variable`, default
	// "t") or the §6.4 `_var` placeholder (esm-spec §4.9.1.1). Both are in scope
	// in every component and are resolved BY NAME ahead of the declaration maps
	// — creditIndependentVariable below is exactly that precedence — so the
	// declaration is unreachable and every reader silently receives the implicit
	// symbol instead of the declared quantity. Hard error: the document that
	// reported this (issue #200) validated clean and then read the simulation
	// clock in place of a fuel time-lag constant.
	// (tests/invalid/reserved_variable_name_*.esm).
	ErrorReservedVariableName = "reserved_variable_name"
	// ErrorDottedDeclarationKey is a component or declaration key — a
	// top-level model, reaction system or coupling role, or a `subsystems`,
	// `variables`, `species` or `parameters` key at any depth — that contains
	// `.` (esm-spec §4.9.1.3). A scoped reference is split on `.` and walked
	// segment by segment, so no reference can reach such a key, and a model
	// keyed `A.B` collides with model `A`'s subsystem `B`. The schema's
	// `ComponentKey` pattern refuses the same keys; this code is the
	// structural finding pinned at the key's pointer
	// (tests/invalid/dotted_declaration_key_*.esm).
	ErrorDottedDeclarationKey = "dotted_declaration_key"
	// ErrorEmptyDeclarationKey is an empty key in one of the maps
	// ErrorDottedDeclarationKey walks (esm-spec §4.9.1.6): the empty string is
	// not a usable segment of a scoped path. Reported at the key's pointer
	// (`/models/` for a model keyed "")
	// (tests/invalid/empty_declaration_key.esm).
	ErrorEmptyDeclarationKey = "empty_declaration_key"
	// ErrorDottedIndependentVariable is a `domain.independent_variable`
	// containing `.` (esm-spec §4.9.1.5). Every flat name of a declared
	// variable contains a `.`, so a dotted time symbol could equal one of them
	// and the flattened system could no longer tell the two apart. Reported at
	// `/domain/independent_variable`
	// (tests/invalid/dotted_independent_variable.esm).
	ErrorDottedIndependentVariable = "dotted_independent_variable"
	// ErrorDuplicateComponentKey is a key present in both the top-level
	// `models` and `reaction_systems` maps (esm-spec §4.9.1.4). The first
	// segment of a scoped reference is looked up in either map, so the two
	// share one namespace and a shared key makes `X.c` ambiguous. Reported at
	// the reaction system's pointer `/reaction_systems/<key>`
	// (tests/invalid/duplicate_component_key.esm).
	ErrorDuplicateComponentKey = "duplicate_component_key"
	// ErrorUnknownOverrideKey is an inline test's `initial_conditions` or
	// `parameter_overrides` key that matches no declared name under the esm-spec
	// §6.6.2 override-key rules (tests/invalid/unknown_override_key_*.esm).
	ErrorUnknownOverrideKey = "unknown_override_key"
	// ErrorAssertionRankMismatch is an assertion whose form does not match the
	// declared rank of the variable it names (esm-spec §6.6.5): pointwise on a
	// shaped variable, or `coords` / `reduce` on a scalar one
	// (tests/invalid/assertion_rank_mismatch_*.esm).
	ErrorAssertionRankMismatch     = "assertion_rank_mismatch"
	ErrorArrayOverrideWithoutShape = "array_override_without_shape"
	// An analytic reference reads the independent variable free (esm-spec §6.6.5).
	ErrorReferenceMentionsTime = "reference_mentions_time"
	// ErrorArrayDefaultWithoutShape is inline array data as the `default` of a
	// variable that declares no `shape` (esm-spec §6.3). Inline array data is a
	// SHAPED variable's value, so with no shape there is nothing for the array
	// to fill (tests/invalid/array_default_without_shape.esm).
	ErrorArrayDefaultWithoutShape = "array_default_without_shape"
	// ErrorInlineArrayShapeMismatch is inline array data — a shaped variable's
	// `default`, or a test's `parameter_overrides` / `initial_conditions` value —
	// whose nesting disagrees with the declared shape after metaparameter
	// folding: a wrong extent, a wrong rank, or a ragged array (esm-spec §6.3,
	// §6.6.2; tests/invalid/inline_array_shape_mismatch_*.esm).
	ErrorInlineArrayShapeMismatch = "inline_array_shape_mismatch"
	// ErrorAssertionCoordsInvalid is an assertion whose `coords` name a key that
	// is not an index set of the target's shape, pin a position whose resolved
	// index lies outside 1..size, or leave an axis of extent > 1 unpinned
	// (esm-spec §6.6.5 convention 1; tests/invalid/assertion_coords_invalid_*.esm).
	ErrorAssertionCoordsInvalid = "assertion_coords_invalid"
	// ErrorDuplicateNodeID is two or more expression nodes in one document
	// carrying the same `id` (esm-spec §4.7: `from_faq` resolves at document
	// scope, so an id is unique per document; tests/invalid/duplicate_node_id.esm).
	// validate() reports it at every such node; building a reference graph
	// (ResolveReferences) refuses the document with it.
	ErrorDuplicateNodeID = "duplicate_node_id"
	// ErrorConflictingDerivative is a species that both an explicit `D(X)`
	// equation and a reaction determine, with no `operator_compose` that sums
	// the two (esm-libraries-spec §4.7.5). Flatten refuses it with
	// ConflictingDerivativeError.
	ErrorConflictingDerivative = "conflicting_derivative"
)

// --- Diagnostic codes: structural validation, peers of the Error* block
// above. ---
const (
	CodeValidationFailed      = "validation_failed"
	CodeUnknownExpressionType = "unknown_expression_type"

	// CodeDuplicateReactionSpecies is a warning-level code: a species appears
	// more than once in a reaction's substrate/product list. Advisory only —
	// it does not invalidate the document.
	CodeDuplicateReactionSpecies = "duplicate_reaction_species"

	// A data source entry requires `kind` and `source.url_template`. A source
	// declares no variables; the file variable and units are checked on the
	// consuming PARAMETER instead -- by the schema, since both are required
	// there.
	CodeMissingDataSourceKind        = "missing_data_source_kind"
	CodeMissingDataSourceURLTemplate = "missing_data_source_url_template"

	// codeDataSourceURLUnresolved is raised at LOAD time when a
	// `data_sources[*].source.url_template` (or a `mirrors` entry) cannot be
	// resolved to a URL (esm-spec §8.2.1): an unexpanded `${VAR}` -- §8.2 does
	// not expand environment variables into a source's location at all -- or a
	// resolved path carrying a `?` or `#`. Unlike the code above it is not a
	// StructuralError: the document is schema-valid and the failure is the
	// resolver's. The message names the offending data source and template.
	codeDataSourceURLUnresolved = "data_source_url_unresolved"

	// codeURLSubstitutionUnknownName: a mount edge's `url_substitutions` key
	// names no bare `{name}` placeholder of any `url_template` or `mirrors`
	// entry of the referenced document's `data_sources` (esm-spec §4.7
	// "Binding a data source's location at the mount") -- the data-source
	// mirror of `subsystem_index_set_rename_unknown_name`: a mount edge never
	// invents a name. Unexported for the reason codeDataSourceURLUnresolved
	// is: it only ever appears in the text of a load error, and the
	// cross-binding contract is the STRING (pinned in
	// tests/conformance/url_substitutions/manifest.json).
	codeURLSubstitutionUnknownName = "url_substitution_unknown_name"

	// codeDataSourceMergeConflict: two mounts contribute the same
	// `data_sources` name to one mounting document with entries that are not
	// identical after `url_substitutions` and §8.2.1 resolution, and the
	// mounting document does not declare that name itself (esm-spec §4.7 "A
	// mounted document's data sources"). Unexported for the same reason as the
	// two codes above.
	codeDataSourceMergeConflict = "data_source_merge_conflict"

	// codeDeprecatedOp is the load-time WARNING (not an error) for a document
	// that spells the deprecated `neg` or `pow` (or `neg` as a `broadcast`
	// `fn`); the wire boundary rewrites each to unary `-` / `^` (esm-spec §4.2
	// "Deprecated ops", deprecated_ops.go).
	codeDeprecatedOp = "deprecated_op"

	// codeDeprecatedSystemKind is the load-time WARNING (not an error) for a
	// document whose model declares `"system_kind": "pde"`, a value esm 2.4.0
	// dropped: it is ignored and the model is treated as its derived kind
	// (deprecated_system_kind.go).
	codeDeprecatedSystemKind = "deprecated_system_kind"

	// codeDeprecatedRecordsPerSample is the load-time WARNING (not an error)
	// for a document that writes the deprecated `from.records_per_sample` or
	// `temporal.records_per_sample` (esm-spec §8.3, §8.5.1; removed at esm
	// 3.0.0). Unexported for the same reason as the codes above: it only ever
	// appears in the text of the stderr warning.
	codeDeprecatedRecordsPerSample = "deprecated_records_per_sample"
)

// --- Diagnostic codes: §9.3 enum lowering (raised via newEnumLoweringError
// from lower_enums.go). ---
const (
	// CodeUnknownEnum: an `enum` node names an enum the file does not declare.
	CodeUnknownEnum = "unknown_enum"
	// CodeUnknownEnumSymbol: an `enum` node names a symbol its enum does not
	// declare.
	CodeUnknownEnumSymbol = "unknown_enum_symbol"
	// CodeInvalidEnumArity: an `enum` node does not carry exactly two
	// arguments.
	CodeInvalidEnumArity = "invalid_enum_arity"
	// CodeInvalidEnumArg: an `enum` node argument is not a string.
	CodeInvalidEnumArg = "invalid_enum_arg"
	// CodeEnumDuplicateValue: two symbols of ONE `enums` entry map to the same
	// integer (esm-spec §9.3). Raised on the block itself, whether or not an
	// `enum` op names either symbol; values MAY coincide across enums.
	CodeEnumDuplicateValue = "enum_duplicate_value"
)

// --- Diagnostic codes: expression EVALUATION (EvaluationError, raised from
// expression.go). `unlowered_operator` is a cross-binding wire code — Julia and
// TypeScript emit exactly this string — so it belongs in the registry rather
// than at the call site. ---
const (
	// CodeUnloweredOperator: evaluation reached a rewrite-target op — one
	// OUTSIDE the esm-spec §4.2 evaluable core (a spatial or right-hand-side
	// `D`, a user op) — that no rewrite rule eliminated.
	CodeUnloweredOperator = "unlowered_operator"
	// CodeUnevaluableOperator: evaluation reached an op that IS in the esm-spec
	// §4.2 evaluable core but that this evaluator has no rule for (esm-spec
	// §9.6.6): an array/query or value-invention op, or an `enum` that should
	// have been lowered at load. The complement of CodeUnloweredOperator.
	CodeUnevaluableOperator = "unevaluable_operator"
	// CodeDerivedIndexSetUnmaterialized: an expression ranges over a
	// `kind: "derived"` index set whose producer could not be materialized at
	// build (esm-spec §9.6.6). Registered for the cross-binding vocabulary;
	// this binding has no simulator, so nothing here raises it.
	CodeDerivedIndexSetUnmaterialized = "derived_index_set_unmaterialized"
	// CodeValueInventionKeyOutOfRange: a `distinct` key or value-invention
	// `join` column evaluates to NaN at build (a lib/relational.esm key
	// template's out-of-range component; esm-spec §9.6.6). Registered for the
	// cross-binding vocabulary; this binding has no simulator, so nothing here
	// raises it.
	CodeValueInventionKeyOutOfRange = "value_invention_key_out_of_range"
	// CodeFAQArrayBody: a `faq` with no output index has a computed or literal
	// array in its `expr` or `filter`, refused at build (esm-spec §4.3.1).
	// Registered for the cross-binding vocabulary; this binding has no
	// simulator, so nothing here raises it.
	CodeFAQArrayBody = "faq_array_body"
	// CodeUnsupportedConstruct: a continuous or discrete event, or an implicit
	// equation, reached an evaluator that cannot run it (esm-spec §9.6.6). Go does not simulate,
	// so it never raises this; the constant keeps the §9.6.6 vocabulary uniform.
	CodeUnsupportedConstruct = "unsupported_construct"
	// CodeCallbackUnregistered: an equation reads a `callback` coupling variable
	// and no callback supplies it at construction (esm-spec §9.6.6). Go does not
	// simulate, so it never raises this.
	CodeCallbackUnregistered = "callback_unregistered"
	// CodeDataSourceUnbound: a data-fed parameter (an `update` of
	// `kind: "data"`, esm-spec §5.4/§8.5) reached a build with nothing bound to
	// it -- no provider, no loaded array, no caller-supplied `p` value
	// (esm-spec §9.6.6, CONFORMANCE_SPEC §5.46). The complement of
	// ErrorDataSourceUndefined, which this binding DOES raise: that is the
	// validator's finding about a source name resolving to nothing, this is the
	// build's finding about a source that resolves and that nothing supplied
	// data for. Go does not simulate, so nothing here raises it; the constant
	// keeps the §9.6.6 vocabulary uniform.
	CodeDataSourceUnbound = "data_source_unbound"
	// CodeDataSourceReaderUnresolved: `providers_from_document` was to build a
	// data source (one the caller named, or, when it named none, one a parameter
	// reads) that declares no `metadata.esio_format` (esm-spec §8.1.1). Refused,
	// never skipped: a skipped source leaves its consumers on their `default`.
	// Go builds no providers, so nothing here raises it; the constant keeps the
	// §9.6.6 vocabulary uniform.
	CodeDataSourceReaderUnresolved = "data_source_reader_unresolved"
	// CodeCompilerUnknown: `esm_problem`'s `compiler` option named a value
	// outside the closed vocabulary of API_SPEC §5.8 (`interpreter`, `native`,
	// `xla`, `mtk`, `sympy`, `jax`).
	CodeCompilerUnknown = "compiler_unknown"
	// CodeCompilerUnavailable: the named compiler is in the vocabulary, but
	// this binding, build or process cannot provide it; the message names what
	// to load or build. Never answered by running a different compiler
	// (esm-libraries-spec §2.5.10).
	CodeCompilerUnavailable = "compiler_unavailable"
	// CodeCompilerRefusedRule: the chosen compiler cannot run this document.
	// Raised at build, naming the compiler, the rule (an equation or an
	// observed, component-qualified) and the reason.
	CodeCompilerRefusedRule = "compiler_refused_rule"
	// CodeRangeHaloInsufficient: a tile reads an in-domain cell outside its
	// storage box with no periodic image in it (API_SPEC §5.8,
	// "Range-restricted right-hand sides").
	CodeRangeHaloInsufficient = "range_halo_insufficient"
	// CodeRangeGlobalLocality: a tile restriction or halo report meets a 0-d
	// state write, or a contraction, scan or data-dependent gather along a
	// decomposed axis.
	CodeRangeGlobalLocality = "range_global_locality"
	// CodeRangeSelectionWritesIncomplete: an operator selection's `writes`
	// omits a variable one of its selected contributions writes.
	CodeRangeSelectionWritesIncomplete = "range_selection_writes_incomplete"
	// CodeRangeBoxInvalid: a malformed decomposition, tile box or lane-set list.
	CodeRangeBoxInvalid = "range_box_invalid"
	// CodeStrippedProblemNotSolvable: `solve` or `init` on a Problem `strip`
	// removed constructs from (API_SPEC §5.8, "Strip and expose").
	CodeStrippedProblemNotSolvable = "stripped_problem_not_solvable"
	// CodeKernelOutputUnresolved: a kernel spec's output, `dt_params` entry or
	// map target does not resolve against the stripped flattened system.
	CodeKernelOutputUnresolved = "kernel_output_unresolved"
	// CodeAffectReadsPostValue: an event affect compiled as a kernel reads,
	// bare, a variable its event also assigns.
	CodeAffectReadsPostValue = "affect_reads_post_value"
)

// The compiler and range codes above are registered, never raised here: Go does
// not simulate, and the §9.6.6 code table is cross-language uniform.

// --- Spec enum literal: ModelVariable.Type (esm-spec §6.3). esm 1.0.0 declares
// exactly TWO. Whether an unknown is a state, an observed, or an algebraic
// unknown, and whether a parameter is Brownian or discrete, is DERIVED: call
// the classification functions in classify.go (esm-spec §6.3.1). ---
const (
	// VarTypeUnknown is a quantity the solver solves for; its behaviour is
	// stated by the model's `equations` and nowhere else.
	VarTypeUnknown = "unknown"
	// VarTypeParameter is a quantity supplied to the solver, valued by
	// `default` or a `distribution` and optionally refreshed by an `update`.
	VarTypeParameter = "parameter"
)

// --- Spec enum literal: AST op names used across more than one file
// (esm-spec §4.2 / §9). applyExpressionTemplateOp already lives in
// lower_expression_templates.go and is intentionally not redeclared here. ---
const (
	OpDerivative = "D"         // derivative op (structural time derivative, or a spatial rewrite target)
	OpIC         = "ic"        // initial-condition wrapper
	OpConst      = "const"     // inline literal payload node
	OpEnum       = "enum"      // enum symbol (lowered to const at load)
	OpMakearray  = "makearray" // hyper-rectangular array constructor
)

// --- Spec enum literal: Model.SystemKind and the ode/dae DAE classification
// (esm-spec §6 / dae.go). ---
const (
	SystemKindODE       = "ode"
	SystemKindDAE       = "dae"
	SystemKindNonlinear = "nonlinear"
	SystemKindSDE       = "sde"
	// SystemKindPDE is the DEPRECATED declared value "pde" (esm 2.4.0): no
	// derivation produces it, and a model that declares it is treated as its
	// derived kind (DeclaredSystemKind) with a `deprecated_system_kind` warning.
	SystemKindPDE = "pde"
)

// --- Spec default: the independent variable when Domain.IndependentVariable
// is unset (esm-spec §11; dae.go defaults to this). ---
const DefaultIndepVar = "t"

// operatorPlaceholderVar is the esm-spec §6.4 placeholder an operator-style
// model uses for the state it operates on ("D(_var, t) ~ -u*D(_var, wrt: x)"). When
// the model is coupled via `operator_compose` it is substituted with each
// matching state variable of the target system, so it is a legal reference — in
// equations and in event affects alike — and never an undeclared variable.
const operatorPlaceholderVar = "_var"

// --- Diagnostic SEVERITY levels: the values StructuralError.Level and
// ValidationMessage.Level carry on the wire.
//
// These are the last diagnostic vocabulary validate.go still spelled as bare
// literals after the Error* / Code* blocks moved here, and they are the same
// kind of thing: a value a consumer compares against, so the string is a
// contract and belongs beside the codes it qualifies. The values are unchanged.
//
// Only two are emitted. "info" appears in ValidationMessage.Level's field
// comment as an admissible value but is produced nowhere, so it gets no
// constant — a constant for a level nothing raises would advertise a severity
// this binding cannot report. ---
const (
	// LevelError is a document-INVALIDATING finding. It is also the value of an
	// UNSET Level: a StructuralError built without one is an error, which is why
	// isWarning tests for the warning rather than against the error.
	LevelError = "error"
	// LevelWarning is an ADVISORY finding that does not invalidate the document
	// (e.g. duplicate_reaction_species).
	LevelWarning = "warning"
)

// DiagnosticError is implemented by the package's code-bearing error types
// (EvaluationError, ExpressionTemplateError, RuleEngineError, EnumLoweringError,
// CoupleMultiplicativeNoTendencyError, CoupleAdditiveNoTendencyError,
// CoupleReplacementNotAlgebraicError, OperatorComposeNoMergeError,
// OperatorComposeAmbiguousBareNameError, OperatorComposeRequireMatchError,
// PlaceholderInstanceAmbiguousError, PlaceholderScopeNameTakenError,
// PlaceholderUnknownNotRepeatedError). It
// lets a caller recover the stable diagnostic code from any of them uniformly —
// errors.As(err, &de) then de.DiagnosticCode() — without switching over the
// concrete types. Each renders Error() in the shared "[code] message" form.
type DiagnosticError interface {
	error
	DiagnosticCode() string
}

// Compile-time assertions that every code-bearing error type satisfies
// DiagnosticError (and, by extension, renders Error() in the shared form).
var (
	_ DiagnosticError = (*EvaluationError)(nil)
	_ DiagnosticError = (*ExpressionTemplateError)(nil)
	_ DiagnosticError = (*RuleEngineError)(nil)
	_ DiagnosticError = (*EnumLoweringError)(nil)
	_ DiagnosticError = (*CoupleMultiplicativeNoTendencyError)(nil)
	_ DiagnosticError = (*CoupleAdditiveNoTendencyError)(nil)
	_ DiagnosticError = (*CoupleReplacementNotAlgebraicError)(nil)
	_ DiagnosticError = (*OperatorComposeNoMergeError)(nil)
	_ DiagnosticError = (*OperatorComposeAmbiguousBareNameError)(nil)
	_ DiagnosticError = (*OperatorComposeRequireMatchError)(nil)
	_ DiagnosticError = (*PlaceholderInstanceAmbiguousError)(nil)
	_ DiagnosticError = (*PlaceholderScopeNameTakenError)(nil)
	_ DiagnosticError = (*PlaceholderUnknownNotRepeatedError)(nil)
	_ DiagnosticError = (*PlaceholderAxisMissingError)(nil)
	_ DiagnosticError = (*variableMapTransformError)(nil)
)

// errorCodeAliases maps each diagnostic code esm 2.4.0 renamed to its new
// spelling (esm-spec §9.6.6, "Renamed codes"). This binding reports only the
// new codes; a harness or tool that matches an old spelling reads it through
// canonicalErrorCode.
var errorCodeAliases = map[string]string{
	"apply_expression_template_unknown_template":           CodeApplyExpressionTemplateUnknownTemplate,
	"apply_expression_template_bindings_mismatch":          CodeApplyExpressionTemplateBindingsMismatch,
	"apply_expression_template_recursive_body":             CodeApplyExpressionTemplateRecursiveBody,
	"apply_expression_template_invalid_declaration":        CodeApplyExpressionTemplateInvalidDeclaration,
	"apply_expression_template_version_too_old":            CodeApplyExpressionTemplateVersionTooOld,
	"template_constraint_unknown_index_set":                CodeTemplateConstraintUnknownIndexSet,
	"template_body_expansion_too_deep":                     CodeTemplateBodyExpansionTooDeep,
	"template_library_illegal_payload":                     CodeTemplateLibraryIllegalPayload,
	"subsystem_ref_is_template_library":                    CodeSubsystemRefIsTemplateLibrary,
	"template_inject_target_unknown":                       CodeTemplateInjectTargetUnknown,
	"template_inject_target_not_component":                 CodeTemplateInjectTargetNotComponent,
	"template_inject_target_is_loader":                     codeOperatorInjectTargetIsLoader,
	"template_body_references_coupling_rewritten_variable": CodeTemplateBodyReferencesCouplingRewrittenVariable,
	"template_body_references_pushdown_rewritten_variable": codeOperatorBodyReferencesPushdownRewrittenVariable,
	"template_import_unknown_name":                         CodeTemplateImportUnknownName,
	"template_import_not_library":                          CodeTemplateImportNotLibrary,
	"template_import_index_set_conflict":                   CodeTemplateImportIndexSetConflict,
	"template_import_unresolved":                           CodeTemplateImportUnresolved,
	"template_import_rename_unknown_name":                  CodeTemplateImportRenameUnknownName,
	"template_import_rename_invalid":                       CodeTemplateImportRenameInvalid,
	"template_import_rename_collision":                     CodeTemplateImportRenameCollision,
	"template_import_name_conflict":                        CodeTemplateImportNameConflict,
	"template_import_version_too_old":                      CodeTemplateImportVersionTooOld,
	"template_import_rebind_unknown_name":                  CodeTemplateImportRebindUnknownName,
	"template_import_cycle":                                CodeTemplateImportCycle,
	"template_import_is_coupling_library":                  CodeTemplateImportIsCouplingLibrary,
}

// canonicalErrorCode returns the current spelling of a diagnostic code: code
// itself, or the new code an old (esm < 2.4.0) spelling is an alias of
// (esm-spec §9.6.6).
func canonicalErrorCode(code string) string {
	if n, ok := errorCodeAliases[code]; ok {
		return n
	}
	return code
}

// --- Diagnostic code: the §4.2 special-function version gate (raised via
// newETErr at the wire boundary; special_function_gate.go). ---
const (
	// CodeSpecialFunctionVersionTooOld: a document declaring esm < 2.6.0 has
	// an expression node whose `op` is gamma, loggamma, erf or erfc.
	CodeSpecialFunctionVersionTooOld = "special_function_version_too_old"
)
