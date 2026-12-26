//! Compile-time proof that the crate root's public names are real paths.
//!
//! `scripts/gen-api-surface.py` lists the root surface by reading `src/lib.rs` as
//! text (`API_SPEC.md` §9), which cannot tell that a `pub use x::Y` names a `Y`
//! hidden behind a `cfg`. If any name below is renamed or removed, this file
//! stops compiling. It is a representative sample, not the whole surface.

#[test]
#[allow(unused_imports, deprecated)]
fn root_names_resolve() {
    use earthsci_ast::{
        // Errors.
        EsmError,
        // Core format surface.
        EsmFile,
        Expr,
        // Flatten / validate / display / canonicalize.
        FlattenedSystem,
        // Versions.
        LIBRARY_VERSION,
        Metadata,
        Model,
        ModelVariable,
        ReactionSystem,
        SCHEMA_VERSION,
        SchemaError,
        StructuralError,
        ValidationResult,
        // Classification (esm-spec §6.3.1).
        algebraic_unknowns,
        canonical_json,
        canonicalize,
        declared_system_kind,
        effective_system_kind,
        expression_names,
        flatten,
        // Expression operations.
        free_variables,
        is_ode_state,
        load_document,
        load_path,
        load_string,
        observed_unknowns,
        ode_states,
        parse_math,
        print_math,
        simplify,
        substitute,
        system_kind,
        to_json,
        to_json_compact,
        validate,
        write_path,
    };
}
