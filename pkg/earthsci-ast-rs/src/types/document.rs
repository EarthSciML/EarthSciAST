use super::*;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Top-level ESM file structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EsmFile {
    /// Format version string (semver)
    pub esm: String,

    /// Authorship, provenance, description
    pub metadata: Metadata,

    /// Document-scoped index-set registry (RFC semiring-faq-unified-ir §5.2,
    /// v0.8.0). A single registry shared by every model in the document; it
    /// unifies grid dims and categorical index sets and is referenced from
    /// `faq` `ranges` via `{ "from": <name> }` and from
    /// variable `shape`s. Declared once at the document top level (a sibling of
    /// `models`/`domain`), no longer per-`Model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_sets: Option<IndexMap<String, IndexSet>>,

    /// Document-scoped, OPTIONAL registry of coordinate variables
    /// (RFC streaming-output-sinks §8.3), keyed by name.
    ///
    /// Purely additive: a document without it validates and emits exactly as
    /// before (bare integer axes). Each entry marks an existing data array —
    /// referenced by name, exactly as a `ragged` [`IndexSet`] references its
    /// `offsets`/`values` factors — or an inline literal `values` vector as a
    /// physical coordinate, and attaches CF metadata. It is read by
    /// [`crate::data_output::derive_output_meta`] so a streaming writer can
    /// emit CF dimension/auxiliary coordinates.
    ///
    /// The key is already in `esm-schema.json` and in the Julia `EsmFile`, but
    /// the Rust binding did not model it at all — so a `parse → emit` round
    /// trip silently DROPPED the whole registry (the same class of defect as
    /// the `IndexSet::member_factor` omission below).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinates: Option<IndexMap<String, Coordinate>>,

    /// Document-scoped, OPTIONAL and purely ADVISORY solver hints
    /// (esm-spec §2.2): stiffness, integration tolerances, a splitting hint,
    /// a reference to an external run configuration (§2.2.6) and the interval
    /// to simulate over (§2.2.7) the document knows about itself.
    ///
    /// Purely additive — presence changes no equations, no classification and
    /// no flattened system. It is authored configuration, so it round-trips
    /// VERBATIM (§2.2.4 requirement 2), unlike the load-time §9.7.6 constructs
    /// above that are consumed and gone by emit time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solver: Option<Solver>,

    /// Top-level rewrite-rule registry — the payload of a template-library file
    /// (esm-spec §9.7.1).
    ///
    /// A DECLARATION, and a peer of `index_sets` — not an
    /// `apply_expression_template` call site. Option A expands call sites; it
    /// does not delete declarations (§9.6.4 rule 5), so this survives
    /// `parse → emit` VERBATIM and a template-library file round-trips to
    /// itself. Held as raw JSON precisely so that "verbatim" is achievable: a
    /// typed re-serialization could not promise byte-identity.
    ///
    /// On the wire this is `operators` (esm 2.4.0, esm-spec §9.6.12); the
    /// esm-2.3 spelling `expression_templates` is read as it at the wire
    /// boundary.
    #[serde(
        default,
        rename = "operators",
        alias = "expression_templates",
        skip_serializing_if = "Option::is_none"
    )]
    pub expression_templates: Option<serde_json::Value>,

    /// Top-level metaparameter block (esm-spec §9.7.1) — likewise a DECLARATION
    /// that survives `parse → emit` verbatim (§9.6.4 rule 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metaparameters: Option<serde_json::Value>,

    /// ODE-based model components, keyed by unique identifier
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<IndexMap<String, Model>>,

    /// Reaction network components, keyed by unique identifier
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reaction_systems: Option<IndexMap<String, ReactionSystem>>,

    /// Document-scoped ingest registry (esm-spec §8): named external data
    /// sources, keyed by id. NOT components — a source is not a coupling
    /// endpoint, a subsystem, or a scoped-reference path root; a model consumes
    /// one through a parameter `update` naming it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_sources: Option<IndexMap<String, DataSource>>,

    /// File-local enum declarations (esm-spec §9.3): each entry maps a
    /// symbolic name to an integer — ANY integer, negative, zero or positive,
    /// because a member is a categorical code and not a 1-based position
    /// (CONFORMANCE_SPEC, "An `enums` Member Is a Code, Not a Position").
    /// The `enum` AST op resolves to a `const`
    /// integer at load time using these mappings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enums: Option<IndexMap<String, IndexMap<String, i64>>>,

    /// Composition and coupling rules
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupling: Option<Vec<CouplingEntry>>,

    /// Coupling-library formal component roles (esm-spec §10.9). Present only
    /// in a coupling-library file, which pairs it with a role-scoped `coupling`
    /// array and declares no models/reaction_systems/data_sources/domain/
    /// index_sets/metaparameters/expression_templates. Presence of this key is
    /// the sole positive identifier of the coupling-library file kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coupling_roles: Option<IndexMap<String, CouplingRole>>,

    /// The single temporal domain shared by every component in the document
    /// (v0.8.0). A document has at most one domain; all spatial models live on
    /// it, and 0-D models simply have scalar-shaped variables. Spatiality is
    /// determined by variable shape, not by a per-component domain reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<Domain>,

    /// The per-component `expression_templates` registries, captured at LOAD
    /// before the Expand-at-build pass strips them from the document
    /// (esm-spec §9.6.4 Option B, RFC out-of-line-expression-templates §7.7).
    /// Keyed `"models.<name>"` / `"reaction_systems.<name>"`, in document
    /// order, each value the component's registry object VERBATIM (post
    /// `expression_template_imports` resolution).
    ///
    /// NOT a wire field: `#[serde(skip)]` keeps it out of both directions, so a
    /// `parse -> emit` round trip is byte-identical and a document is never
    /// asked to carry it. It exists because
    /// `crate::flatten_refs::prepare` must reconstruct the
    /// step-4 merged registry, and the typed structs — by design — never see an
    /// `expression_templates` block. Mirrors the Python oracle's
    /// `EsmFile.component_templates`.
    #[serde(default, skip)]
    pub component_templates: Option<IndexMap<String, serde_json::Value>>,

    /// The directory a relative `coupling_import` `reference` resolves against
    /// (esm-spec §10.10 -> §4.7: "Resolved relative to the directory of the
    /// referencing file").
    ///
    /// `coupling_import` expands at FLATTEN (§10.10), which never learns where
    /// the document came from, so a relative ref would otherwise resolve against
    /// the process working directory. The loader records the base here and
    /// [`crate::expand_coupling_imports`] prefers it over
    /// [`crate::CouplingImportOptions::base_path`], which stays the base for a
    /// document that has no location of its own (built in memory, or loaded
    /// from a string with no base). The `reference` itself is never rewritten:
    /// the entry round-trips verbatim (§10.10.3).
    ///
    /// NOT a wire field, for the same reason `component_templates` is not:
    /// `#[serde(skip)]` keeps it out of both directions.
    #[serde(default, skip)]
    pub coupling_import_base: Option<String>,

    /// The absolute directory of the file this document was read from, the
    /// explicit base a load was given, or the process working directory at
    /// load for a string or document load without one; `None` for a document
    /// built in memory (or a directory that is not UTF-8).
    ///
    /// The anchor for every verbatim relative reference a consumer resolves
    /// after load rather than the loader rewriting it — `solver.external`
    /// (esm-spec §2.2.6) resolves against it through
    /// [`crate::solver_external_location`], falling back to the process working
    /// directory when it is `None`. Recorded with dot segments removed and
    /// never through `realpath`.
    ///
    /// NOT a wire field: `#[serde(skip)]` keeps it out of both directions.
    #[serde(default, skip)]
    pub document_base: Option<String>,

    /// The index sets whose authored `size` names a metaparameter a data
    /// source's `extent` binds (esm-spec §8.9.4), recorded at load from the
    /// document's own registry before the §9.7.6 close folds that spelling into
    /// a placeholder integer, each mapped to that authored `size`. Such a set
    /// has no load-time extent (§6.3), so `validate` leaves inline data and
    /// `coords` over it to the build, and the inline-test runner closes the
    /// authored `size` again at the extents its providers measure.
    ///
    /// NOT a wire field: `#[serde(skip)]` keeps it out of both directions.
    #[serde(default, skip)]
    pub extent_sized_index_sets: std::collections::BTreeMap<String, serde_json::Value>,

    /// The top-level models mounted with `lift_over` that a load kept as
    /// authored ([`crate::load_document_recording_lifts`]); empty after any other
    /// load, which writes the lift into the equations. [`crate::to_json`]
    /// writes the lifts before it emits; serializing the document directly is
    /// refused while any is recorded, since it would drop them.
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "crate::lift_record::refuse_to_serialize"
    )]
    pub lifted_mounts: Vec<crate::lift_record::LiftedMount>,

    /// Closed root bindings used to re-evaluate source-sized axes after sampling.
    #[doc(hidden)]
    #[serde(default, skip)]
    pub extent_metaparameters: std::collections::BTreeMap<String, i64>,
}

