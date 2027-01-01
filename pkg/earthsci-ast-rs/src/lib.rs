//! # earthsci-ast - Rust Implementation
//!
//! This crate provides Rust types and utilities for the EarthSciML Abstract Syntax Tree Format (ESM).
//!
//! ## Features
//!
//! - **Core**: Parse, serialize, Markdown and Typst source text, substitute, validate schema
//! - **Analysis**: Unit checking, equation counting, structural validation
//! - **CLI Tool**: Command-line interface for validation and conversion
//! - **WASM**: WebAssembly compilation for web use
//!
//! ## Example
//!
//! ```rust
//! use earthsci_ast::{EsmFile, load_string, to_json};
//!
//! // Load an ESM file
//! let esm_data = r#"
//! {
//!   "esm": "2.0.0",
//!   "metadata": {
//!     "name": "test_model"
//!   },
//!   "models": {
//!     "simple": {
//!       "variables": {},
//!       "equations": []
//!     }
//!   }
//! }
//! "#;
//! let esm_file: EsmFile = load_string(esm_data)?;
//!
//! // Save back to JSON
//! let json = to_json(&esm_file)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

// Without the `solve` feature the crate keeps the whole build half —
// parse, validate, flatten, classify, `esm_problem` — but every item that
// only the solver reaches is compiled out. The pieces those items were the
// sole callers of are then unreachable BY CONSTRUCTION, which is the point of
// the feature, not a defect to chase per-item.
#![cfg_attr(not(feature = "solve"), allow(dead_code, unused_imports))]
// H-3 demoted ~45 modules to `pub(crate)`, so a doc link from a PUBLIC item to
// an item that is now crate-private is expected and pervasive (74 sites). The
// links are still correct — they resolve under `cargo doc
// --document-private-items` and when reading the source, which is who reads
// them now. Rewriting them all as inert code spans would delete working
// navigation to buy silence, so the lint is turned off instead.
#![allow(rustdoc::private_intra_doc_links)]

