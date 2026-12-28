//! Top-level validation surface for ESM files.
//!
//! This module owns the public [`ValidationResult`] / [`SchemaError`] /
//! [`StructuralError`] types and the orchestrator entry points
//! ([`validate`], [`validate_text`], [`validate_complete`]). The
//! actual checks are delegated to:
//!
//! - [`crate::structural`] — equation balance, model references, reactions,
//!   discrete events, and inter-model dependency cycles.
//! - [`crate::coupling`] — coupling-entry well-formedness and scoped
//!   references between systems.
//!
//! The [`SystemInfo`] map produced by [`build_system_reference_map`] is the
//! shared input both submodules consume.

use crate::EsmFile;
use crate::parse::LoadOptions;
use crate::types::HasSubsystems;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Result of structural validation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationResult {
    /// Schema validation errors
    pub schema_errors: Vec<SchemaError>,
    /// Structural validation errors
    pub structural_errors: Vec<StructuralError>,
    /// Dimensional-analysis findings that did not invalidate the document
    /// (see [`UnitWarning`]).
    pub unit_warnings: Vec<UnitWarning>,
    /// Non-unit diagnostics that do not invalidate the document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ValidationWarning>,
    /// Whether validation passed (no schema or structural errors)
    pub is_valid: bool,
}

/// Whether some differential state of `file` integrates in binary32: its own
/// `element_type`, else the document's (esm-spec §11.3.2). A mounted leaf's
/// precision arrives stamped onto its variables (§4.7), so it is read the
/// same way.
fn has_float32_state(file: &EsmFile) -> bool {
    use crate::types::{TreeOrder, component_tree};
    let document = file
        .domain
        .as_ref()
        .and_then(|d| d.element_type.as_deref())
        .unwrap_or("Float64");
    let models = file.models.iter().flat_map(|models| models.values());
    let model_state = models
        .flat_map(|model| component_tree(model, "", "", TreeOrder::Declared))
        .any(|visit| {
            let component = visit.component;
            component
                .equations
                .iter()
                .filter_map(|eq| crate::simulate_array::derivative_target(&eq.lhs))
                .filter_map(|name| component.variables.get(name))
                .any(|v| v.element_type.as_deref().unwrap_or(document) == "Float32")
        });
    // A species has no `element_type` of its own.
    let species = || {
        file.reaction_systems
            .iter()
            .flat_map(|systems| systems.values())
            .flat_map(|rs| component_tree(rs, "", "", TreeOrder::Declared))
            .any(|visit| !visit.component.species.is_empty())
    };
    model_state || (document == "Float32" && species())
}

/// An advisory validation finding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationWarning {
    /// Stable diagnostic code.
    pub code: String,
    /// JSON pointer to the declaration.
    pub path: String,
    /// Human-readable diagnostic.
    pub message: String,
}

impl ValidationResult {
    /// Check if there are any errors (schema or structural)
    pub fn has_errors(&self) -> bool {
        !self.schema_errors.is_empty() || !self.structural_errors.is_empty()
    }

    /// Structural errors, cloned (legacy shim: prefer reading
    /// `structural_errors` — and `schema_errors`, which this does NOT
    /// include — directly).
    #[deprecated(note = "read the structural_errors / schema_errors fields directly")]
    pub fn errors(&self) -> Vec<StructuralError> {
        self.structural_errors.clone()
    }
}

/// A dimensional-analysis finding surfaced by validation.
///
/// Despite the name — kept for wire compatibility, it is the `unit_warnings`
/// field of the spec's `ValidationResult` (CONFORMANCE_SPEC §3.1) — a
/// `UnitWarning` is not necessarily advisory. [`code`](Self::code) says whether
/// the finding states a defect in the FILE or a limit of the ANALYSIS:
///
/// * `dimensional_mismatch` — a PROVABLE inconsistency (metres plus kilograms,
///   an equation whose sides cannot agree).
/// * `unparseable_unit` — a declared unit string that denotes no real unit.
/// * `analysis` — the checker could not DETERMINE a dimension (an unknown
///   variable, a symbolic exponent, an op with no dimensional rule). This
///   reports what the checker could not conclude, not a defect in the file.
///
/// The classification is decided AT THE POINT the finding is raised (never
/// recovered later from the prose, so rewording a message can never silently
/// change its severity) — see [`crate::units::UnitSeverity`]. In this binding
/// the defect-bearing kinds are promoted at that same decision point:
/// `dimensional_mismatch` becomes a `unit_inconsistency`
/// [`StructuralError`] and `unparseable_unit` a `unit_parse_error` one, so what
/// remains here is the non-blocking `analysis` residue. Mirrors Go's
/// `UnitWarning` (`pkg/earthsci-ast-go/pkg/esm/validate.go`) field for field, so
/// the two serialize identically.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnitWarning {
    /// RFC 6901 JSON Pointer to the equation/expression (see
    /// [`StructuralError::path`]). `""` when the raise site has no pointer.
    pub path: String,
    /// Finding kind, and the whole of the severity policy:
    /// `dimensional_mismatch` | `unparseable_unit` | `analysis` |
    /// `units_dimensionless_literal_mismatch` (a warning, esm-spec §4.8.6). See the
    /// `UNIT_FINDING_*` constants in [`crate::units`].
    pub code: String,
    /// Human-readable description of the finding.
    pub message: String,
    /// Inferred units of the LHS; `""` when the checker did not determine them
    /// (which is the norm for an `analysis` finding — not determining a
    /// dimension is what makes it one).
    pub lhs_units: String,
    /// Inferred units of the RHS; `""` when not determined.
    pub rhs_units: String,
}

/// A schema validation error
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaError {
    /// Path to the problematic element
    pub path: String,
    /// Error message
    pub message: String,
    /// Keyword that failed (e.g., "required", "type", "enum")
    pub keyword: String,
}

/// A structural validation error
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuralError {
    /// Path to the problematic element
    pub path: String,
    /// Error code (matching spec codes)
    pub code: StructuralErrorCode,
    /// Error message
    pub message: String,
    /// Additional error details
    pub details: serde_json::Value,
}

pub use crate::diagnostic::StructuralErrorCode;