/// The empty document: every optional section absent, `esm` set to
/// [`crate::SCHEMA_VERSION`]. A manual impl rather than a derive because the
/// derived `esm: String::new()` is not a version at all — the schema requires
/// a semver string — whereas the current-spec empty document is a coherent
/// value to spread from (`EsmFile { models: Some(..), ..Default::default() }`).
impl Default for EsmFile {
    fn default() -> Self {
        EsmFile {
            esm: crate::SCHEMA_VERSION.to_string(),
            metadata: Metadata::default(),
            index_sets: None,
            coordinates: None,
            solver: None,
            expression_templates: None,
            metaparameters: None,
            models: None,
            reaction_systems: None,
            data_sources: None,
            enums: None,
            coupling: None,
            coupling_roles: None,
            domain: None,
            component_templates: None,
            lifted_mounts: Vec::new(),
            coupling_import_base: None,
            document_base: None,
            extent_sized_index_sets: Default::default(),
            extent_metaparameters: Default::default(),
        }
    }
}

impl EsmFile {
    /// Copy into `self` the fields of `from` that are not on the wire
    /// (`component_templates`, `coupling_import_base`, `document_base`): a
    /// pass that rebuilds a document through its JSON form loses them, and
    /// they describe the same document.
    pub(crate) fn carry_non_wire_fields(&mut self, from: &EsmFile) {
        self.component_templates = from.component_templates.clone();
        self.coupling_import_base = from.coupling_import_base.clone();
        self.document_base = from.document_base.clone();
    }
}

