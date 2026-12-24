//! JSON serialization for ESM files

use crate::{EsmFile, error::EsmError};
use std::path::Path;

/// Serialize an ESM file to JSON string
///
/// This function converts an `EsmFile` struct back to a JSON string.
/// The output will be pretty-printed for human readability.
///
/// # Arguments
///
/// * `esm_file` - The ESM file to serialize
///
/// # Returns
///
/// * `Ok(String)` - Successfully serialized JSON string
/// * `Err(EsmError)` - Serialization error
///
/// # Examples
///
/// ```rust
/// use earthsci_ast::{EsmFile, Metadata, to_json};
///
/// let esm_file = EsmFile {
///     esm: "1.0.0".to_string(),
///     metadata: Metadata {
///         name: Some("test_model".to_string()),
///         ..Default::default()
///     },
///     ..Default::default()
/// };
///
/// let json = to_json(&esm_file).expect("Failed to serialize ESM file");
/// assert!(json.contains("\"esm\": \"1.0.0\""));
/// ```
pub fn to_json(esm_file: &EsmFile) -> Result<String, EsmError> {
    if let Some(written) = lifts_written(esm_file)? {
        return to_json(&written);
    }
    let mut value = serde_json::to_value(esm_file).map_err(EsmError::JsonParse)?;
    write_component_operators(esm_file, &mut value);
    crate::version_gates::raise_emit_floors(&mut value);
    serde_json::to_string_pretty(&value).map_err(EsmError::JsonParse)
}

/// Serialize an ESM file to compact JSON string (no pretty printing)
///
/// This function is similar to [`to_json`] but produces compact JSON without
/// extra whitespace, suitable for storage or transmission. It is a separate
/// function rather than a `to_json(file, opts)` flag because Rust has no
/// default arguments and a one-field options struct plus a
/// `to_json_with_options` twin is heavier than the pair.
///
/// # Arguments
///
/// * `esm_file` - The ESM file to serialize
///
/// # Returns
///
/// * `Ok(String)` - Successfully serialized compact JSON string
/// * `Err(EsmError)` - Serialization error
pub fn to_json_compact(esm_file: &EsmFile) -> Result<String, EsmError> {
    if let Some(written) = lifts_written(esm_file)? {
        return to_json_compact(&written);
    }
    let mut value = serde_json::to_value(esm_file).map_err(EsmError::JsonParse)?;
    write_component_operators(esm_file, &mut value);
    crate::version_gates::raise_emit_floors(&mut value);
    serde_json::to_string(&value).map_err(EsmError::JsonParse)
}

/// The document to emit for one that records a `lift_over` mount
/// ([`crate::write_lifts`]); `None` when `esm_file` records none.
fn lifts_written(esm_file: &EsmFile) -> Result<Option<EsmFile>, EsmError> {
    crate::lift_record::write_lifts(esm_file).map_err(|e| EsmError::SchemaDiagnostic {
        code: e.code,
        message: e.to_string(),
        findings: Vec::new(),
    })
}

/// `esm_file` as the JSON document it denotes, each component's operator
/// registry written back as its `operators` block
/// ([`write_component_operators`]), so every operator reference it keeps
/// resolves when it is read back.
pub(crate) fn document_value(esm_file: &EsmFile) -> Result<serde_json::Value, serde_json::Error> {
    let mut value = serde_json::to_value(esm_file)?;
    write_component_operators(esm_file, &mut value);
    Ok(value)
}

/// Write each component's operator registry back as its `operators` block
/// (esm-spec §9.6.4 rule 5): the references a loaded document keeps are
/// written as they are, and the definitions they name travel with them, as
/// the load materialized them ([`crate::EsmFile::component_operators`]),
/// without the load's private records. Mirrors the Julia reference
/// `serialize_esm_file`.
fn write_component_operators(esm_file: &EsmFile, value: &mut serde_json::Value) {
    let Some(blocks) = &esm_file.component_templates else {
        return;
    };
    for (key, block) in blocks {
        let Some((compkind, cname)) = key.split_once('.') else {
            continue;
        };
        let Some(comp) = value
            .get_mut(compkind)
            .and_then(|c| c.get_mut(cname))
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        let mut block = block.clone();
        crate::lower_expression_templates::strip_fixed_units(&mut block);
        comp.insert("operators".to_string(), block);
    }
}