/// Perform structural validation on an ESM file
///
/// **Note**: This function performs ONLY structural validation, not schema validation.
/// For comprehensive validation (both schema and structural), use `validate_text()` instead.
///
/// This function runs the structural checks (delegating to
/// [`crate::structural`] and [`crate::coupling`]):
/// - All variable references are defined (including scoped refs resolved via
///   the subsystem hierarchy)
/// - Equation-unknown balance (ODE count vs. state variables)
/// - Observed variables carry expressions
/// - Discrete/continuous event references
/// - Reaction species/stoichiometry consistency
/// - Coupling-entry well-formedness
/// - Dimensional consistency of equations — reported as `unit_warnings`,
///   never as errors
///
/// # Arguments
///
/// * `esm_file` - The ESM file to validate (already parsed and schema-validated)
///
/// # Returns
///
/// * `ValidationResult` - Structural validation results (schema_errors will always be empty)
///
/// # Examples
///
/// ```rust
/// use earthsci_ast::{validate, load_string, EsmFile, Metadata};
///
/// let json_str = r#"
/// {
///   "esm": "2.0.0",
///   "metadata": {"name": "test"},
///   "models": {"simple": {"variables": {}, "equations": []}}
/// }
/// "#;
///
/// // First load and parse (includes schema validation)
/// let esm_file = load_string(json_str).unwrap();
///
/// // Then do structural validation
/// let result = validate(&esm_file);
/// assert!(result.is_valid);
/// assert!(result.schema_errors.is_empty()); // Always empty for this function
/// ```
pub fn validate(esm_file: &EsmFile) -> ValidationResult {
    validate_scoped(esm_file, ValidationScope::Full)
}

/// Which findings [`validate_scoped`] looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValidationScope {
    /// Every finding: [`validate`].
    Full,
    /// The reference-integrity findings a build refuses on (an undeclared
    /// variable, parameter, species, system, index set or data source, an
    /// unresolved scoped reference, an undeclared event variable, a missing
    /// required field), with the same paths and in the same order as
    /// [`validate`] reports them; the checks that report only other codes are
    /// skipped.
    References,
}

/// [`validate`], limited to `scope`.
pub(crate) fn validate_scoped(esm_file: &EsmFile, scope: ValidationScope) -> ValidationResult {
    let schema_errors = Vec::new();
    let mut structural_errors = crate::coupling_imports::coupling_library_role_errors(esm_file);
    if scope == ValidationScope::Full {
        // esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6: a key or independent
        // variable no scoped path can carry.
        structural_errors.extend(crate::structural::declaration_name_errors(esm_file));
        // esm-spec §4.9.1.4: a model and a reaction system sharing a key.
        structural_errors.extend(crate::structural::duplicate_component_key_errors(esm_file));
        // esm-libraries-spec §4.7.5: a species a model equation and a reaction
        // both determine.
        structural_errors.extend(crate::structural::conflicting_derivative_errors(esm_file));
    }
    let mut unit_warnings = Vec::new();

    // First validate schema if we have access to JSON
    // Note: In practice, this would be called with the original JSON string
    // For now, we focus on structural validation

    // Build system reference map for scoped reference validation
    let system_refs = build_system_reference_map(esm_file);
    // The units of every top-level scoped reference, parsed once for all
    // components (each layers its own names over it).
    let document_units = crate::units::document_scoped_units(esm_file);

    let names = crate::structural::DocumentReferenceNames::new(esm_file);

    // Validate models
    if let Some(ref models) = esm_file.models {
        for (model_name, model) in models {
            crate::structural::validate_model(
                esm_file,
                model_name,
                model,
                &system_refs,
                &document_units,
                &names,
                scope,
                &mut structural_errors,
                &mut unit_warnings,
            );
        }

        // Check for circular dependencies between models
        if scope == ValidationScope::Full {
            // esm-spec §4.7: an expression-node `id` is unique per document.
            structural_errors.extend(crate::reference_resolution::duplicate_node_id_errors(
                esm_file,
            ));
            crate::structural::check_circular_dependencies_in_models(
                esm_file,
                models,
                &mut structural_errors,
            );
            // Full bound validation at every depth (esm-spec §6.3.2).
            // Flatten only checks that bound references resolve.
            crate::variable_bounds::validate_variable_bounds(
                esm_file,
                &system_refs,
                false,
                &mut structural_errors,
            );
        }
    }

    // Validate reaction systems
    if let Some(ref reaction_systems) = esm_file.reaction_systems {
        for (rs_name, rs) in reaction_systems {
            crate::structural::validate_reaction_system(
                esm_file,
                rs_name,
                rs,
                &system_refs,
                &document_units,
                &names,
                &mut structural_errors,
            );
        }
    }

    // esm-spec §4.8.6: where a nonzero bare literal read as dimensionless would
    // turn a passing or skipped unit check into a mismatch. Warnings only at
    // this stage — they never reach `structural_errors` or `is_valid`.
    if scope == ValidationScope::Full {
        for (path, message) in
            crate::units::dimensionless_literal_findings(esm_file, &document_units)
        {
            unit_warnings.push(UnitWarning {
                path,
                code: crate::units::UNIT_FINDING_DIMENSIONLESS_LITERAL.to_string(),
                message,
                lhs_units: String::new(),
                rhs_units: String::new(),
            });
        }
    }

    // esm-spec §11.3.3 P8: an unspecified variable used directly as an
    // equality or join key cannot be evaluated in binary32.
    let mut warnings = Vec::new();
    if scope == ValidationScope::Full {
        warnings.extend(
            crate::precision_infer::unspecified_keys(esm_file)
                .into_iter()
                .map(|site| ValidationWarning {
                    code: crate::diagnostic::codes::KEY_PRECISION_UNSPECIFIED.to_string(),
                    path: site.path,
                    message: site.message,
                }),
        );
        // esm-spec §9.6.1: a definition parameter its body never names.
        warnings.extend(unread_operator_params(esm_file));
        crate::assertion_tolerance::absolute_tolerance_warnings(esm_file, &mut warnings);
    }

    // An inline test's assertion targets, override keys and assertion ranks
    // (esm-spec §6.6.2, §6.6.3, §6.6.5).
    crate::inline_test_checks::validate_inline_tests(esm_file, &mut structural_errors);

    // A parameter `update` of kind `data` names a `data_sources` entry, which
    // MUST resolve (esm-spec §8.5, `data_source_undefined`). From esm 1.0.0 a
    // source is not a component, so an `update.source` is the only place a
    // source name can appear — and the only place it can be wrong.
    crate::structural::validate_data_source_references(esm_file, &mut structural_errors);
    // Record axes and the deprecated `records_per_sample` (esm-spec §8.5.1:
    // `record_axis_invalid`, `record_axis_misplaced`,
    // `record_axis_time_invariant_source`, `records_per_sample_invalid`).
    crate::structural::validate_record_axes(esm_file, &mut structural_errors);

    // A library's edges are checked against its roles, independent of an assembly.
    if esm_file.coupling_roles.is_none() {
        if let Some(ref coupling) = esm_file.coupling {
            crate::coupling::validate_coupling(
                coupling,
                &system_refs,
                esm_file,
                &mut structural_errors,
            );
        }
        // esm-spec §10.10.3: a mis-bound `coupling_import` is a bad edge, and the
        // coupled-system reference check MUST see the expanded edges.
        crate::coupling::validate_imported_coupling(esm_file, &system_refs, &mut structural_errors);
    }

    let floor = crate::precision::FLOAT32_RELTOL_FLOOR;
    if scope == ValidationScope::Full
        && has_float32_state(esm_file)
        && let Some(reltol) = esm_file.solver.as_ref().and_then(|s| s.reltol)
        && reltol < floor
    {
        warnings.push(ValidationWarning {
            code: crate::diagnostic::codes::TOLERANCE_BELOW_WORKING_PRECISION.to_owned(),
            path: "/solver/reltol".to_owned(),
            message: format!("solver.reltol sets {reltol}, below the Float32 state floor {floor}"),
        });
    }
    let is_valid = schema_errors.is_empty() && structural_errors.is_empty();

    ValidationResult {
        schema_errors,
        structural_errors,
        unit_warnings,
        warnings,
        is_valid,
    }
}