// Conformance-harness argument parsing; callable by the conformance binaries but
// hidden from the published rustdoc API surface.
#[doc(hidden)]
pub mod adapter_support;
mod assertion_tolerance;
pub(crate) mod binders;
/// Planar spatial-index broad phase (rstar R*-tree + brute-force oracle) for the
/// projection-pushdown overlap join-gate.
pub(crate) mod broad_phase;
pub(crate) mod cadence;
pub(crate) mod canonicalize;
pub(crate) mod causal_self_read;
pub(crate) mod classification;
/// Core of the `compiled_rhs` conformance adapter. In the library, not in
/// `src/bin/`, so the integration test drives the binary's exact code path
/// without spawning a process. Hidden from the published rustdoc surface.
#[doc(hidden)]
pub mod compiled_rhs_adapter;
/// Core of the `compiler_agreement` conformance adapter (CONFORMANCE_SPEC
/// §5.44), on the same terms as [`compiled_rhs_adapter`]: in the library so a
/// test drives the binary's exact code path, and hidden from the published
/// rustdoc surface.
///
/// Behind `solve`: it integrates trajectories (`problem::solve`,
/// `problem::observed_trajectories`), so a `--no-default-features` build that
/// leaves the solver out must leave this adapter out too.
#[cfg(feature = "solve")]
#[doc(hidden)]
pub mod compiler_agreement_adapter;
pub(crate) mod coupling;
pub(crate) mod coupling_imports;
pub(crate) mod dae;
/// esm-spec §9.6.6 `data_source_unbound`: what binds a DATA-FED parameter, and
/// the refusal when nothing does (CONFORMANCE_SPEC §5.46).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod data_fed;
/// Flat→gridded simulation-output derivation (streaming-output-sinks RFC
/// §7–§9): the Rust mirror of `EarthSciAST.jl`'s `src/data_output.jl`. Pure and
/// wasm32-clean — it plans a dataset, it never writes one.
pub(crate) mod data_output;
/// esm-spec §8.2.1: load-time resolution of a data source's
/// `source.url_template` against the referencing document's own directory.
pub(crate) mod data_source_urls;
pub(crate) mod dependency;
pub(crate) mod diagnostic;
pub(crate) mod display;
/// ESM documents as Markdown and Typst source text, ported from the Lean model
/// in `formal/Esm/Document/`.
pub(crate) mod document;
pub(crate) mod edit;
pub(crate) mod elementwise_lift;
pub(crate) mod error;
pub(crate) mod faq;
pub(crate) mod ic_migration;
pub(crate) mod initialization;
pub(crate) mod lift_over;
mod lift_record;
pub(crate) mod old_spellings;
// The tier-2 EXTENSION SEAM (API_SPEC.md §3): the one deliberately-named place
// where a Rust-only internal is handed to a caller. Everything reachable from
// outside this crate is either a root `pub use` above/below (listed in
// the API manifest, API_SPEC.md §9) or a member of this module.
mod data_binding;
pub(crate) mod expression;
pub mod extension;
pub(crate) mod flatten;
pub(crate) mod flatten_refs;
pub(crate) mod flatten_template_dt;
pub(crate) mod graph;
pub(crate) mod inline_test_checks;
pub mod intern;
pub(crate) mod join;
pub(crate) mod json_visit;
pub(crate) mod lower_enums;
pub(crate) mod lower_expression_templates;
pub(crate) mod migration;
pub(crate) mod observed_cone;
pub(crate) mod op_registry;
pub mod operator_refs;
pub(crate) mod param_names;
pub(crate) mod parse;
pub(crate) mod piecewise_definitions;
/// The evaluator's working precision — `domain.element_type` (esm-spec
/// §11.3). Public because the contract it implements (`"Float32"` means
/// per-operation binary32 rounding) is observable, and a host embedding the
/// evaluator needs to be able to name it.
pub mod precision;
mod reference_aliases;
pub use precision::StateScalar;
pub mod precision_infer;
pub use precision::{
    GroupPrecisionRecord, PrecisionRecord, PrecisionSource, VariablePrecisionRecord,
    precision_source,
};
pub mod provider;
pub(crate) mod reactions;
pub(crate) mod ref_loading;
pub(crate) mod ref_reader;
pub(crate) mod reference_resolution;
pub(crate) mod region_cover;
pub(crate) mod relational;
pub(crate) mod serialize;
pub(crate) mod shape_cover;
pub(crate) mod solver;
pub(crate) mod sources;
pub(crate) mod stdlib;
pub(crate) mod structural;
pub(crate) mod substitute;
pub(crate) mod template_imports;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod types;
pub(crate) mod unit_conversion;
pub(crate) mod units;
pub(crate) mod validate;
pub(crate) mod variable_bounds;
pub(crate) mod version_gates;

#[cfg(feature = "wasm")]
pub mod wasm;

// Non-gated: the `CompileError` type is also named by the WASM-compiled
// `faq` / `join` passes, so it cannot live inside the gated solver module.
pub(crate) mod compile_error;

// The solver plumbing and run vocabulary (gt-5ws). Compiled for wasm too: its
// diffsol/Faer path is pure Rust (spike S1).
pub(crate) mod simulate;

// Compiled for wasm too (EarthSciAST-akz): the array/PDE runtime is
// wasm-clean, so PDEs run client-side.
pub mod simulate_array;

// §6.6.5 inline PDE tests over the array simulation pathway (field
// reductions, analytic references, coordinate-expression evaluation).
// Compiled for wasm too, like the `simulate_array` runtime it drives; only
// data-source providers, which need the native build pipeline, are refused
// there.
#[cfg(feature = "solve")]
pub(crate) mod inline_tests;
// §6.7 inline analyses: sweeps, the output grid, reductions and plot data,
// over the inline-test runner's build and readout, with the integration
// supplied by the caller.
#[cfg(feature = "solve")]
pub(crate) mod inline_analyses;
/// Core of the INLINE-TEST conformance adapter (CONFORMANCE_SPEC §5.45), on
/// the same terms as [`compiler_agreement_adapter`]: in the library so a test
/// drives the binary's exact code path, and hidden from the published rustdoc
/// surface.
///
/// Gated exactly like the `inline_tests` module it drives. Unlike the
/// agreement adapter it is also native-only: it imports the runner directly,
/// so without the wasm32 gate that build fails on an unresolved import rather
/// than simply omitting the adapter.
#[cfg(all(not(target_arch = "wasm32"), feature = "solve"))]
#[doc(hidden)]
pub mod inline_tests_adapter;

#[cfg(not(target_arch = "wasm32"))]
mod determinism_adapter;
pub(crate) mod row_dedup;

