"""
ESM Format - EarthSciML Abstract Syntax Tree Format

A Python package for handling Earth System Model serialization and mathematical expressions.
This is the core implementation of the ESM Library Specification (see ``esm-spec.md``);
the supported format version is ``earthsci_ast.SCHEMA_VERSION``, and this
package's own version is ``earthsci_ast.LIBRARY_VERSION``.
"""

from __future__ import annotations

from importlib.metadata import PackageNotFoundError, version as _pkg_version

# Base exception
from .errors import EarthSciAstError

# Core data types
from .esm_types import (
    Expr,
    ExprNode,
    Equation,
    AffectEquation,
    ModelVariable,
    Model,
    Species,
    Parameter,
    Reaction,
    ReactionSystem,
    ContinuousEvent,
    DiscreteEvent,
    DiscreteEventTrigger,
    Distribution,
    ParameterUpdate,
    FunctionalUpdate,
    DataSource,
    DataSourceKind,
    DataSourceLocation,
    DataSourceTemporal,
    DataSourceBinding,
    DataSourceDeterminism,
    Operator,
    CouplingEntry,
    CouplingImport,
    Domain,
    TemporalDomain,
    Reference,
    Metadata,
    EsmFile,
    Solver,
    SolverTimeSpan,
)

from .precision import precision_source

# Document-scoped solver hints (esm-spec §2.2): the spec-version gate and the
# §2.2.2 tolerance resolution order — the two parts of the block that are NOT
# advisory.
from .solver import (
    SolverBlockError,
    reject_solver_external_pre_v13,
    reject_solver_pre_v11,
    reject_solver_time_span_pre_v13,
    resolve_time_span,
    resolve_tolerances,
    solver_external_location,
    time_origin,
    timestamp_to_seconds,
)

# Core parsing and serialization.
#
# `load(path_or_string_or_dict)` sniffed its argument -- `os.path.exists(s)`
# decided whether a string was a path or JSON text -- while the SAME name meant
# a path in Julia and Go and JSON text in TypeScript and Rust. It is replaced
# by three entry points that say which they are. `save(file, path=None)`
# likewise both returned the payload and (optionally) wrote it; `to_json` is
# now pure and `write_path` writes.
from .parse import (
    SCHEMA_VERSION,
    deprecated_records_per_sample_sites,
    load_document,
    load_path,
    load_string,
    SchemaValidationError,
    UnsupportedVersionError,
    CircularReferenceError,
    SubsystemRefError,
    resolve_subsystem_refs,
    resolve_model_refs,
)
from .serialize import to_json, to_json_compact, write_path

# Expression-template expansion (esm-spec §9.6) and template-library imports
# + load-time metaparameters (esm-spec §9.7 /
# docs/content/rfcs/template-library-imports.md).
from .lower_expression_templates import (
    Expand,
    ExpressionTemplateError,
    emit_document,
    emit_esm_string,
    expand_document,
    flatten_template_registries,
    lower_expression_templates,
    reject_expression_templates_pre_v04,
)
from .template_imports import (
    MAX_TEMPLATE_EXPANSION_DEPTH,
    reject_template_imports_pre_v08,
    resolve_template_machinery,
)

# Coupling-library files + `coupling_import` role binding (esm-spec §10.9–§10.11;
# docs/content/rfcs/coupling-libraries-role-binding.md).
from .coupling_imports import (
    expand_coupling_imports,
    is_coupling_library_doc,
)

# Coupled system flattening (spec §4.7.5 + §4.7.6)
from .flatten import (
    flatten,
    FlattenedSystem,
    FlattenedEquation,
    FlattenedVariable,
    TermOrigin,
    Contribution,
    LoaderField,
    FlattenMetadata,
    FlattenError,
    ConflictingDerivativeError,
    CoupleAdditiveNoTendencyError,
    CoupleMultiplicativeNoTendencyError,
    CoupleReplacementNotAlgebraicError,
    OperatorComposeNoMergeError,
    OperatorComposeRequireMatchError,
    OperatorComposeAmbiguousBareNameError,
    PlaceholderScopeNameTakenError,
    PlaceholderAxisMissingError,
    PlaceholderInstanceAmbiguousError,
    PlaceholderLiftError,
    PlaceholderUnknownNotRepeatedError,
    DimensionPromotionError,
    UnmappedDomainError,
    UnsupportedMappingError,
    DomainUnitMismatchError,
    DomainExtentMismatchError,
    SliceOutOfDomainError,
    CyclicPromotionError,
    UnsupportedDimensionalityError,
)