/// Validate an ESM file completely (schema + structural validation)
///
/// This is the main validation function that performs both schema and structural validation.
/// Most users should use this function instead of the lower-level `validate()`.
///
/// # Arguments
///
/// * `json_str` - The original JSON string to validate
/// * `base_path` - Directory anchoring relative §4.7 subsystem refs and §9.7
///   template-import refs (esm-spec §9.7.2). `None` anchors them at the process
///   current directory; a caller that loaded the
///   document from a known file MUST pass the file's own directory so relative
///   refs resolve the same way `load_path` resolves them — otherwise a valid
///   document with relative refs is wrongly rejected.
///
/// # Returns
///
/// * `ValidationResult` - Comprehensive validation results with both schema and structural errors
pub fn validate_text(json_str: &str, base_path: Option<&std::path::Path>) -> ValidationResult {
    let json_value = match serde_json::from_str::<Value>(json_str) {
        Ok(value) => value,
        Err(je) => {
            return ValidationResult {
                schema_errors: vec![SchemaError {
                    path: "".to_string(),
                    message: format!("Invalid JSON: {je}"),
                    keyword: "format".to_string(),
                }],
                structural_errors: vec![],
                unit_warnings: vec![],
                warnings: vec![],
                is_valid: false,
            };
        }
    };
    // Relative refs anchor at the caller-provided base directory (mirrors
    // Python's `validate(base_path=…)`), or the working directory without one.
    let options = LoadOptions {
        base_path: base_path.map(std::path::Path::to_path_buf),
        ..Default::default()
    };
    match crate::parse::load_document_with_options(&json_value, &options) {
        Ok(esm_file) => validate_with_schema(&json_value, &esm_file),
        Err(e) => {
            // The wire contract (CONFORMANCE_SPEC.md §7.1.2) wants ONE schema
            // record per violation of the document as written, not the load's
            // collapsed message. A document the schema accepts was refused by a
            // later load stage: one record carries the refusal, keyed by its
            // diagnostic code when it has one.
            let mut schema_errors = crate::parse::collect_schema_errors(&json_value);
            if schema_errors.is_empty()
                && e.code() != Some(crate::diagnostic::codes::DUPLICATE_COMPONENT_KEY)
            {
                schema_errors.push(SchemaError {
                    path: "".to_string(),
                    message: format!("Failed to load ESM file: {e}"),
                    keyword: e.code().unwrap_or("parse").to_string(),
                });
            }
            // The structured `(code, path)` findings the refusal located (a
            // mount edge that does not resolve, an undeclared event variable,
            // an unresolvable coupling reference, a cross-scope cycle), so a
            // document refused at load still reports its pinned records.
            ValidationResult {
                schema_errors,
                structural_errors: e.findings().to_vec(),
                unit_warnings: vec![],
                warnings: vec![],
                is_valid: false,
            }
        }
    }
}

/// Deprecated alias of [`validate_text`].
///
/// API_SPEC.md §8 item 13 makes `validate` take a typed document everywhere
/// and names the text convenience `validate_text`. This alias is deprecated
/// and will be removed at the next major (API_SPEC.md §10).
#[deprecated(
    since = "0.2.0",
    note = "renamed to `validate_text` (API_SPEC.md §8 item 13)"
)]
pub fn validate_complete(json_str: &str, base_path: Option<&std::path::Path>) -> ValidationResult {
    validate_text(json_str, base_path)
}

/// Schema and structural validation of a loaded document: one schema record
/// PER violation of the document as written (RFC-6901 pointer + standard
/// keyword, not a single collapsed blob; CONFORMANCE_SPEC.md §7.1.2), then
/// [`validate`] of the typed file.
fn validate_with_schema(json_value: &Value, esm_file: &EsmFile) -> ValidationResult {
    let schema_errors = crate::parse::collect_schema_errors(json_value);
    let result = validate(esm_file);
    let is_valid = schema_errors.is_empty() && result.structural_errors.is_empty();
    ValidationResult {
        schema_errors,
        structural_errors: result.structural_errors,
        unit_warnings: result.unit_warnings,
        warnings: result.warnings,
        is_valid,
    }
}