// Build-time value-invention front-door — derived index-sets (`distinct`
// producers) resolved via the relational engine, ONCE at setup (RFC §6.1 / §5.5).
pub(crate) mod value_invention;

// Automatic projection-pushdown desugar (the Julia/Python `desugar_pushdown`
// port): a raw-document → raw-document transform + the record-derived provider
// gate helpers the `prepare` entry point consumes. Raw-JSON side by design —
// see the module docs.
pub(crate) mod pushdown_rewrite;

// The deterministic-per-document BUILD PIPELINE — rewrite → value-invention →
// member-factor feedback → gated fetch → observed-graph evaluation, all
// engine-side. It used to be the public `prepare`/`Prepared` entry point;
// `esm-libraries-spec.md` §2.5.1 folds it into EsmProblem construction, so what is
// public here is the provider contract and the build-observability seam.
// Native-only (drives `simulate_array`).
/// Named, switchable optimization passes (esm-libraries-spec §2.5.14).
pub(crate) mod document_passes;
pub(crate) mod passes;
pub(crate) mod power_lowering;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod prepare;
pub(crate) mod simplification;

// The EsmProblem / `solve` surface (`esm-libraries-spec.md` §2.5): one noun and
// one verb. Construction does NOT require the solver — only `solve` / `init` /
// `solve_to_completion` do, and those are behind the `solve` feature.
pub(crate) mod problem;
// Strip and expose (API_SPEC §5.8, RFC U6).
pub(crate) mod strip;

// OPT-IN EarthSciIO bridge: a `DataProvider` backed by a real EarthSciIO
// `Provider`. Behind the `esio` feature so the default build does not link
// EarthSciIO — the two rigs stay decoupled, exactly as on the Python side
// (`earthsci_ast.data_sources.esio_provider`), and a caller opts in.
#[cfg(feature = "esio")]
pub mod esio_provider;

/// PJRT runtime for the compiled right-hand side (feature `xla`, OFF by
/// default). See `simulate_array::tape::xla_emit` for the emitter it runs.
#[cfg(feature = "xla")]
pub mod xla_runtime;

