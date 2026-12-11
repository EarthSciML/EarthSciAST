//! Per-field inline-test tolerance resolution and diagnostics (esm-spec §6.6.4).

use crate::types::{TreeOrder, component_tree};
use crate::validate::ValidationWarning;
use crate::{EsmFile, ModelTest, Tolerance};

/// The implementation-default relative tolerance (esm-spec §6.6.4).
pub(crate) const DEFAULT_REL_TOL: f64 = 1e-6;

/// Merge each authored bound from the most specific level that declares it.
pub(crate) fn declared_tolerance(
    model: Option<&Tolerance>,
    test: Option<&Tolerance>,
    assertion: Option<&Tolerance>,
) -> Tolerance {
    let levels = [assertion, test, model];
    let first =
        |pick: fn(&Tolerance) -> Option<f64>| levels.iter().copied().flatten().find_map(pick);
    Tolerance {
        rel: first(|t| t.rel),
        abs: first(|t| t.abs),
    }
}

/// Report assertions for which the implementation-default relative bound can
/// loosen an explicitly authored absolute bound (esm-spec §6.6.4).
pub(crate) fn absolute_tolerance_warnings(file: &EsmFile, warnings: &mut Vec<ValidationWarning>) {
    fn check(
        tests: Option<&[ModelTest]>,
        pointer: &str,
        tolerance: Option<&Tolerance>,
        warnings: &mut Vec<ValidationWarning>,
    ) {
        for (ti, test) in tests.iter().copied().flatten().enumerate() {
            for (ai, assertion) in test.assertions.iter().enumerate() {
                let declared = declared_tolerance(
                    tolerance,
                    test.tolerance.as_ref(),
                    assertion.tolerance.as_ref(),
                );
                if assertion.expected != 0.0 && declared.rel.is_none() && declared.abs.is_some() {
                    warnings.push(ValidationWarning {
                        code: crate::diagnostic::codes::TOLERANCE_ABS_NOT_BINDING.to_owned(),
                        path: format!("{pointer}/tests/{ti}/assertions/{ai}/tolerance"),
                        message: format!(
                            "The default relative tolerance ({DEFAULT_REL_TOL:e}) applies alongside \
                             the declared absolute bound. Set `rel: 0` for an absolute-only comparison."
                        ),
                    });
                }
            }
        }
    }

    for (name, model) in file.models.iter().flatten() {
        let pointer = format!("/models/{}", crate::inline_test_checks::pointer_token(name));
        for child in component_tree(model, name, &pointer, TreeOrder::Declared) {
            check(
                child.component.tests.as_deref(),
                &child.pointer,
                child.component.tolerance.as_ref(),
                warnings,
            );
        }
    }
    for (name, system) in file.reaction_systems.iter().flatten() {
        let pointer = format!(
            "/reaction_systems/{}",
            crate::inline_test_checks::pointer_token(name)
        );
        for child in component_tree(system, name, &pointer, TreeOrder::Declared) {
            check(
                child.component.tests.as_deref(),
                &child.pointer,
                child.component.tolerance.as_ref(),
                warnings,
            );
        }
    }
}