# The diagnostic-code registry (API_SPEC.md §8). Canonical spelling in every
# binding; the VALUES are a cross-binding contract.
from .error_handling import ERROR_CODES

# Validation (Core tier requirement)
from .validation import (
    validate,
    validate_path,
    validate_text,
    ValidationResult,
    ValidationError,
    ValidationWarning,
    UnitWarning,
)

# Enum lowering (esm-spec §9.3). `lower_enums` is PURE and `lower_enums_mut` is
# the in-place twin, per API_SPEC.md §8 item 15.
from .enums import EnumLoweringError, lower_enums, lower_enums_mut

# Expression engine (Core tier requirement)
from .expression import (
    free_variables,
    free_parameters,
    contains,
    simplify,
    to_sympy,
    from_sympy,
    symbolic_jacobian as jacobian,
)

# Scalar expression evaluator — the official ESS Python runner entry point
from .numpy_interpreter import evaluate

# Substitution (Core tier requirement)
from .substitute import (
    substitute,
    substitute_in_model,
    substitute_in_reaction_system,
    expand_equation_placeholders,
    has_var_placeholder,
)

# Analysis tier - reaction system analysis
from .reactions import (
    derive_odes,
    stoichiometric_matrix,
    substrate_matrix,
    product_matrix,
)

# Analysis tier - reference resolution (semiring-FAQ node addressing, RFC §6.1)
from .reference_resolution import (
    build_reference_graph,
    resolve_references,
    ReferenceGraph,
    ReferenceVertex,
    ReferenceEdge,
    ReferenceResolutionError,
    VertexKind,
    EdgeKind,
)

# Build-time relational engine — value-invention primitives (RFC
# semiring-faq-unified-ir §5.5; CONFORMANCE_SPEC.md §5.5)
from .relational import (
    FloatKeyError,
    distinct,
    equijoin,
    group_aggregate,
    canonical_index_set_json,
    serialize_canonical,
)

# The document-level canonical step (esm-spec §4.8.2): every units string in
# the canonical unit spelling.
from .canonicalize import canonicalize_document

# The document source formats (CONFORMANCE_SPEC §5.58): a document as Markdown or
# Typst text, printed and read back losslessly.
from .document import (
    DocumentFormat,
    expression_names,
    parse_document,
    parse_markdown,
    parse_math,
    parse_typst,
    print_document,
    print_markdown,
    print_math,
    print_typst,
)

# Jupyter rich display (esm-libraries-spec §5.3.6): installs `_repr_latex_` on
# Equation, Model, ReactionSystem and EsmFile, built on `print_math`.
from . import jupyter as _jupyter  # noqa: F401

# The esm 1.0.0 classification API (esm-spec §6.3.1) — the ONE sanctioned way
# to recover the finer categories a solver needs from the two declared variable
# types. Every site that used to branch on `variable.type == "state"` /
# `"observed"` / `"brownian"` / `"discrete"` calls these instead.
from .classification import (
    ClassificationError,
    algebraic_unknowns,
    assert_partitions,
    brownian_parameters,
    constant_parameters,
    declared_system_kind,
    effective_system_kind,
    discrete_parameters,
    is_ode_state,
    model_nodes,
    observed_definitions,
    observed_unknowns,
    ode_states,
    sampled_parameters,
    system_kind,
    unknowns,
)

# Build-time cadence-partition pass — the structural_simplify analogue (RFC
# semiring-faq-unified-ir §6.1; CONFORMANCE_SPEC.md §5.7)
from .cadence import (
    CadenceError,
    Partition,
    partition,
)