// Re-export main types
pub use cadence::{
    Cadence, CadenceError, ClassSummary, MaterializationPoint, Partition, classify, compute_fold,
    fold_buffer_matches, partition_model,
};
pub use canonicalize::{
    CanonicalizeError, canonical_json, canonicalize, canonicalize_document, format_canonical_float,
};
// The document source formats (esm-spec, CONFORMANCE §5.58): Markdown and Typst
// spellings of a whole `.esm` document, printed and read losslessly.
pub use document::{
    ConstructSource, DocumentFormat, MathError, expression_names, parse_document,
    parse_document_with_sources, parse_markdown, parse_math, parse_typst, print_document,
    print_markdown, print_math, print_typst,
};
// The esm-spec §6.3.1 classification API. esm 1.0.0 declares two variable
// types and DERIVES the rest, so these are the only sanctioned way to ask
// which unknowns are ODE states, which are observed, and which parameters are
// Brownian / discrete / sampled / constant.
pub use classification::{
    Classification, LhsForm, SystemKind, algebraic_unknowns, brownian_parameters,
    constant_parameters, declared_system_kind, discrete_parameters, effective_system_kind,
    is_ode_state, observed_definition_json, observed_definitions, observed_unknowns, ode_states,
    sampled_parameters, system_kind,
};
pub use coupling_imports::{
    CouplingImportOptions, expand_coupling_imports, has_coupling_import, is_coupling_library_doc,
};
pub use dae::{DaeError, DiscretizeOptions, apply_dae_contract, default_dae_support, discretize};
pub use data_output::{
    CoordPlan, GridPlan, OutputError, OutputMeta, OutputPlan, VarGridding, VarPlan,
    derive_output_gridding, derive_output_meta, derive_output_plan, group_gridding_by_grid,
    parse_cell_key, plan_dimension_coordinates,
};
pub use expression::{contains, free_parameters, free_variables, simplify};
pub use expression::{evaluate, evaluate_with_operators};
pub use flatten::{
    Contribution, DimensionPromotionRecord, FlattenError, FlattenMetadata, FlattenedSystem,
    LoaderField, TermOrigin, capture_coupling_diagnostics, flatten, flatten_model,
    flatten_with_options,
};
pub use graph::{
    ComponentGraph, ComponentMetadata, ComponentNode, ComponentType, CouplingEdge, DependencyEdge,
    DependencyRelationship, ExpressionGraph, ExpressionGraphInput, ExpressionGraphOptions, Graph,
    VariableKind, VariableNode, component_exists, component_graph, expression_graph,
    expression_graph_with_options, get_component_type, to_dot, to_json_graph, to_mermaid,
};
pub use lift_record::{AppliedOperators, CellInput, LiftedCell, LiftedMount, write_lifts};
pub use parse::{
    LoadOptions, document_json_text, load_document, load_document_recording_lifts,
    load_document_with_options, load_path, load_path_with_options, load_string,
    load_string_with_options,
};
pub use reactions::{
    DeriveError, derive_odes, lower_reactions_to_equations, stoichiometric_matrix,
};
pub use ref_loading::{
    mount_edge_errors, resolve_subsystem_refs, resolve_subsystem_refs_raw,
    resolve_subsystem_refs_with_metaparameters,
};
pub use ref_reader::Sources;
pub use reference_resolution::{
    EdgeKind, ReferenceEdge, ReferenceGraph, ReferenceResolutionError, ReferenceVertex, VertexKind,
    build_reference_graph, resolve_references,
};
pub use sources::{missing_refs, resolve_refs};
// Deprecated alias of `build_reference_graph`, kept for one minor per
// API_SPEC.md §10 (§8 item 17 folded the registry into a trailing argument).
#[allow(deprecated)]
pub use reference_resolution::build_reference_graph_with_index_sets;
// Deprecated alias of `ReferenceResolutionError`, kept for one minor per
// API_SPEC.md §10 (§8 item 10 renamed it). Re-exported behind
// `allow(deprecated)` so the re-export itself does not warn.
#[allow(deprecated)]
pub use reference_resolution::ReferenceError;
pub use relational::{
    FloatKeyError, Key, Num, SemiringOp, canonical_index_set_json, distinct, group_aggregate,
    serialize_keys, serialize_pairs,
};
pub use serialize::{to_json, to_json_compact, write_path};
// Where a loaded document writes the deprecated `records_per_sample`
// (esm-spec §8.5.1), the sites the `deprecated_records_per_sample` load
// warning names.
pub use structural::deprecated_records_per_sample_sites;
pub use substitute::{
    ScopedContext, substitute, substitute_in_model, substitute_in_model_with_context,
    substitute_in_reaction_system, substitute_in_reaction_system_with_context,
    substitute_with_context,
};
pub use template_imports::{
    apply_scope_injections, is_template_library_doc, reject_template_imports_pre_v08,
    resolve_template_machinery,
};
// Document-scoped solver hints (esm-spec §2.2): the spec-version gates, the
// §2.2.2 tolerance resolution order, the §2.2.6 `solver.external` location and
// the §2.2.7 `solver.time_span` interval — the parts of the block that are NOT
// advisory.
pub use solver::{
    TimeOriginSource, reject_solver_external_pre_v13, reject_solver_pre_v11,
    reject_solver_time_span_pre_v13, resolve_time_span, resolve_tolerances,
    solver_external_location, time_origin, timestamp_to_seconds,
};
pub use types::{
    AffectEquation, AutoRecords, ConstValue, ContinuousEvent, Coordinate, CouplingEntry,
    CouplingRole, CovarianceMatrix, DaeInfo, DataSource, DataSourceBinding, DataSourceDeterminism,
    DataSourceKind, DataSourceLocation, DataSourceMetadata, DataSourceTemporal, DiscreteEvent,
    DiscreteEventTrigger, DiscretizedFrom, Distribution, DistributionParam, Domain, Equation,
    EsmFile, Expr, ExpressionNode, FunctionalUpdate, HasSubsystems, InlineValue, Metadata, Model,
    ModelAnalysis, ModelTest, ModelTestAssertion, ModelVariable, Operator, ParameterSweep,
    ParameterUpdate, ParameterUpdateSpec, Placeholder, Plot, PlotAxis, PlotSeries, PlotValue,
    PlotY, Reaction, ReactionSystem, RecordsPerFile, RegionBound, Solver, SolverTimeSpan, Species,
    StoichiometricEntry, Subsystem, SubsystemRef, SweepDimension, SweepRange, TimePoint, TimeSpan,
    Tolerance, UnitConversion, UpdateValue, VariableBound, VariableMapTransform, VariableType,
};
pub use validate::{
    SchemaError, StructuralError, StructuralErrorCode, UnitWarning, ValidationResult,
    ValidationWarning, validate, validate_text,
};
// Deprecated alias of `validate_text`, kept for one minor per API_SPEC.md §10
// (§8 item 13 named the text convenience `validate_text`).
#[allow(deprecated)]
pub use validate::validate_complete;
pub use value_invention::{
    BoundaryKind, ValueInventionError, ValueInventionResult, apply_value_invention,
    materialize_value_invention,
};