/// Academic citation or data source reference
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reference {
    /// DOI identifier
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,

    /// Full citation text
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,

    /// URL reference
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,

    /// Additional notes
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Metadata section
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metadata {
    /// Human-readable model name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Brief description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Authors/contributors
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors: Option<Vec<String>>,

    /// License information
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,

    /// Creation timestamp (ISO 8601)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,

    /// Last modification timestamp (ISO 8601)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,

    /// Tags for categorization
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,

    /// Academic citations and references
    #[serde(skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<Reference>>,

    /// System classification stamped by `discretize()` per RFC §12:
    /// `"ode"` if no algebraic equations remain after discretization,
    /// `"dae"` if any algebraic equations remain. Absent on undiscretized
    /// inputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_class: Option<String>,

    /// DAE classification details stamped by `discretize()` per RFC §12.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dae_info: Option<DaeInfo>,

    /// Provenance stamp identifying the source document `discretize()` was
    /// called on. Absent on undiscretized inputs.
    ///
    /// The schema types this an OBJECT (`{"name": …}`), not a bare string. It
    /// was declared `Option<String>` here until 2026-08-31, which made a
    /// schema-valid discretized document a hard serde DESERIALIZATION ERROR on
    /// load, and made this binding's own `discretize()` emit a schema-INVALID
    /// bare string. No corpus fixture stamped it, so nothing caught either
    /// half; `tests/valid/metadata_discretized_stamps.esm` now does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discretized_from: Option<DiscretizedFrom>,

    /// Reserved extension point for downstream-catalog machine-readable
    /// metadata (e.g. the EarthSciDiscretizations rule-library catalog).
    ///
    /// Free-form JSON: the schema validates only that this is an object, and
    /// its description is normative that core tooling "MUST NOT assign meaning
    /// to them and MUST preserve them across parse → emit like any other
    /// metadata field" (esm-spec §3). So it is held as an opaque
    /// [`serde_json::Value`] and never inspected — round-tripping the author's
    /// content verbatim is the whole contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_esd: Option<serde_json::Value>,
}

/// Provenance stamp written to `metadata.discretized_from` by `discretize()`
/// per RFC §12: identifies the source document the discretized one came from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DiscretizedFrom {
    /// The `metadata.name` of the source document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Summary of DAE classification stamped onto `metadata.dae_info` by
/// `discretize()` per RFC §12.
///
/// `algebraic_equation_count` is the post-`discretize()` total across all
/// models; `per_model` breaks it down by model name. `factored_equation_count`
/// is rust-binding-specific — it reports the number of trivially
/// substitutable algebraic equations the preprocessor eliminated before
/// classification (see `docs/rfcs/dae-binding-strategies.md`). `0` on
/// bindings that do not perform trivial factoring.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DaeInfo {
    /// Total algebraic equations remaining after `discretize()` completes.
    pub algebraic_equation_count: usize,

    /// Per-model count, keyed by model name.
    pub per_model: HashMap<String, usize>,

    /// rust-binding-specific: number of trivially substitutable algebraic
    /// equations factored into the ODE system by the preprocessor. `None`
    /// on bindings that do not factor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factored_equation_count: Option<usize>,
}