# Build-time value-invention front-door — derived index-sets (`distinct`)
# resolved via the relational engine, ONCE at setup (RFC §6.1 / §5.5).
from .value_invention import (
    ValueInventionError,
    ValueInventionResult,
    materialize_value_invention,
)

# Analysis tier - unit validation
from .units import (
    validate_units,
    convert_units,
    UnitValidator,
    UnitValidationResult,
    UnitFinding,
    UNIT_FINDING_DIMENSIONAL_MISMATCH,
    UNIT_FINDING_UNPARSEABLE,
    UNIT_FINDING_ANALYSIS,
    UNIT_FINDING_DIMENSIONLESS_LITERAL,
    UnitConversionResult,
)

# Core editing operations
from .edit import (
    ESMEditor,
    EditOperation,
    EditResult,
    # Canonical bare-verb spellings (API_SPEC.md 8 item 7).
    add_variable,
    rename_variable,
    remove_variable,
    add_equation,
    remove_equation,
    add_reaction,
    remove_reaction,
    add_species,
    remove_species,
    add_continuous_event,
    add_discrete_event,
    remove_event,
    add_coupling,
    remove_coupling,
    merge,
    extract,
    # Deprecated container-suffixed aliases, kept for one minor (API_SPEC.md 10).
    add_variable_to_model,
    rename_variable_in_model,
    remove_variable_from_model,
    add_equation_to_model,
    remove_equation_from_model,
    add_reaction_to_system,
    remove_reaction_from_system,
    add_species_to_system,
    remove_species_from_system,
    add_continuous_event_to_model,
    add_discrete_event_to_model,
    remove_event_from_model,
    add_coupling_to_file,
    remove_coupling_from_file,
    merge_esm_files,
    extract_component_from_file,
)

# Simulation tier - box-model ODE and discretized-PDE simulation.
# scipy is an OPTIONAL dependency (the `simulate` extra; esm-libraries-spec
# §2.5.9 forbids a library embedding a solver as a runtime dependency). These
# modules are written to import WITHOUT it — the solver import is guarded at
# module scope and `solve` reports the miss at call time — so this block
# normally succeeds on a base install too, and the guard is the backstop for a
# genuinely broken install.
_has_simulation = False
try:
    from .simulation import (  # noqa: F401 — re-exported via __all__ below
        evaluate_rhs,
        BuildInspection,
        SimulationError,
    )

    _has_simulation = True
except ImportError:
    # scipy (a hard dep) missing only in a broken install; skip the sim tier.
    pass

# The simulation EsmProblem surface (esm-libraries-spec §2.5, API_SPEC §5.8): one
# noun and one verb, plus the raw-dict pushdown desugar. `simulate` / `prepare`
# / `PreparedModel` are DELETED, not deprecated — EsmProblem construction absorbs
# what `prepare` did, and `solve` is the run.
_has_problem = False
try:
    from .compiler import (  # noqa: F401 — re-exported via __all__ below
        COMPILERS,
        Compiler,
        CompilerRefusedRuleError,
        CompilerReport,
        CompilerUnavailableError,
        CompilerUnknownError,
        RuleTier,
    )
    from .problem import (  # noqa: F401 — re-exported via __all__ below
        CallbackSet,
        EnsembleProblem,
        Integrator,
        EsmProblem,
        ReturnCode,
        Solution,
        callbacks,
        esm_problem,
        init,
        observed_field,
        remake,
        solve,
        solve_all,
        step,
    )
    from .passes import PassInfo, PassRecord, optimization_passes, pass_switches  # noqa: F401
    from .power_lowering import lower_powers, lowers_exponent  # noqa: F401
    from .simplification import simplify_expressions  # noqa: F401
    from .pushdown_rewrite import desugar_pushdown, pushdown_diagnostics  # noqa: F401
    from .jax_compiler.element_reads import (  # noqa: F401 — re-exported via __all__ below
        AxisRead,
        CellElements,
        ElementRead,
        ElementReads,
        ReadRun,
    )
    from .jax_compiler.forcing import (  # noqa: F401 — re-exported via __all__ below
        ForcingSet,
        ForcingSlot,
        forcing_from_sample,
        replace_forcing,
    )
    from .jax_compiler.kernel_programs import Kernel, KernelSet  # noqa: F401
    from .jax_compiler.kernels import KernelBlock, kernel_layout  # noqa: F401
    from .jax_compiler.lane_programs import CellProgram, LaneProgram  # noqa: F401
    from .jax_compiler.lanes import LaneBlock, LaneLayout  # noqa: F401
    from .jax_compiler.programs import ParamSlot, RhsProgram, StateBlock  # noqa: F401
    from .jax_compiler.range_programs import TileProgram  # noqa: F401
    from .jax_compiler.tiles import Decomposition, TileBlock, TileLayout  # noqa: F401
    from .range_restricted import (  # noqa: F401 — re-exported via __all__ below
        cell_program,
        default_forcing_set,
        element_reads,
        forcing_epoch,
        forcing_set,
        halo,
        initial_state,
        lane_layout,
        lanes,
        parameter_vector,
        reads_at_cells,
        restrict,
        rhs_program,
        select,
        tile_layout,
    )
    from .strip import (  # noqa: F401 — re-exported via __all__ below
        StrippedConstructs,
        compile_kernels,
        is_stripped,
        stripped,
    )

    _has_problem = True