pub use pushdown_rewrite::{
    GateAxis, ProviderGate, PushdownRewriteError, desugar_pushdown, pushdown_coupling_pairs,
    pushdown_provider_gates, pushdown_record,
};
// `Flow` is deliberately absent: the build pipeline re-exports the SAME `Flow`
// the solver uses, and the crate root already carries it from `simulate`.
// `prepare` / `Prepared` / `PrepareOptions` are GONE (esm-libraries-spec §2.5.1
// — replaced by `esm_problem` / `EsmProblem` / `ProblemOptions`); what remains is
// the build-time provider contract and the build-observability seam.
#[cfg(not(target_arch = "wasm32"))]
pub use prepare::{PreparePhase, PrepareProgress, PrepareProgressFn};
// Named, switchable optimization passes (esm-libraries-spec §2.5.14).
pub use passes::{
    PassEffect, PassInfo, PassLevel, PassRecord, PassSwitchError, PassSwitches, UnknownPass,
    optimization_passes,
};
// The power-lowering document pass over a document's JSON (esm-libraries-spec
// §2.5.14, "Power lowering"), as the conformance corpus pins it.
pub use power_lowering::{lower_powers, lowers_exponent};
// The simplification document pass over a document's JSON (esm-libraries-spec
// §2.5.14, "Simplification"), as the conformance corpus pins it.
pub use provider::{AxisSel, BuildProviderFactory, DataProvider, ProviderError};
pub use simplification::simplify_expressions;
// A document's `data_sources` bound to readers (esm-spec §8.9), for every host.
pub use data_binding::{BoundDocument, bind_data_sources};

pub use edit::{
    EditError, add_coupling, add_equation, add_model, add_reaction, add_reaction_system,
    add_species, add_variable, remove_coupling, remove_equation, remove_model, remove_reaction,
    remove_species, remove_variable, replace_coupling, replace_equation, update_model_metadata,
};
pub use error::EsmError;
// The central diagnostic-code registry (phase-6 H-2). `diagnostic::codes` is
// the per-code constant form that raise sites reference; `ERROR_CODES` is its
// enumerable `(name, value)` table, the Rust twin of Julia's `ERROR_CODES`
// NamedTuple, TypeScript's `ERROR_CODES` object and Go's `codes.go`.
pub use diagnostic::{ERROR_CODES, error_code_names};
pub use lower_enums::{EnumLoweringError, lower_enums, lower_enums_mut, lower_enums_raw};
pub use migration::{MigrationError, can_migrate, migrate, supported_migration_targets};
// Deprecated alias of `supported_migration_targets`, kept for one minor per
// API_SPEC.md §10 (phase-6 G-2 dropped the `get_` prefix).
#[allow(deprecated)]
pub use migration::get_supported_migration_targets;

pub use compile_error::CompileError;

#[cfg(feature = "solve")]
pub use inline_analyses::{
    AnalysisError, AnalysisReport, AnalysisResult, AnalysisRun, FieldSlice, FieldSnapshot,
    HeatmapAxis, HeatmapValue, InlineAnalysisOptions, PlotData, PlotResult, PlotSeriesData,
    RunStatus, SweepAxes, SweepAxis, run_inline_analyses,
};
#[cfg(feature = "solve")]
pub use inline_tests::{
    AssertionResult, ExternalRun, ExternalSolve, ExternalSolveError, ExternalSolveRequest,
    InlineTestOptions, check_assertion, ephemeral_injected_file, evaluate_cellwise,
    evaluate_cellwise_with_operators, field_reduce, resolve_tolerance, run_inline_tests,
    run_inline_tests_paths, run_inline_tests_with_options, state_cells,
};
pub use simulate::{
    Alg, DEFAULT_ABSTOL, DEFAULT_RELTOL, Flow, IntegratorPrecision, Progress, ProgressFn,
    ReturnCode, SimulateError, Solution, SolutionField, SolutionMetadata, SolveOptions,
    compile_array,
};