/// Write an ESM file to `path` as pretty-printed JSON.
///
/// Returns `Ok(())`, never the payload: no function in this API both writes
/// and hands back the serialized bytes — call [`to_json`] when you want the
/// string.
pub fn write_path<P: AsRef<Path>>(esm_file: &EsmFile, path: P) -> Result<(), EsmError> {
    let path = path.as_ref();
    let json = to_json(esm_file)?;
    std::fs::write(path, json).map_err(|e| EsmError::FileWrite {
        path: path.display().to_string(),
        source: e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::var;
    use crate::types::{Equation, Metadata, ModelVariable, VariableType};
    use crate::{Expr, Model};
    use indexmap::IndexMap;

    #[test]
    fn test_save_minimal_file() {
        let esm_file = EsmFile {
            esm: "0.1.0".to_string(),
            metadata: Metadata {
                name: Some("test_model".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };

        let result = to_json(&esm_file);
        assert!(result.is_ok());

        let json = result.unwrap();
        assert!(json.contains("\"esm\": \"0.1.0\""));
        assert!(json.contains("\"name\": \"test_model\""));
    }

    #[test]
    fn test_save_with_model() {
        let mut models = IndexMap::new();
        let mut variables = IndexMap::new();
        variables.insert(
            "x".to_string(),
            ModelVariable {
                default: Some(0.0.into()),
                ..var(VariableType::Unknown, Some("m"))
            },
        );

        models.insert(
            "test".to_string(),
            Model {
                name: Some("Test Model".to_string()),
                variables,
                equations: vec![Equation {
                    comment: None,
                    lhs: Expr::Variable("d(x)/dt".to_string()),
                    rhs: Expr::Number(1.0),
                }],
                ..Default::default()
            },
        );

        let esm_file = EsmFile {
            esm: "0.1.0".to_string(),
            metadata: Metadata {
                name: Some("test_model".to_string()),
                ..Default::default()
            },
            models: Some(models),
            ..Default::default()
        };

        let result = to_json(&esm_file);
        assert!(result.is_ok());

        let json = result.unwrap();
        assert!(json.contains("\"models\""));
        assert!(json.contains("\"test\""));
        assert!(json.contains("\"variables\""));
        assert!(json.contains("\"equations\""));
    }

    /// A 1.0.0 document that mounts a 1.2.0 leaf carrying a unit-bearing
    /// `const` is written back at 1.2.0, so the emitted bytes reload: the
    /// const-units gate refuses them at 1.0.0 (esm-spec §4.8.5 item 6).
    #[test]
    fn emit_floors_const_units_from_a_mounted_leaf() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/valid/version_gate_older_mounts_newer.esm");
        let loaded = crate::load_path(&fixture).expect("fixture loads");
        assert_eq!(loaded.esm, "1.0.0");
        let json = to_json(&loaded).unwrap();
        assert!(json.contains("\"esm\": \"1.2.0\""), "{json}");
        crate::load_string(&json).expect("the emitted document reloads");
    }

    #[test]
    fn test_save_compact() {
        let esm_file = EsmFile {
            esm: "0.1.0".to_string(),
            metadata: Metadata {
                name: Some("test_model".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };

        let result = to_json_compact(&esm_file);
        assert!(result.is_ok());

        let json = result.unwrap();
        // Compact JSON shouldn't have extra whitespace
        assert!(!json.contains("  "));
        assert!(json.contains("\"esm\":\"0.1.0\""));
    }
}