except ImportError:
    pass

# Graph representations (esm-libraries-spec §4.8)
from .graph import (
    ComponentNode,
    CouplingEdge,
    DependencyEdge,
    Graph,
    GraphEdge,
    VariableNode,
    component_exists,
    component_graph,
    component_type,
    expression_graph,
    to_dot,
    to_json as to_json_graph,
    to_mermaid,
)

# Version migration (esm-libraries-spec §8.3)
from .migration import (
    MigrationError,
    can_migrate,
    migrate,
    supported_migration_targets,
)

# Code generation (for interoperability)
from .codegen import (
    to_julia_code,
    to_python_code,
)

# Unit conversion on a data-source binding (esm-spec §8.4). These three are
# CORE, not part of the loader tier: Julia defines them in `src/unit_conversion.jl`
# and exports them from the main module (not from `EarthSciASTEarthSciIOExt`),
# TypeScript exports `UnitConversionError` from its index, and API_SPEC.md §6
# carries all three as `stable`. They are pure — sympy/pint arithmetic over a
# declared conversion, no file ever opened — so they stay at the top level even
# though this binding happens to file them under `data_sources/`.
#
# The REST of `data_sources` (the loader stack proper: url templates, time
# resolution, mirror fallback, the cache, and the grid/points/static readers) is
# NO LONGER re-exported here — phase-6 H-4. Import it from its own package:
#
#     from earthsci_ast.data_sources import load_grid, expand_url_template
#
# `__getattr__` below turns the old top-level spellings into an AttributeError
# that says exactly that, rather than a bare "module has no attribute".
from .data_sources.variables import (
    UnitConversionError,
    apply_unit_conversion,
    parse_unit_conversion,
)

# Single source of truth: the installed distribution metadata (pyproject.toml).
# Falls back gracefully when the package is imported from a source tree that
# was never installed (e.g. `PYTHONPATH=src`).
try:
    __version__ = _pkg_version("earthsci-ast")
except PackageNotFoundError:  # pragma: no cover - source-tree import
    __version__ = "0.0.0+unknown"

#: This package's OWN version -- the cross-binding spelling of ``__version__``.
#: Distinct from :data:`SCHEMA_VERSION`, the `.esm` FORMAT version; the two are
#: unrelated numbers.
LIBRARY_VERSION: str = __version__

