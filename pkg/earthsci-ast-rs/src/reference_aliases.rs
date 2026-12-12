//! Parameter names that an inline analytic reference can spell by suffix (§6.6.5).

use std::collections::{HashMap, HashSet};

use crate::types::{TreeOrder, component_tree};
use crate::{CouplingEntry, EsmFile, VariableMapTransform, VariableType};

/// Every PROPER dotted suffix of a possibly dot-qualified name, longest first:
/// `A.sub.g` yields `sub.g` then `g`, and a bare `g` yields nothing. These are
/// the spellings rule 3 admits for the name (esm-spec §6.6.2) — the trailing
/// segment is merely the shortest of them.
///
/// Shared with [`crate::inline_tests`], whose §6.6.5 build-time scope aliases a
/// flattened parameter under this same set: an override key and a `reference`
/// that name one parameter must resolve it the same way (issue #408).
pub(crate) fn dotted_suffixes(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = name;
    std::iter::from_fn(move || {
        let (_, tail) = rest.split_once('.')?;
        rest = tail;
        Some(tail)
    })
}

/// Each globally unambiguous proper suffix and its owning qualified name.
pub(crate) fn unique_parameter_suffixes<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut sources = HashMap::new();
    for name in names {
        for suffix in dotted_suffixes(name) {
            sources
                .entry(suffix)
                .and_modify(|source| *source = None)
                .or_insert(Some(name));
        }
    }
    sources
        .into_iter()
        .filter_map(|(suffix, source)| Some((suffix, source?)))
}

pub(crate) fn declared_parameter_suffixes(file: &EsmFile) -> HashSet<String> {
    let mut parameters = Vec::new();
    for (name, model) in file.models.iter().flatten() {
        for member in component_tree(model, name, "", TreeOrder::Declared) {
            parameters.extend(
                member
                    .component
                    .variables
                    .iter()
                    .filter(|(_, decl)| {
                        decl.var_type == VariableType::Parameter
                            && decl.shape.as_ref().is_none_or(Vec::is_empty)
                    })
                    .map(|(var, _)| format!("{}.{var}", member.path)),
            );
        }
    }
    for (name, system) in file.reaction_systems.iter().flatten() {
        for member in component_tree(system, name, "", TreeOrder::Declared) {
            parameters.extend(
                member
                    .component
                    .parameters
                    .iter()
                    .filter(|(_, decl)| decl.shape.as_ref().is_none_or(Vec::is_empty))
                    .map(|(var, _)| format!("{}.{var}", member.path)),
            );
        }
    }
    // Match the target removals in flatten::apply_variable_map_removals.
    // Other named maps substitute reads but leave the target in the scalar table.
    let replaced: HashSet<&str> = file
        .coupling
        .iter()
        .flatten()
        .filter_map(|entry| match entry {
            CouplingEntry::VariableMap {
                to,
                transform: VariableMapTransform::Expression(_),
                ..
            } => Some(to.as_str()),
            CouplingEntry::VariableMap {
                to,
                transform: VariableMapTransform::Named(name),
                ..
            } if matches!(name.as_str(), "param_to_var" | "conversion_factor") => Some(to.as_str()),
            _ => None,
        })
        .collect();
    unique_parameter_suffixes(
        parameters
            .iter()
            .map(String::as_str)
            .filter(|name| !replaced.contains(name)),
    )
    .map(|(suffix, _)| suffix.to_owned())
    .collect()
}