// The EsmProblem / `solve` surface. `simulate` is deleted in all its forms.
pub use problem::{
    CallbackFn, CallbackSet, Compiler, CompilerReport, CompilerRuleReport, EnsembleProblem,
    EsmProblem, ProblemInput, ProblemOptions, Remake, Rhs, RuntimeArrayParameters, callbacks,
    compose, esm_problem, observed_field, remake,
};
#[cfg(feature = "solve")]
pub use problem::{
    Integrator, StepStatus, init, initial_state, initial_state_with_snapshot,
    observed_trajectories, observed_trajectory, solution_from_states, solve, solve_ensemble,
    solve_to_completion, step,
};
// Range-restricted and operator-restricted right-hand sides (API_SPEC §5.8).
pub use simulate_array::range::{
    AxisCut, AxisRead, CellElements, CellProgram, CellWorkspace, Decomposition, ElementRead,
    ElementReads, ForcingSet, ForcingSlot, HaloReport, LaneBlock, LaneInputs, LaneKind, LaneLayout,
    LaneProgram, LaneSlots, ParamSlot, ReadAt, ReadKind, ReadRun, RhsError, RhsOptions, RhsProgram,
    RhsSelection, RhsWorkspace, SharePosition, SlotKind, StateBlock, TileBlock, TileBox,
    TileLayout, TileProgram, forcing_from_sample, rhs_program, rhs_program_compiled,
    rhs_program_with_options,
};
// A program as a fragment of a caller's own XLA computation
// (`RhsProgram::xla_fragment`; Rust only, API_SPEC §5.8).
#[cfg(feature = "xla")]
pub use simulate_array::tape::xla_emit::{
    DuBlock, ForcingBlock, FragmentArgs, FragmentCheck, FragmentOutput, StateBinding, XlaEmitError,
    XlaFragment,
};
// Strip and expose (API_SPEC §5.8): stripped constructs and standalone kernels.
pub use problem::stripped;
pub use simulate_array::range::{
    Kernel, KernelBlock, KernelOutput, KernelSet, KernelSpec, KernelWorkspace, compile_kernels,
};
pub use strip::{
    EventKind, StripSet, StrippedConstructs, StrippedEvent, StrippedInitialization,
    StrippedResidual, StrippedUpdate, ZBlock,
};
pub use units::{
    Dimension, EquationDimensionVerdict, ExactScale, Rational, ScaleFactor, UNIT_FINDING_ANALYSIS,
    UNIT_FINDING_DIMENSIONAL_MISMATCH, UNIT_FINDING_DIMENSIONLESS_LITERAL,
    UNIT_FINDING_UNPARSEABLE, Unit, UnitError, UnitFinding, UnitParseFailure, UnitSeverity,
    build_unit_env, check_dimensional_consistency, check_equation_dimensions,
    check_equation_dimensions_with_operators, check_expression_dimensions, convert_units,
    equation_dimension_verdict, equation_dimension_verdict_with_operators, model_unit_env,
    parse_unit, validate_equation_dimensions,
};

/// This crate's OWN version — NOT the `.esm` format version, which is
/// [`SCHEMA_VERSION`]. The two are unrelated numbers. Every binding exposes
/// both, under these two names.
pub const LIBRARY_VERSION: &str = env!("CARGO_PKG_VERSION");
/// ESM schema version supported by this implementation. Must track the
/// version in `esm-schema.json`'s `$id` / esm-spec.md; the
/// `schema_version_matches_bundled_schema` test enforces it, and
/// `parse::library_version()` (major-compat gating) derives from it.
pub const SCHEMA_VERSION: &str = "2.8.0";

#[cfg(test)]
mod version_tests {
    /// SCHEMA_VERSION must track the version embedded in the bundled schema's
    /// `$id` (and therefore esm-spec.md).
    #[test]
    fn schema_version_matches_bundled_schema() {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("esm-schema.json")).expect("bundled schema parses");
        let id = schema["$id"].as_str().expect("schema has an $id");
        assert!(
            id.contains(&format!("/{}/", crate::SCHEMA_VERSION)),
            "SCHEMA_VERSION {} does not match schema $id {}",
            crate::SCHEMA_VERSION,
            id
        );
    }
}