# Streamlined public API - only Core + Analysis + Simulation tier functionality
__all__ = [
    # The esm 1.0.0 classification API (esm-spec §6.3.1)
    "ode_states",
    "observed_unknowns",
    "algebraic_unknowns",
    "is_ode_state",
    "brownian_parameters",
    "discrete_parameters",
    "sampled_parameters",
    "constant_parameters",
    "system_kind",
    "declared_system_kind",
    "effective_system_kind",
    "unknowns",
    "observed_definitions",
    "assert_partitions",
    "model_nodes",
    "ClassificationError",
    # Core data types
    "Expr",
    "ExprNode",
    "Equation",
    "AffectEquation",
    "ModelVariable",
    "Model",
    "Species",
    "Solver",
    "SolverBlockError",
    "SolverTimeSpan",
    "reject_solver_external_pre_v13",
    "reject_solver_pre_v11",
    "reject_solver_time_span_pre_v13",
    "resolve_time_span",
    "resolve_tolerances",
    "precision_source",
    "solver_external_location",
    "time_origin",
    "timestamp_to_seconds",
    "Parameter",
    "Reaction",
    "ReactionSystem",
    "ContinuousEvent",
    "DiscreteEvent",
    "DiscreteEventTrigger",
    "Distribution",
    "ParameterUpdate",
    "FunctionalUpdate",
    "DataSource",
    "DataSourceKind",
    "DataSourceLocation",
    "DataSourceTemporal",
    "DataSourceBinding",
    "DataSourceDeterminism",
    "Operator",
    "CouplingEntry",
    "CouplingImport",
    "Domain",
    "TemporalDomain",
    "Reference",
    "Metadata",
    "EsmFile",
    # Core parsing and serialization
    "load_path",
    "load_string",
    "load_document",
    "deprecated_records_per_sample_sites",
    "to_json",
    "to_json_compact",
    "write_path",
    "SCHEMA_VERSION",
    "LIBRARY_VERSION",
    "resolve_subsystem_refs",
    "resolve_model_refs",
    # Expression templates (esm-spec §9.6) + template-library imports and
    # load-time metaparameters (esm-spec §9.7)
    "ExpressionTemplateError",
    "lower_expression_templates",
    "expand_document",
    "Expand",
    "emit_document",
    "emit_esm_string",
    "flatten_template_registries",
    "reject_expression_templates_pre_v04",
    "MAX_TEMPLATE_EXPANSION_DEPTH",
    "reject_template_imports_pre_v08",
    "resolve_template_machinery",
    "EarthSciAstError",
    # Coupling-library files + `coupling_import` role binding (esm-spec §10.9–§10.11)
    "expand_coupling_imports",
    "is_coupling_library_doc",
    # Validation
    "ERROR_CODES",
    "validate",
    "validate_path",
    "validate_text",
    "UnitWarning",
    "lower_enums",
    "lower_enums_mut",
    "EnumLoweringError",
    "ValidationResult",
    "ValidationError",
    "ValidationWarning",
    "SchemaValidationError",
    "UnsupportedVersionError",
    "CircularReferenceError",
    "SubsystemRefError",
    # Coupled system flattening (spec §4.7.5 + §4.7.6)
    "flatten",
    "FlattenedSystem",
    "FlattenedEquation",
    "FlattenedVariable",
    "TermOrigin",
    "Contribution",
    "LoaderField",
    "FlattenMetadata",
    "FlattenError",
    "ConflictingDerivativeError",
    "CoupleAdditiveNoTendencyError",
    "CoupleMultiplicativeNoTendencyError",
    "CoupleReplacementNotAlgebraicError",
    "OperatorComposeNoMergeError",
    "OperatorComposeRequireMatchError",
    "OperatorComposeAmbiguousBareNameError",
    "PlaceholderScopeNameTakenError",
    "PlaceholderAxisMissingError",
    "PlaceholderInstanceAmbiguousError",
    "PlaceholderLiftError",
    "PlaceholderUnknownNotRepeatedError",
    "DimensionPromotionError",
    "UnmappedDomainError",
    "UnsupportedMappingError",
    "DomainUnitMismatchError",
    "DomainExtentMismatchError",
    "SliceOutOfDomainError",
    "CyclicPromotionError",
    "UnsupportedDimensionalityError",
    # Expression engine
    "free_variables",
    "free_parameters",
    "contains",
    "simplify",
    "to_sympy",
    "from_sympy",
    "jacobian",
    "evaluate",
    # Substitution
    "substitute",
    "substitute_in_model",
    "substitute_in_reaction_system",
    "expand_equation_placeholders",
    "has_var_placeholder",
    # Reaction system analysis
    "derive_odes",
    "stoichiometric_matrix",
    "substrate_matrix",
    "product_matrix",
    # Reference resolution (semiring-FAQ node addressing, RFC §6.1)
    "build_reference_graph",
    "resolve_references",
    "ReferenceGraph",
    "ReferenceVertex",
    "ReferenceEdge",
    "ReferenceResolutionError",
    "VertexKind",
    "EdgeKind",
    # Build-time relational engine (value-invention primitives)
    "FloatKeyError",
    "distinct",
    "equijoin",
    "group_aggregate",
    "canonical_index_set_json",
    "serialize_canonical",
    "canonicalize_document",
    # Document source formats (Markdown / Typst)
    "DocumentFormat",
    "expression_names",
    "parse_document",
    "parse_markdown",
    "parse_math",
    "parse_typst",
    "print_document",
    "print_markdown",
    "print_math",
    "print_typst",
    # Build-time cadence-partition pass (structural_simplify analogue)
    "CadenceError",
    "Partition",
    "partition",
    # Build-time value-invention front-door (derived index-sets via relational engine)
    "ValueInventionError",
    "ValueInventionResult",
    "materialize_value_invention",
    # Unit validation
    "validate_units",
    "convert_units",
    "UnitValidator",
    "UnitValidationResult",
    "UnitFinding",
    "UNIT_FINDING_DIMENSIONAL_MISMATCH",
    "UNIT_FINDING_UNPARSEABLE",
    "UNIT_FINDING_ANALYSIS",
    "UNIT_FINDING_DIMENSIONLESS_LITERAL",
    "UnitConversionResult",
    # Editing operations
    "ESMEditor",
    "EditOperation",
    "EditResult",
    # Editing -- canonical bare-verb names (API_SPEC.md 8 item 7).
    "add_variable",
    "rename_variable",
    "remove_variable",
    "add_equation",
    "remove_equation",
    "add_reaction",
    "remove_reaction",
    "add_species",
    "remove_species",
    "add_continuous_event",
    "add_discrete_event",
    "remove_event",
    "add_coupling",
    "remove_coupling",
    "merge",
    "extract",
    # Editing -- deprecated container-suffixed aliases (API_SPEC.md 10).
    "add_variable_to_model",
    "rename_variable_in_model",
    "remove_variable_from_model",
    "add_equation_to_model",
    "remove_equation_from_model",
    "add_reaction_to_system",
    "remove_reaction_from_system",
    "add_species_to_system",
    "remove_species_from_system",
    "add_continuous_event_to_model",
    "add_discrete_event_to_model",
    "remove_event_from_model",
    "add_coupling_to_file",
    "remove_coupling_from_file",
    "merge_esm_files",
    "extract_component_from_file",
    # Graph representations (esm-libraries-spec §4.8)
    "Graph",
    "GraphEdge",
    "ComponentNode",
    "CouplingEdge",
    "VariableNode",
    "DependencyEdge",
    "component_graph",
    "expression_graph",
    "component_exists",
    "component_type",
    "to_dot",
    "to_mermaid",
    "to_json_graph",
    # Version migration (esm-libraries-spec §8.3)
    "migrate",
    "can_migrate",
    "supported_migration_targets",
    "MigrationError",
    # Code generation
    "to_julia_code",
    "to_python_code",
    # Unit conversion on a data-source binding (esm-spec §8.4) — core, shared
    # with Julia and (for the error) TypeScript. The loader stack that used to
    # be listed here now lives in `earthsci_ast.data_sources`; see H-4.
    "UnitConversionError",
    "apply_unit_conversion",
    "parse_unit_conversion",
]