/// `operator_param_unread` (esm-spec §9.6.1): every parameter of a
/// definition without `match` and not `reference_only` whose name is no string
/// anywhere in its `body` and no key of its `where`, in the top-level
/// `operators` block and in each block of a component of `models` or
/// `reaction_systems`, as loaded. A warning: its binding is dead, which is legal.
fn unread_operator_params(esm_file: &EsmFile) -> Vec<ValidationWarning> {
    fn names(v: &serde_json::Value, out: &mut HashSet<String>) {
        match v {
            serde_json::Value::String(s) => {
                out.insert(s.clone());
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| names(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| names(x, out)),
            _ => {}
        }
    }
    let tok = crate::json_visit::pointer_token;
    let mut blocks: Vec<(String, &serde_json::Value)> = Vec::new();
    if let Some(b) = &esm_file.expression_templates {
        blocks.push(("/operators".to_string(), b));
    }
    for (key, b) in esm_file.component_templates.iter().flatten() {
        if let Some((kind, name)) = key.split_once('.') {
            blocks.push((format!("/{kind}/{}/operators", tok(name)), b));
        }
    }
    let mut out = Vec::new();
    for (at, block) in blocks {
        let Some(block) = block.as_object() else {
            continue;
        };
        for (name, def) in block {
            let Some(def) = def.as_object() else { continue };
            if def.contains_key("match")
                || def
                    .get("reference_only")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
            {
                continue;
            }
            let mut read = HashSet::new();
            if let Some(body) = def.get("body") {
                names(body, &mut read);
            }
            if let Some(w) = def.get("where").and_then(serde_json::Value::as_object) {
                read.extend(w.keys().cloned());
            }
            let params = def.get("params").and_then(serde_json::Value::as_array);
            for (i, p) in params.into_iter().flatten().enumerate() {
                let Some(p) = p.as_str() else { continue };
                if read.contains(p) {
                    continue;
                }
                out.push(ValidationWarning {
                    code: crate::diagnostic::codes::OPERATOR_PARAM_UNREAD.to_string(),
                    path: format!("{at}/{}/params/{i}", tok(name)),
                    message: format!(
                        "operator definition '{name}' never reads its parameter '{p}': \
                         every binding of it is dead; drop the parameter (esm-spec §9.6.1)"
                    ),
                });
            }
        }
    }
    out
}

/// Build a map of all system references for scoped reference resolution.
///
/// Shared between [`crate::structural`] and [`crate::coupling`]; not part of
/// the public API.
pub(crate) fn build_system_reference_map(esm_file: &EsmFile) -> HashMap<String, SystemInfo> {
    let mut systems = HashMap::new();

    // Add models
    if let Some(ref models) = esm_file.models {
        for (name, model) in models {
            let variables: HashSet<String> = model.variables.keys().cloned().collect();
            // Parameter-typed variables also resolve as scoped `Model.param`
            // refs; expose them in `parameters` too so the reference map
            // classifies them correctly (structural.rs / coupling.rs read
            // `system.parameters`).
            let parameters: HashSet<String> = model
                .variables
                .iter()
                .filter(|(_, v)| v.var_type == crate::VariableType::Parameter)
                .map(|(k, _)| k.clone())
                .collect();
            systems.insert(
                name.clone(),
                SystemInfo {
                    variables,
                    parameters,
                    ..Default::default()
                },
            );

            // A scoped reference is a dot path of ARBITRARY DEPTH (esm-spec
            // §4.9.2): `EarthSystem.Atmosphere.Chemistry.O3` walks the
            // `subsystems` maps down and takes `O3` from the system it lands on.
            // Registering every nested subsystem under its FULL DOTTED PATH
            // turns that walk into a single prefix lookup for both the variable
            // resolver (structural.rs) and the coupling system position
            // (coupling.rs) — without it, any reference more than two segments
            // deep is a spurious `unresolved_scoped_ref`/`undefined_system`.
            register_subsystems(name, model, &mut systems);
        }
    }

    // Add reaction systems
    if let Some(ref reaction_systems) = esm_file.reaction_systems {
        for (name, rs) in reaction_systems {
            let species: HashSet<String> = rs.species.keys().cloned().collect();
            // Reaction-system parameters (rate constants, etc.) resolve as
            // scoped `RS.k1` refs; structural.rs reads `system.parameters`.
            let parameters: HashSet<String> = rs.parameters.keys().cloned().collect();
            systems.insert(
                name.clone(),
                SystemInfo {
                    species,
                    parameters,
                    ..Default::default()
                },
            );

            // Reaction systems nest too (esm-spec §4.9.2).
            register_subsystems(name, rs, &mut systems);
        }
    }

    // Data sources are DELIBERATELY not registered as systems. From esm 1.0.0
    // (RFC unified-variable-model D2) a source is not a component: it cannot be
    // a coupling endpoint, a subsystem, or the root of a scoped reference, and
    // it exposes no variables at all — the consuming PARAMETER names the source
    // in its `update` and owns the units. Registering one here would make
    // `<source>.<something>` resolve as a scoped reference, which is exactly
    // the shape 1.0.0 removes.

    // The instance scopes of operator models (esm-spec §6.4), which no
    // `subsystems` map holds.
    let intermediates = crate::flatten::document_intermediates(esm_file);
    for name in &intermediates.dependent {
        if let Some((system, name)) = name.rsplit_once('.')
            && let Some(info) = systems.get_mut(system)
        {
            info.placeholder_dependent.insert(name.to_string());
        }
    }
    for instance in intermediates.names.instances() {
        let Some((scope, name)) = instance.rsplit_once('.') else {
            continue;
        };
        let info = systems
            .entry(scope.to_string())
            .or_insert_with(|| SystemInfo {
                instance_scope: true,
                ..Default::default()
            });
        info.variables.insert(name.to_string());
        info.placeholder_dependent.insert(name.to_string());
    }

    systems
}

/// Register every subsystem below `component` — at arbitrary depth — under
/// its full dotted path (`Parent.Child`, `Parent.Child.Grandchild`, …).
///
/// A model subsystem's variables register as its `variables`, and those
/// typed `parameter` as its `parameters` too; a reaction subsystem's species
/// and parameters register as themselves. An unresolved `{"ref": …}` edge is
/// registered as an empty system, so that the PATH resolves (the file may
/// legitimately be inlined later) without claiming to know its contents.
fn register_subsystems<C: RegisteredMembers>(
    prefix: &str,
    component: &C,
    systems: &mut HashMap<String, SystemInfo>,
) {
    for (child_name, child) in component.subsystems().into_iter().flatten() {
        let path = format!("{prefix}.{child_name}");
        match child.as_inline() {
            Some(child) => {
                systems.insert(path.clone(), child.system_info());
                register_subsystems(&path, child, systems);
            }
            None => {
                systems.insert(path, SystemInfo::default());
            }
        }
    }
}

/// A subsystem's members as [`register_subsystems`] registers them.
trait RegisteredMembers: HasSubsystems {
    fn system_info(&self) -> SystemInfo;
}

impl RegisteredMembers for crate::Model {
    fn system_info(&self) -> SystemInfo {
        SystemInfo {
            variables: self.variables.keys().cloned().collect(),
            parameters: self
                .variables
                .iter()
                .filter(|(_, v)| v.var_type == crate::VariableType::Parameter)
                .map(|(k, _)| k.clone())
                .collect(),
            ..Default::default()
        }
    }
}

impl RegisteredMembers for crate::ReactionSystem {
    fn system_info(&self) -> SystemInfo {
        SystemInfo {
            species: self.species.keys().cloned().collect(),
            parameters: self.parameters.keys().cloned().collect(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SystemInfo {
    pub(crate) variables: HashSet<String>,
    pub(crate) species: HashSet<String>,
    pub(crate) parameters: HashSet<String>,
    /// The instance scope of an operator model (esm-spec §6.4), which holds
    /// names but is no system a coupling entry can name.
    pub(crate) instance_scope: bool,
    /// The unknowns among `variables` that depend on `_var` (esm-spec §6.4),
    /// which `translate` cannot name.
    pub(crate) placeholder_dependent: HashSet<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ddt, test_file, var};
    use crate::types::{Equation, ExpressionNode, Metadata, ModelVariable, VariableType};
    use crate::{Expr, Model};
    use indexmap::IndexMap;

    #[test]
    fn test_validate_empty_file() {
        let esm_file = test_file();

        let result = validate(&esm_file);
        assert!(result.is_valid);
        assert!(result.structural_errors.is_empty());
        assert!(result.schema_errors.is_empty());
    }

    #[test]
    fn test_validate_model_with_undefined_variable() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();
        variables.insert("x".to_string(), var(VariableType::Unknown, None));

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                // The undeclared RHS reference should cause an error.
                equations: vec![ddt("x", Expr::Variable("undefined_var".to_string()))],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        assert!(!result.is_valid);
        assert!(!result.structural_errors.is_empty());
        assert!(
            result.structural_errors[0]
                .message
                .contains("Variable 'test.undefined_var' referenced in equation is not declared")
        );
        assert!(matches!(
            result.structural_errors[0].code,
            StructuralErrorCode::UndefinedVariable
        ));
    }

    #[test]
    fn test_equation_count_mismatch() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // Define two state variables
        variables.insert("x".to_string(), var(VariableType::Unknown, None));
        variables.insert("y".to_string(), var(VariableType::Unknown, None));

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                // Only one equation for two state variables
                equations: vec![ddt("x", Expr::Variable("x".to_string()))],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        assert!(!result.is_valid);
        assert!(!result.structural_errors.is_empty());

        let error = &result.structural_errors[0];
        assert!(matches!(
            error.code,
            StructuralErrorCode::EquationCountMismatch
        ));
        // esm-spec §4.9.4: the balance is UNKNOWNS vs EQUATIONS. This model
        // declares two states and carries one equation, so it is genuinely
        // under-determined.
        assert!(
            error
                .message
                .contains("Number of equations (1) does not match number of unknowns (2)"),
            "unexpected message: {}",
            error.message
        );
    }

    #[test]
    fn test_validation_result_structure() {
        // Test that the new ValidationResult structure works as expected
        let esm_file = test_file();

        let result = validate(&esm_file);

        // Check the new structure
        assert!(result.is_valid);
        assert!(result.schema_errors.is_empty());
        assert!(result.structural_errors.is_empty());
        assert!(result.unit_warnings.is_empty());
    }

    #[test]
    /// esm 1.0.0 removed the variable `expression` field and with it the
    /// `missing_observed_expr` diagnostic: an unknown with nothing defining it
    /// is not a malformed declaration but an UNBALANCED SYSTEM, reported by
    /// `equation_count_mismatch` (esm-spec §4.9.4).
    fn test_unknown_without_equation() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // An unknown that NO equation defines - the defect.
        variables.insert("total".to_string(), var(VariableType::Unknown, None));

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                equations: vec![], // No equations needed for this test
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        assert!(!result.is_valid);
        assert_eq!(result.structural_errors.len(), 1);
        let finding = &result.structural_errors[0];
        assert!(matches!(
            finding.code,
            StructuralErrorCode::EquationCountMismatch
        ));
        assert_eq!(
            finding.message,
            "Number of equations (0) does not match number of unknowns (1)"
        );
        // `missing_equations_for` is what preserves the retired diagnostic's
        // discriminating power: it names the very unknown that has nothing
        // defining it.
        assert_eq!(
            finding.details["missing_equations_for"],
            serde_json::json!(["total"])
        );
        assert_eq!(finding.details["unknowns"], serde_json::json!(["total"]));
    }

    #[test]
    fn test_observed_variable_with_expression() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // State variable
        variables.insert(
            "x".to_string(),
            ModelVariable {
                default: Some(1.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );

        // Parameter
        variables.insert(
            "k".to_string(),
            ModelVariable {
                default: Some(0.1.into()),
                ..var(VariableType::Parameter, Some("1/s"))
            },
        );

        // An OBSERVED unknown: declared `unknown`, and made observed by the
        // bare-variable-LHS equation added below.
        variables.insert(
            "rate".to_string(),
            ModelVariable {
                description: Some("Rate of change".to_string()),
                ..var(VariableType::Unknown, Some("m/s"))
            },
        );

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                equations: vec![
                    ddt("x", Expr::Variable("rate".to_string())),
                    Equation {
                        comment: None,
                        lhs: Expr::Variable("rate".to_string()),
                        rhs: Expr::operator(ExpressionNode {
                            op: "*".to_string(),
                            args: vec![
                                Expr::Variable("k".to_string()),
                                Expr::Variable("x".to_string()),
                            ],
                            ..Default::default()
                        }),
                    },
                ],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        // Should pass validation - observed variable has expression
        assert!(
            result.is_valid,
            "Validation failed: {:?}",
            result.structural_errors
        );
        assert!(result.structural_errors.is_empty());
    }

    #[test]
    fn test_json_serialization_with_observed_expression() {
        // Test that we can serialize and deserialize observed variables with expressions
        let json_str = r#"{
            "esm": "2.0.0",
            "metadata": {
                "name": "TestModel",
                "description": "Test observed variables with expressions"
            },
            "models": {
                "TestModel": {
                    "variables": {
                        "x": { "type": "unknown", "units": "m", "default": 1.0 },
                        "k": { "type": "parameter", "units": "1/s", "default": 0.1 },
                        "rate": {
                            "type": "unknown",
                            "units": "m/s",
                            "description": "Rate of change"
                        }
                    },
                    "equations": [
                        {
                            "lhs": { "op": "D", "args": ["x"], "wrt": "t" },
                            "rhs": "rate"
                        },
                        {
                            "lhs": "rate",
                            "rhs": { "op": "*", "args": ["k", "x"] }
                        }
                    ]
                }
            }
        }"#;

        // Parse JSON
        let esm_file: EsmFile = serde_json::from_str(json_str).expect("Failed to parse JSON");

        // Validate the model
        let result = validate(&esm_file);
        assert!(
            result.is_valid,
            "Validation should pass: {:?}",
            result.structural_errors
        );

        // `rate` is DECLARED an unknown and DERIVED observed, by the
        // bare-variable-LHS equation that defines it (esm-spec §6.3.1).
        let model = esm_file.models.as_ref().unwrap().get("TestModel").unwrap();
        let rate_var = model.variables.get("rate").unwrap();
        assert_eq!(rate_var.var_type, VariableType::Unknown);
        assert_eq!(crate::classification::observed_unknowns(model), ["rate"]);
        assert!(
            crate::classification::observed_definitions(model).contains_key("rate"),
            "the observed unknown's definition is its equation's RHS"
        );

        // Test serialization back to JSON
        let serialized =
            serde_json::to_string_pretty(&esm_file).expect("Failed to serialize to JSON");

        // Should be able to parse it again
        let _reparsed: EsmFile =
            serde_json::from_str(&serialized).expect("Failed to reparse serialized JSON");
    }

    #[test]
    fn test_unit_validation() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // State variable with units
        variables.insert(
            "x".to_string(),
            ModelVariable {
                default: Some(1.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );

        // Parameter with units
        variables.insert(
            "k".to_string(),
            ModelVariable {
                default: Some(0.1.into()),
                ..var(VariableType::Parameter, Some("1/s"))
            },
        );

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                equations: vec![ddt(
                    "x",
                    Expr::operator(ExpressionNode {
                        op: "*".to_string(),
                        args: vec![
                            Expr::Variable("k".to_string()),
                            Expr::Variable("x".to_string()),
                        ],
                        ..Default::default()
                    }),
                )],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        // Should pass validation - units are dimensionally consistent
        // LHS: d(m)/dt = m/s, RHS: (1/s) * m = m/s
        assert!(
            result.is_valid,
            "Validation should pass: {:?}",
            result.structural_errors
        );
        assert!(result.structural_errors.is_empty());
        // Unit warnings should be empty since dimensions are consistent
        assert!(
            result.unit_warnings.is_empty(),
            "Unit warnings: {:?}",
            result.unit_warnings
        );
    }

    #[test]
    fn test_unit_validation_mismatch() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // State variable with units
        variables.insert(
            "x".to_string(),
            ModelVariable {
                default: Some(1.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );

        // Parameter with incompatible units
        variables.insert(
            "k".to_string(),
            ModelVariable {
                default_units: None,
                default: Some(0.1.into()),
                ..var(VariableType::Parameter, Some("kg")) // mass units (incompatible)
            },
        );

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                // Just k, not k*x
                equations: vec![ddt("x", Expr::Variable("k".to_string()))],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        // D(x)/dt = k with x in metres and k in kilograms: no time unit can
        // reconcile the two sides, so this is a PROVABLE mismatch and therefore
        // a hard error rather than a warning.
        assert!(
            !result.is_valid,
            "An unreconcilable derivative equation must fail validation: {result:?}"
        );
        let unit_errors: Vec<_> = result
            .structural_errors
            .iter()
            .filter(|e| matches!(e.code, StructuralErrorCode::UnitInconsistency))
            .collect();
        assert_eq!(unit_errors.len(), 1, "{:?}", result.structural_errors);
        assert_eq!(unit_errors[0].path, "/models/test/equations/0");
    }

    #[test]
    fn test_unit_validation_integration() {
        // Test that unit validation warnings are properly returned from the main validate function
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // State variable with position units
        variables.insert(
            "position".to_string(),
            ModelVariable {
                default: Some(0.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );

        // Parameter with velocity units - should be compatible
        variables.insert(
            "velocity".to_string(),
            ModelVariable {
                default: Some(1.0.into()),
                ..var(VariableType::Parameter, Some("m/s"))
            },
        );

        models.insert(
            "test_model".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                equations: vec![ddt("position", Expr::Variable("velocity".to_string()))],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            metadata: Metadata {
                name: Some("Unit Test".to_string()),
                ..Default::default()
            },
            models: Some(models),
            ..Default::default()
        };

        let result = validate(&esm_file);
        // Should pass validation - LHS: d(position)/dt = m/s, RHS: velocity = m/s
        assert!(
            result.is_valid,
            "Validation should pass: {:?}",
            result.structural_errors
        );
        assert!(result.structural_errors.is_empty());
        assert!(
            result.unit_warnings.is_empty(),
            "No unit warnings expected: {:?}",
            result.unit_warnings
        );
    }

    #[test]
    fn test_transcendental_function_units() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();

        // State variable with units (should cause warning when used in exp)
        variables.insert(
            "x".to_string(),
            ModelVariable {
                default: Some(1.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                // exp(x) where x has units - should warn
                equations: vec![ddt(
                    "x",
                    Expr::operator(ExpressionNode {
                        op: "exp".to_string(),
                        args: vec![Expr::Variable("x".to_string())],
                        ..Default::default()
                    }),
                )],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            models: Some(models),
            ..test_file()
        };

        let result = validate(&esm_file);
        // `exp(x)` with x in metres is a PROVABLE dimensional inconsistency, so
        // it is a hard `unit_inconsistency` error, not a warning — the shared
        // corpus pins `units_*.esm` fixtures as `is_valid: false`.
        assert!(
            !result.is_valid,
            "A dimensional argument to exp must fail validation: {result:?}"
        );
        let unit_errors: Vec<_> = result
            .structural_errors
            .iter()
            .filter(|e| matches!(e.code, StructuralErrorCode::UnitInconsistency))
            .collect();
        // `D(x)/dt = exp(x)` has TWO independent provable defects: the
        // dimensional argument to `exp`, and the resulting equation (which no
        // time unit can reconcile). BOTH are reported — propagation no longer
        // abandons the equation at the first finding, which is what used to let
        // one defect hide another.
        assert_eq!(unit_errors.len(), 2, "{:?}", result.structural_errors);
        assert!(
            unit_errors.iter().any(|e| e
                .message
                .contains("Argument to 'exp' must be dimensionless")),
            "{unit_errors:?}"
        );
        assert!(
            unit_errors
                .iter()
                .any(|e| e.message.contains("No time unit can reconcile")),
            "{unit_errors:?}"
        );
        assert!(
            unit_errors
                .iter()
                .all(|e| e.path == "/models/test/equations/0")
        );
    }

    #[test]
    fn test_validate_vs_validate_text() {
        // Test to demonstrate the difference between validate() and validate_text()
        // validate() only does structural validation, validate_text() does both

        // Create a valid EsmFile structure
        let esm_file = test_file();

        // JSON that should fail schema validation (has invalid variable type)
        let invalid_json = r#"
        {
            "esm": "2.0.0",
            "metadata": {
                "name": "test"
            },
            "models": {
                "test_model": {
                    "variables": {
                        "x": {
                            "type": "invalid_type_that_should_fail_schema"
                        }
                    },
                    "equations": []
                }
            }
        }
        "#;

        // The validate() function - only does structural validation
        let result1 = validate(&esm_file);

        // The validate_text() function - does both schema and structural validation
        let result2 = validate_text(invalid_json, None);

        // Correct behavior: validate() should have empty schema_errors (it doesn't check schema)
        assert!(
            result1.schema_errors.is_empty(),
            "validate() should have empty schema_errors because it only does structural validation"
        );
        assert!(
            result1.is_valid,
            "validate() should pass structural validation on valid ESM structure"
        );

        // validate_text() should find schema errors
        assert!(
            !result2.schema_errors.is_empty(),
            "validate_text() should find schema errors"
        );
        assert!(
            !result2.is_valid,
            "validate_text() should fail due to schema errors"
        );

        println!(
            "CORRECT BEHAVIOR: validate() found {} schema errors, validate_text() found {} schema errors",
            result1.schema_errors.len(),
            result2.schema_errors.len()
        );
    }

    #[test]
    fn test_validate_text_with_schema_errors() {
        // Test the new validate_text function that should detect schema errors
        let invalid_json = r#"
        {
            "esm": "2.0.0",
            "metadata": {
                "name": "test"
            },
            "models": {
                "test_model": {
                    "variables": {
                        "x": {
                            "type": "invalid_type_that_should_fail_schema"
                        }
                    },
                    "equations": []
                }
            }
        }
        "#;

        let result = validate_text(invalid_json, None);

        // Should detect schema errors
        assert!(
            !result.is_valid,
            "validate_text should detect schema validation failures"
        );
        assert!(
            !result.schema_errors.is_empty(),
            "validate_text should find schema errors"
        );

        // Per CONFORMANCE_SPEC.md §7.1.2 the wire format is one record PER schema
        // violation — a standard JSON-Schema keyword plus the RFC-6901 pointer of
        // the offending node — not a single collapsed "Failed to load" blob. The
        // invalid `type` enum value must surface as an `enum` error at the
        // variable's `type` pointer.
        assert!(
            result
                .schema_errors
                .iter()
                .any(|e| e.keyword == "enum" && e.path == "/models/test_model/variables/x/type"),
            "expected a per-error `enum` schema violation at the variable's type pointer; got {:?}",
            result.schema_errors
        );
        // No record should be the old collapsed placeholder.
        assert!(
            result.schema_errors.iter().all(|e| e.keyword != "parse"),
            "schema errors must be enumerated per-violation, not a single `parse` blob: {:?}",
            result.schema_errors
        );
    }

    #[test]
    fn test_validate_text_with_valid_json() {
        // Test validate_text with valid JSON
        let valid_json = r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "test"
              },
              "models": {
                "test_model": {
                  "variables": {
                    "x": {
                      "type": "unknown",
                      "units": "m",
                      "default": 1.0
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "x"
                        ],
                        "wrt": "t"
                      },
                      "rhs": {
                        "op": "*",
                        "args": [
                          0.1,
                          "x"
                        ]
                      }
                    }
                  ]
                }
              }
            }
            "#;

        let result = validate_text(valid_json, None);

        // Should pass validation
        assert!(
            result.is_valid,
            "validate_text should pass with valid JSON: {result:?}"
        );
        assert!(
            result.schema_errors.is_empty(),
            "Should have no schema errors"
        );
        assert!(
            result.structural_errors.is_empty(),
            "Should have no structural errors"
        );
    }

    #[test]
    fn test_validate_text_recovers_structural_on_load_reject() {
        // A document that is schema-valid but rejected at LOAD by a structural
        // rule (here: an event `affects` targeting an undeclared variable) must
        // still surface its structured `(code, path)` structural findings from
        // `validate_text`, NOT collapse to an empty `structural_errors`
        // (CONFORMANCE_SPEC §7.1.2). Fixture + pinned shape:
        // tests/invalid/event_var_undeclared.esm + expected_errors.json.
        let fixture = include_str!("../../../tests/invalid/event_var_undeclared.esm");
        let result = validate_text(fixture, None);

        assert!(!result.is_valid, "load-rejected fixture must be invalid");
        assert!(
            !result.structural_errors.is_empty(),
            "validate_text must recover typed structural errors on load-reject, got none"
        );
        // The pinned `(code, path)` record must be present. Per §7.1.2 the pin is
        // a REQUIRED SUBSET of what the binding emits, so a load-Err document may
        // additionally carry the load refusal in `schema_errors`, keyed by its
        // diagnostic code — not asserted here; what matters is that the
        // structural pin is carried by the refusal rather than lost.
        assert!(
            result.structural_errors.iter().any(|e| matches!(
                e.code,
                StructuralErrorCode::EventVarUndeclared
            ) && e.path
                == "/models/TestModel/continuous_events/0/affects/0/lhs"),
            "expected pinned event_var_undeclared @ /models/TestModel/continuous_events/0/affects/0/lhs, got: {:?}",
            result.structural_errors
        );
    }

    // -----------------------------------------------------------------------
    // Issue #101 — `broadcast.fn` must be validated, not silently discarded.
    // -----------------------------------------------------------------------

    /// A one-model document whose observed `y` is defined by `expr`.
    fn doc_with_observed_expr(expr: &str) -> String {
        format!(
            r#"{{
              "esm": "2.0.0",
              "metadata": {{"name": "bcast"}},
              "models": {{"M": {{
                "variables": {{
                  "x": {{"type": "unknown", "units": "1", "default": 1.0}},
                  "y": {{"type": "unknown", "units": "1"}}
                }},
                "equations": [
                  {{"lhs": "y", "rhs": {expr}}},
                  {{"lhs": {{"op": "D", "args": ["x"], "wrt": "t"}}, "rhs": "y"}}
                ]
              }}}}
            }}"#
        )
    }

    /// Deserialize DIRECTLY, bypassing `load_string()`'s schema pass, and return the
    /// `invalid_broadcast_fn` findings `validate()` reports.
    ///
    /// The bypass is deliberate. The schema already requires `fn` to be PRESENT
    /// on a `broadcast` node (`$defs/ExpressionNode/allOf`), so a missing-`fn`
    /// document cannot reach `validate()` through `load_string()` — but a document
    /// built programmatically, or parsed by a caller that skipped schema
    /// validation, can, and `validate()` must not wave it through. What the
    /// schema CANNOT express is the value constraint (§4.3.4: `fn` must name a
    /// scalar operator, applied at a legal arity); that is what these tests pin.
    fn broadcast_findings(expr: &str) -> Vec<StructuralError> {
        let file: EsmFile =
            serde_json::from_str(&doc_with_observed_expr(expr)).expect("fixture deserializes");
        let result = validate(&file);
        result
            .structural_errors
            .into_iter()
            .filter(|e| matches!(e.code, StructuralErrorCode::InvalidBroadcastFn))
            .collect()
    }

    /// The headline case from the issue: `fn` names an operator that is not in
    /// the registry at all, and `validate()` returned `is_valid: true`.
    #[test]
    fn unregistered_broadcast_fn_is_a_structural_error() {
        let expr = r#"{"op": "broadcast", "fn": "not_a_real_op", "args": ["x"]}"#;
        // Through the real `load_string()` — the schema accepts any `fn` STRING, so
        // this is exactly the document the issue reported as `is_valid: true`.
        let file = crate::parse::load_string(&doc_with_observed_expr(expr)).expect("fixture loads");
        let result = validate(&file);
        assert!(
            !result.is_valid,
            "an unregistered `broadcast.fn` must fail validation"
        );
        let found = broadcast_findings(expr);
        assert_eq!(found.len(), 1, "expected one finding, got {found:?}");
        assert_eq!(found[0].path, "/models/M/equations/0/rhs");
        assert!(
            found[0].message.contains("not_a_real_op"),
            "the message must name the offending fn: {}",
            found[0].message
        );
    }

    /// A MISSING `fn` silently became `+` in all three evaluators. It is
    /// rejected at BOTH layers: the schema requires the field to be present, and
    /// `validate()` reports it for a document that never went through the schema.
    #[test]
    fn missing_broadcast_fn_is_rejected_at_both_layers() {
        let expr = r#"{"op": "broadcast", "args": ["x", "x"]}"#;
        assert!(
            crate::parse::load_string(&doc_with_observed_expr(expr)).is_err(),
            "the schema requires `fn` on a `broadcast` node"
        );
        let found = broadcast_findings(expr);
        assert_eq!(found.len(), 1, "expected one finding, got {found:?}");
        assert_eq!(found[0].details["broadcast_fn"], serde_json::Value::Null);
    }

    /// §4.3.4 requires a SCALAR operator; the array/tensor ops are not.
    #[test]
    fn non_scalar_broadcast_fn_is_a_structural_error() {
        for f in ["faq", "index", "broadcast", "makearray"] {
            let expr = format!(r#"{{"op": "broadcast", "fn": "{f}", "args": ["x"]}}"#);
            let found = broadcast_findings(&expr);
            assert_eq!(
                found.len(),
                1,
                "fn `{f}`: expected one finding, got {found:?}"
            );
        }
    }

    /// An `fn`/`args` arity mismatch is reported too — `min` of one operand and
    /// `sin` of two are exactly as wrong as their bare spellings.
    #[test]
    fn broadcast_fn_arity_mismatch_is_a_structural_error() {
        for (f, args) in [
            ("min", r#"["x"]"#),
            ("sin", r#"["x", "x"]"#),
            ("/", r#"["x"]"#),
        ] {
            let expr = format!(r#"{{"op": "broadcast", "fn": "{f}", "args": {args}}}"#);
            let found = broadcast_findings(&expr);
            assert_eq!(
                found.len(),
                1,
                "fn `{f}`: expected one finding, got {found:?}"
            );
            assert_eq!(found[0].details["broadcast_fn"], f);
        }
    }

    /// The legal spellings must stay legal — including the ONE-operand unary
    /// form, which is an authored in-tree idiom (`canonicalize.rs`), and the
    /// one-operand n-ary form (`tests/property_corpus/expressions/expr_039.json`).
    #[test]
    fn well_formed_broadcasts_produce_no_finding() {
        for expr in [
            r#"{"op": "broadcast", "fn": "exp", "args": ["x"]}"#,
            r#"{"op": "broadcast", "fn": "-", "args": ["x"]}"#,
            r#"{"op": "broadcast", "fn": "neg", "args": ["x"]}"#,
            r#"{"op": "broadcast", "fn": "+", "args": ["x"]}"#,
            r#"{"op": "broadcast", "fn": "+", "args": ["x", "x"]}"#,
            r#"{"op": "broadcast", "fn": "min", "args": ["x", "x"]}"#,
            r#"{"op": "broadcast", "fn": "*", "args": ["x", "x", "x"]}"#,
            r#"{"op": "broadcast", "fn": "ifelse", "args": ["x", "x", "x"]}"#,
        ] {
            assert!(
                broadcast_findings(expr).is_empty(),
                "`{expr}` must remain valid"
            );
        }
    }

    /// The check rides the shared expression walker, so it reaches every
    /// expression-bearing block — not just equation sides. A `broadcast` buried
    /// in an `aggregate.expr` sidecar is found, at the enclosing field's pointer.
    #[test]
    fn broadcast_fn_is_checked_inside_sidecar_fields() {
        let expr = r#"{"op": "faq", "output_idx": ["i"], "args": [],
                       "ranges": {"i": [1, 3]},
                       "expr": {"op": "broadcast", "fn": "nope", "args": ["x"]}}"#;
        let found = broadcast_findings(expr);
        assert_eq!(found.len(), 1, "expected one finding, got {found:?}");
        assert_eq!(found[0].path, "/models/M/equations/0/rhs");
    }
}