# Add simulation components. scipy is optional (the `simulate` extra) but these
# modules import without it, so this normally runs on a base install; the guard
# is the backstop for a broken install — see the import block above.
if _has_simulation:
    __all__.extend(
        [
            "evaluate_rhs",
            "BuildInspection",
            "SimulationError",
        ]
    )

if _has_problem:
    __all__.extend(
        [
            "esm_problem",
            "EsmProblem",
            "solve",
            "Solution",
            "ReturnCode",
            "remake",
            "callbacks",
            "CallbackSet",
            "init",
            "Integrator",
            "step",
            "solve_all",
            "EnsembleProblem",
            "observed_field",
            "desugar_pushdown",
            "pushdown_diagnostics",
            # Named, switchable optimization passes (esm-libraries-spec §2.5.14).
            "optimization_passes",
            "pass_switches",
            "PassInfo",
            "PassRecord",
            "lower_powers",
            "lowers_exponent",
            "simplify_expressions",
            # Choosing the compiler (API_SPEC §5.8, esm-libraries-spec §2.5.10).
            "Compiler",
            "COMPILERS",
            "CompilerReport",
            "RuleTier",
            "CompilerUnknownError",
            "CompilerUnavailableError",
            "CompilerRefusedRuleError",
            # Strip and expose (API_SPEC §5.8). compile_kernels is provided by
            # compiler="jax" and is compiler_unavailable under any other.
            "StrippedConstructs",
            "stripped",
            "is_stripped",
            "compile_kernels",
            "Kernel",
            "KernelBlock",
            "KernelSet",
            "kernel_layout",
            # The public and range-restricted right-hand sides (API_SPEC §5.8),
            # likewise.
            "rhs_program",
            "RhsProgram",
            "ParamSlot",
            "StateBlock",
            "parameter_vector",
            "initial_state",
            "ForcingSet",
            "ForcingSlot",
            "forcing_set",
            "default_forcing_set",
            "forcing_epoch",
            "forcing_from_sample",
            "replace_forcing",
            "select",
            "Decomposition",
            "TileBlock",
            "TileLayout",
            "TileProgram",
            "tile_layout",
            "halo",
            "restrict",
            "LaneBlock",
            "LaneLayout",
            "LaneProgram",
            "CellProgram",
            "lane_layout",
            "lanes",
            "cell_program",
            "AxisRead",
            "CellElements",
            "ElementRead",
            "ElementReads",
            "ReadRun",
            "element_reads",
            "reads_at_cells",
        ]
    )


# ---------------------------------------------------------------------------
# Retired top-level spellings (phase-6 H-4)
# ---------------------------------------------------------------------------
#: The loader-stack names this module used to re-export. They were never
#: deleted — they moved one level down, to the package that defines them — so a
#: plain "module has no attribute" would be a bad answer. `__getattr__` below
#: answers with the import line that works.
_MOVED_TO_DATA_SOURCES = frozenset(
    {
        "UrlTemplateError",
        "expand_url_template",
        "expand_with_mirrors",
        "template_placeholders",
        "TimeResolutionError",
        "parse_iso_duration",
        "file_anchor_for_time",
        "file_anchors_in_range",
        "records_for_file",
        "MirrorFallbackError",
        "open_with_fallback",
        "CacheMiss",
        "cache_path_for_url",
        "cached_fetcher",
        "cached_opener",
        "resolve_data_dir",
        "apply_variable_mapping",
        "GridLoaderError",
        "GridLoader",
        "load_grid",
        "PointsLoaderError",
        "PointsLoader",
        "load_points",
        "StaticLoaderError",
        "StaticLoader",
        "load_static",
        "DataSourceDispatchError",
        "load_data",
        "resolve_files",
    }
)


def __getattr__(name: str):
    """Explain the H-4 move instead of a bare missing-attribute error.

    Raises :class:`AttributeError` either way — this is NOT a compatibility
    shim, and the name is genuinely not re-exported here any more (see
    ``API_SPEC.md`` §8 row H-4). It only makes the failure self-diagnosing.
    """
    if name in _MOVED_TO_DATA_SOURCES:
        raise AttributeError(
            f"`earthsci_ast.{name}` moved to the data-loading tier in phase-6 "
            f"H-4 and is no longer re-exported at the top level. Import it "
            f"from its own package instead:\n\n"
            f"    from earthsci_ast.data_sources import {name}\n\n"
            f"The base install carries that package; only the xarray-backed "
            f'grid/static openers need the extra: pip install "earthsci-ast[data]".'
        )
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
