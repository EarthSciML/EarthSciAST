//! Structural validation: equation balance, model references, reactions,
//! events, and inter-model dependency cycles.
//!
//! This module is the equation/structural half of the validation surface.
//! Schema validation, the public `ValidationResult` types, and the top-level
//! orchestrator live in [`crate::validate`]; coupling-entry validation lives
//! in [`crate::coupling`].
//!
//! A parallel LOAD-TIME stack lives in `crate::parse`
//! (`validate_structural_json`): it runs on raw JSON inside `load_string()` with
//! cross-binding-pinned String messages, and some rules deliberately exist in
//! both layers — see the note in parse.rs before changing a shared rule.

use crate::EsmFile;
use crate::binders::{Binders, collect_bare_symbols};
use crate::causal_self_read::{
    AxisDefect, CellAxis, SelfReadDefect, SelfReads, cell_axes, classify_self_reads,
    data_lag_guidance,
};
use crate::json_visit::pointer_token;
use crate::types::{HasSubsystems, TreeOrder, component_tree, subsystem_tree};
use crate::units::{
    ComponentUnitEnv, Unit, UnitEnv, build_unit_env, equation_findings, expression_findings,
    parse_unit,
};
use crate::validate::{StructuralError, StructuralErrorCode, SystemInfo, UnitWarning};
use std::collections::{HashMap, HashSet};

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_model(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
    system_refs: &HashMap<String, SystemInfo>,
    document_units: &HashMap<String, Unit>,
    names: &DocumentReferenceNames,
    scope: crate::validate::ValidationScope,
    errors: &mut Vec<StructuralError>,
    warnings: &mut Vec<UnitWarning>,
) {
    let ctx = ModelCtx::new(
        esm_file,
        model_name,
        model,
        system_refs,
        document_units,
        names,
    );
    // A subsystem's own expressions are read in its own scope (esm-spec §4.6,
    // the Q-150 ruling), so each inline subsystem's references are walked
    // there, and typed by its own declarations (§4.8.6); the whole-model checks
    // below count the model as one.
    let subsystems: Vec<_> = subsystem_tree(
        model,
        model_name,
        &format!("/models/{}", pointer_token(model_name)),
        TreeOrder::Declared,
    );
    let subsystem_checks = |errors: &mut Vec<StructuralError>, warnings: &mut Vec<UnitWarning>| {
        for node in &subsystems {
            let sub = ModelCtx::node(
                esm_file,
                model_name,
                &node.path,
                node.pointer.clone(),
                node.component,
                system_refs,
                document_units,
                names,
            );
            sub.check_initialization_equation_refs(errors);
            sub.check_guess_refs(errors);
            sub.check_equation_refs(errors);
            sub.check_update_expression_refs(errors);
            sub.check_discrete_events(errors);
            sub.check_continuous_events(errors);
            if scope == crate::validate::ValidationScope::Full {
                let unit_env = sub.check_unit_declarations(errors);
                sub.check_units(&unit_env, errors, warnings);
            }
        }
    };
    if scope == crate::validate::ValidationScope::References {
        validate_model_references(&ctx, errors);
        subsystem_checks(errors, warnings);
        return;
    }

    // esm-spec §4.9.1.1. A `variables` key spelled with a globally-scoped name
    // is unreachable — `ModelCtx::new` puts the independent variable and `_var`
    // into scope BY NAME, ahead of the declaration map, so every reader of the
    // name receives the implicit symbol instead of the declared quantity
    // (issue #200).
    check_reserved_declaration_names(
        esm_file,
        model.variables.keys(),
        &format!("/models/{}/variables", pointer_token(model_name)),
        &format!("Model '{model_name}'"),
        "variable",
        errors,
    );
    // A subsystem is a model, so its `variables` map is a declaration map too —
    // and a MOUNTED subsystem is exactly the shape issue #200 was reported in.
    check_reserved_subsystem_names(
        esm_file,
        model,
        &format!("/models/{}", pointer_token(model_name)),
        errors,
    );
    // esm-spec §6.3: inline array data is a shaped variable's value, so on a
    // variable with no `shape` it has nothing to fill, and on a shaped one it
    // must fill the declared shape exactly.
    check_array_defaults(esm_file, model_name, model, errors);

    // esm-spec §6.3.1: what an equation's left-hand side may name — never a
    // parameter, and no index symbol no `faq` binds. Subsystems included.
    errors.extend(lhs_name_errors(esm_file, model_name, model));

    ctx.check_equation_balance(errors);
    check_initialization_over_determination(esm_file, model_name, model, errors);
    let unit_env = ctx.check_unit_declarations(errors);
    ctx.check_initialization_equation_refs(errors);
    ctx.check_guess_refs(errors);
    ctx.check_test_reference_refs(errors);
    ctx.check_equation_refs(errors);
    ctx.check_aggregate_nodes(errors);

    // Bare array-level expressions align their operands by index-set NAME
    // (esm-spec §4.3.4). An operand carrying an index set the result does not
    // have cannot be aligned at all — decidable from the declared shapes alone,
    // so it is decided here rather than being flattened positionally at run
    // time into plausible, zero-padded garbage.
    validate_array_broadcast_shapes(esm_file, model_name, model, errors);
    validate_declared_shape_cover(esm_file, model_name, model, &ctx.operators, errors);

    // An observed defined (transitively) in terms of itself has no evaluation
    // order, and the equations alone decide it — esm-spec §4.9.6. Checked here,
    // beside the other whole-model structural checks, so `esm validate` names
    // the cycle instead of the build naming an innocent bystander (issue #181).
    check_observed_dependency_cycle(
        esm_file,
        model_name,
        model,
        ctx.class(),
        &ctx.operators,
        errors,
    );

    ctx.check_units(&unit_env, errors, warnings);
    ctx.check_update_expression_refs(errors);
    ctx.check_discrete_events(errors);
    ctx.check_continuous_events(errors);
    subsystem_checks(errors, warnings);
}

/// The per-model validation context the `check_*` passes below share: the
/// document, the model under check, and the scope sets every reference check
/// resolves against — derived once in [`ModelCtx::new`].
/// The reference-integrity half of [`validate_model`]
/// ([`crate::validate::ValidationScope::References`]): the same checks, in the
/// same order, less those that report only other codes (declaration names,
/// array defaults, left-hand-side names, equation counts, units, observed
/// cycles, broadcast shapes).
fn validate_model_references(ctx: &ModelCtx<'_>, errors: &mut Vec<StructuralError>) {
    ctx.check_initialization_equation_refs(errors);
    ctx.check_guess_refs(errors);
    ctx.check_test_reference_refs(errors);
    ctx.check_equation_refs(errors);
    ctx.check_aggregate_nodes(errors);
    ctx.check_update_expression_refs(errors);
    ctx.check_discrete_events(errors);
    ctx.check_continuous_events(errors);
}

/// Whether a name is declared, for the event checks, which read both a model's
/// [`DeclaredNames`] and a reaction system's plain set.
trait DeclaredLookup {
    fn declares(&self, name: &str) -> bool;
}

impl<S: std::hash::BuildHasher> DeclaredLookup for HashSet<String, S> {
    fn declares(&self, name: &str) -> bool {
        self.contains(name)
    }
}

/// The names a model's expressions may read: its own variables, borrowed, and
/// the implicitly declared (and, for a coupled model, document-declared) ones.
struct DeclaredNames<'a> {
    vars: HashSet<&'a str, rustc_hash::FxBuildHasher>,
    implicit: &'a HashSet<String>,
    shared: Option<&'a HashSet<String>>,
}

impl DeclaredLookup for DeclaredNames<'_> {
    fn declares(&self, name: &str) -> bool {
        self.vars.contains(name)
            || self.implicit.contains(name)
            || self.shared.is_some_and(|names| names.contains(name))
    }
}

pub(crate) struct DocumentReferenceNames {
    implicit: HashSet<String>,
    shared: HashSet<String>,
    coupled: HashSet<String>,
}

impl DocumentReferenceNames {
    pub(crate) fn new(file: &EsmFile) -> Self {
        let coupled = coupled_system_names(file);
        let shared = if coupled.is_empty() {
            HashSet::new()
        } else {
            document_declared_names(file)
        };
        Self {
            implicit: implicitly_declared_symbols(file),
            shared,
            coupled,
        }
    }
}

struct ModelCtx<'a> {
    esm_file: &'a EsmFile,
    model_name: &'a str,
    model: &'a crate::Model,
    system_refs: &'a HashMap<String, SystemInfo>,
    /// The document's top-level scoped-reference units
    /// ([`crate::units::document_scoped_units`]), built once per validation.
    document_units: &'a HashMap<String, Unit>,
    model_path: String,
    /// The §6.3.1 classification of this model, derived once: which unknowns are
    /// ODE states, which are observed (and by which equation), and which
    /// parameters are Brownian / discrete. Every check below that used to branch
    /// on a declared type reads it.
    /// Computed on first use: the reference checks need it only for a
    /// `distinct` `faq` node.
    class: std::cell::OnceCell<crate::classification::Classification>,
    defined_vars: DeclaredNames<'a>,
    /// Which equations contain a `faq` node, noted by the equation reference
    /// check (which walks every equation first) so the aggregate check walks
    /// only those. `None` until the reference check has run.
    faq_equations: std::cell::RefCell<Option<Vec<bool>>>,
    /// The references this model's equations read relative to the model:
    /// `<sub>.<var>` for each variable of its subsystems at any depth, and the
    /// subsystem keys such a reference starts from (esm-spec §4.6).
    local_scoped: LocalScope,
    is_coupled: bool,
    /// The model's operator registry (esm-spec §9.6.4 rule 5): its references
    /// are read through it, never expanded.
    operators: crate::operator_refs::OperatorRegistry,
    /// The key of the component that carries that registry, this model's
    /// top-level model (`models.A`).
    operator_component: String,
}

impl<'a> ModelCtx<'a> {
    fn new(
        esm_file: &'a EsmFile,
        model_name: &'a str,
        model: &'a crate::Model,
        system_refs: &'a HashMap<String, SystemInfo>,
        document_units: &'a HashMap<String, Unit>,
        names: &'a DocumentReferenceNames,
    ) -> Self {
        Self::node(
            esm_file,
            model_name,
            model_name,
            format!("/models/{}", pointer_token(model_name)),
            model,
            system_refs,
            document_units,
            names,
        )
    }

    /// The model node `path` (`A`, or a subsystem `A.Sub`) of the top-level
    /// model `top`, at the JSON pointer `model_path`: its expressions are read
    /// in its own scope (esm-spec §4.6 "References inside a component"),
    /// through its top-level model's operator registry (§9.6.4 rule 5).
    #[allow(clippy::too_many_arguments)]
    fn node(
        esm_file: &'a EsmFile,
        top: &str,
        model_name: &'a str,
        model_path: String,
        model: &'a crate::Model,
        system_refs: &'a HashMap<String, SystemInfo>,
        document_units: &'a HashMap<String, Unit>,
        names: &'a DocumentReferenceNames,
    ) -> Self {
        let is_coupled = names.coupled.contains(top);
        let defined_vars = DeclaredNames {
            vars: model.variables.keys().map(String::as_str).collect(),
            implicit: &names.implicit,
            shared: is_coupled.then_some(&names.shared),
        };
        let local_scoped = LocalScope::of(model_name, model);
        let operator_component = format!("models.{top}");

        ModelCtx {
            esm_file,
            model_name,
            model,
            system_refs,
            document_units,
            model_path,
            class: std::cell::OnceCell::new(),
            defined_vars,
            faq_equations: std::cell::RefCell::new(None),
            local_scoped,
            is_coupled,
            operators: esm_file.component_operators(&operator_component),
            operator_component,
        }
    }

    /// A reference walk's record, reading this model's references through
    /// its registry.
    fn ref_walk(&self) -> RefWalkSeen<'_> {
        RefWalkSeen {
            operators: Some(&self.operators),
            ..RefWalkSeen::default()
        }
    }

    /// [`message_name`] for a name this model writes.
    fn message_name(&self, name: &str) -> String {
        message_name(self.esm_file, self.model_name, name)
    }

    fn class(&self) -> &crate::classification::Classification {
        self.class
            .get_or_init(|| crate::classification::Classification::of(self.model))
    }

    /// Every reference check routes through this one gate, which keeps the five
    /// call sites across the passes uniform. A coupled model is checked too (F-1) — its
    /// `defined_vars` was widened to the document scope in [`ModelCtx::new`] —
    /// so the gate no longer short-circuits. Unit propagation is a separate
    /// pass: the dimensions of what a model spells must agree regardless of
    /// which system owns a name.
    fn check_refs(
        &self,
        expr: &crate::Expr,
        path: &str,
        idx: usize,
        errs: &mut Vec<StructuralError>,
    ) {
        self.check_refs_seen(expr, path, idx, &HashSet::new(), errs, &mut self.ref_walk());
    }

    /// [`Self::check_refs`] with the names of `binders` also in scope, noting
    /// what the walk met in `seen`.
    fn check_refs_seen(
        &self,
        expr: &crate::Expr,
        path: &str,
        idx: usize,
        binders: &HashSet<String>,
        errs: &mut Vec<StructuralError>,
        seen: &mut RefWalkSeen<'_>,
    ) {
        let is_declared = |name: &str| self.defined_vars.declares(name);
        let declared = NameScope::Set(&is_declared);
        let scope = if binders.is_empty() {
            declared
        } else {
            NameScope::WithSet(&declared, binders)
        };
        seen.valid_shared.clear();
        seen.scope_ids.clear();
        references_in_scope(
            expr,
            &scope,
            self.system_refs,
            &self.local_scoped,
            path,
            idx,
            errs,
            seen,
        );
    }

    /// Check the equation/unknown balance (esm-spec §4.9.4), the validate
    /// layer of the Q-134 ruling: the unknowns this model and its inline
    /// subsystems declare at every depth, against the non-`ic` equations they
    /// hold. A subsystem is counted with its model, never on its own, because
    /// the parent may write the equation for a subsystem's unknown
    /// (`D(Sub.x) ~ …`). A model a coupling entry names, and an operator model
    /// (one whose equations mention `_var`), balance only after composition,
    /// so the flatten checks them ([`crate::flatten`]) and this skips them.
    ///
    /// The check is UNKNOWNS vs EQUATIONS — not "state variables vs
    /// time-derivative equations": every non-`ic` equation is credited
    /// whichever form its LHS takes, a derivative, a bare variable or an
    /// expression (an `ic` equation constrains a state at t₀ and defines
    /// nothing). An arrayed unknown counts as one unknown, and all the
    /// equations writing it as one equation; whether their regions cover it
    /// exactly once is checked at flatten, where the extents are known
    /// ([`crate::region_cover`]).
    fn check_equation_balance(&self, errors: &mut Vec<StructuralError>) {
        if self.is_coupled || is_operator_model(self.model) {
            return;
        }
        let mut unknowns: Vec<String> = Vec::new();
        // The unknowns that declare a shape, and those an equation writes
        // element by element: each is arrayed, and every equation writing it
        // counts as one equation between them (Q-149).
        let mut arrayed: HashSet<String> = HashSet::new();
        // The arrayed-candidate target of each non-`ic` equation, or `None`
        // for one that counts on its own.
        let mut writes: Vec<Option<String>> = Vec::new();
        let mut targets: HashSet<String> = HashSet::new();
        // A target the model spells from the top level (`A.Sub.x` inside
        // `A`) is the relative `Sub.x`, unless `A` is also one of its own
        // subsystem keys, which makes the spelling relative (esm-spec §4.6).
        let own = (!self.local_scoped.heads.contains(self.model_name))
            .then(|| format!("{}.", self.model_name));
        for node in component_tree(self.model, "", "", TreeOrder::Declared) {
            let prefix = |name: &str| {
                if node.path.is_empty() {
                    name.to_string()
                } else {
                    format!("{}.{name}", node.path)
                }
            };
            let relative = |name: &str| match own.as_deref().filter(|_| node.depth == 0) {
                Some(own) => name.strip_prefix(own).unwrap_or(name).to_string(),
                None => prefix(name),
            };
            for (name, v) in &node.component.variables {
                if v.var_type != crate::VariableType::Unknown {
                    continue;
                }
                unknowns.push(prefix(name));
                if v.shape.as_ref().is_some_and(|s| !s.is_empty()) {
                    arrayed.insert(prefix(name));
                }
            }
            for eq in &node.component.equations {
                if crate::initialization::is_initialization_equation(eq) {
                    continue;
                }
                let target = crate::region_cover::lhs_target(&eq.lhs);
                if let Some((name, true)) = target {
                    arrayed.insert(relative(name));
                }
                writes.push(target.map(|(name, _)| relative(name)));
            }
            targets.extend(equation_targets(&node.component.equations).map(|n| relative(&n)));
        }
        let mut grouped: HashSet<&str> = HashSet::new();
        let equations = writes
            .iter()
            .filter(|w| match w {
                Some(name) if arrayed.contains(name) => grouped.insert(name),
                _ => true,
            })
            .count();
        unknowns.sort();
        if equations == unknowns.len() {
            return;
        }
        let mut missing_equations_for: Vec<&String> =
            unknowns.iter().filter(|u| !targets.contains(*u)).collect();
        missing_equations_for.sort();
        let mut details = serde_json::json!({
            "unknowns": unknowns,
            "equations": equations,
        });
        if !missing_equations_for.is_empty() {
            details["missing_equations_for"] = serde_json::json!(missing_equations_for);
        }
        errors.push(StructuralError {
            path: self.model_path.clone(),
            code: StructuralErrorCode::EquationCountMismatch,
            message: format!(
                "Number of equations ({equations}) does not match number of unknowns ({})",
                unknowns.len()
            ),
            details,
        });
    }

    /// Build a unit environment once per model — expression-level dimensional
    /// propagation walks the Expr AST using this map. A variable with NO declared
    /// units is simply absent from the env (dimension unknown, not
    /// dimensionless), so expressions mentioning it are skipped rather than
    /// checked against a fabricated dimension.
    ///
    /// A variable whose declared unit string denotes no real unit is a different
    /// matter: it is a HARD `unit_parse_error` at the variable's own pointer
    /// (esm-spec §4.8.4). Coercing it to dimensionless would fabricate a
    /// dimension, and treating it as merely unknown would let a typo silently
    /// switch off every dimensional check that depends on it.
    fn check_unit_declarations(&self, errors: &mut Vec<StructuralError>) -> ComponentUnitEnv<'a> {
        let (own, unit_parse_failures) = build_unit_env(&self.model.variables);
        let unit_env = ComponentUnitEnv::new(own, self.model, self.document_units).with_operators(
            crate::units::OperatorUnits::of_component(self.esm_file, &self.operator_component),
        );
        for failure in unit_parse_failures {
            errors.push(StructuralError {
                path: format!(
                    "{}/variables/{}",
                    self.model_path,
                    pointer_token(&failure.name)
                ),
                code: StructuralErrorCode::UnitParseError,
                message: format!("Unit string '{}' is not a recognised unit", failure.units),
                details: serde_json::json!({
                    "variable": failure.name,
                    "units": failure.units,
                }),
            });
        }
        unit_env
    }

    /// Reference integrity applies to EVERY expression-bearing block, not just
    /// `equations`. `initialization_equations` (§6.2) are a separate block with a
    /// separate balance — but they are still expressions over the model's
    /// symbols, and nothing checked them, so an undefined name in an initial
    /// condition was a silent FALSE NEGATIVE. (The sidecar fields *within* an
    /// expression — `expr`, `filter`, `key`, `lower`/`upper`, `values`, `axes`,
    /// `bindings` — are covered by the walker itself, which descends via
    /// `ExpressionNode::for_each_child` rather than `args` alone.)
    fn check_initialization_equation_refs(&self, errors: &mut Vec<StructuralError>) {
        for (eq_idx, equation) in self
            .model
            .initialization_equations
            .iter()
            .flatten()
            .enumerate()
        {
            let eq_path = format!("{}/initialization_equations/{eq_idx}", self.model_path);
            // The pointer is the containing expression FIELD (§7.1.2) — `.../<eq>/lhs`
            // or `.../<eq>/rhs` — not the whole equation.
            for (field, expr, mut binders) in sides_with_binders(equation, &self.operators) {
                binders.extend(CONVENTIONAL_COORDINATE_NAMES.map(str::to_string));
                let path = format!("{eq_path}/{field}");
                let seen = &mut self.ref_walk();
                self.check_refs_seen(expr, &path, eq_idx, &binders, errors, seen);
            }
        }
    }

    /// `guesses` (§6.3) — an initial guess for a nonlinear solve is an Expression
    /// over the model's symbols. Stored as raw JSON, so it is parsed here.
    fn check_guess_refs(&self, errors: &mut Vec<StructuralError>) {
        for (var_name, guess) in self.model.guesses.iter().flatten() {
            let Ok(expr) = serde_json::from_value::<crate::Expr>(guess.clone()) else {
                continue; // not an expression (a bare number is fine)
            };
            self.check_refs(
                &expr,
                &format!("{}/guesses/{var_name}", self.model_path),
                0,
                errors,
            );
        }
    }

    /// `tests[].assertions[].reference` (§6.6) — an analytic reference solution is
    /// an Expression over the model's symbols.
    fn check_test_reference_refs(&self, errors: &mut Vec<StructuralError>) {
        let mut reference_names = None;
        for (t_idx, test) in self.model.tests.iter().flatten().enumerate() {
            for (a_idx, assertion) in test.assertions.iter().enumerate() {
                if let Some(expression) = &assertion.expression {
                    self.check_refs(
                        expression,
                        &format!(
                            "{}/tests/{t_idx}/assertions/{a_idx}/expression",
                            self.model_path
                        ),
                        0,
                        errors,
                    );
                }
                // Only the inline analytic-Expression form names symbols; a
                // `{type: "from_file"}` reference points at a snapshot.
                let Some(crate::types::AssertionReference::Expression(reference)) =
                    &assertion.reference
                else {
                    continue;
                };
                let local_scoped =
                    reference_names.get_or_insert_with(|| {
                        let mut scope = self.local_scoped.clone();
                        scope.members.extend(
                            crate::reference_aliases::declared_parameter_suffixes(self.esm_file),
                        );
                        scope
                    });
                let is_declared = |name: &str| self.defined_vars.declares(name);
                references_in_scope(
                    reference,
                    &NameScope::Set(&is_declared),
                    self.system_refs,
                    local_scoped,
                    &format!(
                        "{}/tests/{t_idx}/assertions/{a_idx}/reference",
                        self.model_path
                    ),
                    0,
                    errors,
                    &mut self.ref_walk(),
                );
            }
        }
    }

    /// The unit checks of this component (esm-spec §4.8.4) over the environment
    /// [`Self::check_unit_declarations`] built: its equations, its default
    /// units, its observed definitions and its physical constants.
    fn check_units(
        &self,
        unit_env: &ComponentUnitEnv<'_>,
        errors: &mut Vec<StructuralError>,
        warnings: &mut Vec<UnitWarning>,
    ) {
        self.check_equation_units(unit_env, errors, warnings);
        self.check_default_units_identity(errors);
        self.check_observed_definitions(unit_env, errors, warnings);
        check_physical_constant_units(&self.model_path, self.model, errors);
    }

    /// Validate the dimensional consistency of every equation.
    fn check_equation_units(
        &self,
        unit_env: &ComponentUnitEnv<'_>,
        errors: &mut Vec<StructuralError>,
        warnings: &mut Vec<UnitWarning>,
    ) {
        for (eq_idx, equation) in self.model.equations.iter().enumerate() {
            let eq_path = format!("{}/equations/{eq_idx}", self.model_path);
            for (field, expr) in [("lhs", &equation.lhs), ("rhs", &equation.rhs)] {
                // A declared `const` unit string that does not resolve is a
                // defect at the containing expression field (esm-spec §4.8.5),
                // and so is one in a definition body the field's references
                // reach, where the expansion would put it (each body read
                // once per field, esm-spec §9.6.9).
                let in_bodies = self.operators.reachable([expr]).into_iter().flat_map(|n| {
                    self.operators
                        .get(&n)
                        .and_then(|d| d.body.as_ref())
                        .map(crate::units::unresolvable_const_units)
                        .unwrap_or_default()
                });
                let found: Vec<String> = crate::units::unresolvable_const_units(expr)
                    .into_iter()
                    .chain(in_bodies)
                    .collect();
                for units in found {
                    errors.push(StructuralError {
                        path: format!("{eq_path}/{field}"),
                        code: StructuralErrorCode::UnitParseError,
                        message: format!("Unit string '{units}' is not a recognised unit"),
                        details: serde_json::json!({ "units": units }),
                    });
                }
            }

            // Validate dimensional consistency of the equation via expression-level
            // propagation over the Expr AST. Every finding is reported: a provable
            // mismatch is a hard `unit_inconsistency` error, an undeterminable
            // dimension stays a non-blocking warning. See `record_unit_findings`.
            record_unit_findings(
                equation_findings(equation, unit_env),
                &eq_path,
                &format!("Equation {eq_idx}"),
                errors,
                warnings,
            );
        }
    }

    /// Check that every reference of every equation is declared.
    fn check_equation_refs(&self, errors: &mut Vec<StructuralError>) {
        let mut faq = Vec::with_capacity(self.model.equations.len());
        for (eq_idx, equation) in self.model.equations.iter().enumerate() {
            let eq_path = format!("{}/equations/{eq_idx}", self.model_path);
            faq.push(self.check_one_equation_refs(eq_idx, equation, &eq_path, errors));
        }
        *self.faq_equations.borrow_mut() = Some(faq);
    }

    /// Returns whether the equation contains a `faq` node, or a call whose
    /// definition may hold one.
    fn check_one_equation_refs(
        &self,
        eq_idx: usize,
        equation: &crate::types::Equation,
        eq_path: &str,
        errors: &mut Vec<StructuralError>,
    ) -> bool {
        // Reference integrity attaches to the containing expression FIELD
        // (§7.1.2): an undefined name on the RHS is reported at
        // `.../equations/<i>/rhs`, not at the whole equation. (Dimensional
        // findings stay at the equation level — an inconsistency is a
        // property of the equation, not of one side.)
        let coordinates = crate::initialization::is_initialization_equation(equation);
        let mut seen = self.ref_walk();
        for (field, expr, mut binders) in sides_with_binders(equation, &self.operators) {
            if coordinates {
                binders.extend(CONVENTIONAL_COORDINATE_NAMES.map(str::to_string));
            }
            let path = format!("{eq_path}/{field}");
            self.check_refs_seen(expr, &path, eq_idx, &binders, errors, &mut seen);
        }
        seen.faq
    }

    /// Static `faq`-node constraints (RFC semiring-faq-unified-ir): an
    /// undeclared `from` index set, a value-equality join over an unportable
    /// (float/null) categorical key, and a value-invention `distinct` node that
    /// reads a state variable (relational work on the continuous hot path). Each
    /// is decidable from this one document, so it belongs in `validate()`.
    fn check_aggregate_nodes(&self, errors: &mut Vec<StructuralError>) {
        // The leaves that seed CONTINUOUS in the cadence partition
        // (CONFORMANCE_SPEC.md §5.7.2): ODE states, algebraic unknowns, and
        // Brownian parameters. A `faq` reading any of them classes
        // CONTINUOUS, which guard 2 forbids for relational work. (An OBSERVED
        // unknown's class depends on its defining equation, which only the cadence
        // pass resolves; this static check stays with the leaves it can decide.)
        let state_var_set: std::cell::OnceCell<HashSet<&str>> = std::cell::OnceCell::new();
        let is_state = |name: &str| {
            state_var_set
                .get_or_init(|| {
                    let class = self.class();
                    class
                        .ode_states
                        .iter()
                        .chain(&class.algebraic_unknowns)
                        .chain(&class.brownian_parameters)
                        .map(String::as_str)
                        .collect()
                })
                .contains(name)
        };
        validate_aggregate_constraints(
            self.esm_file,
            &self.operators,
            self.model_name,
            &format!("/models/{}", pointer_token(self.model_name)),
            self.model,
            &is_state,
            self.faq_equations.borrow().as_deref(),
            errors,
        );
    }

    /// A `default_units` that names a unit OTHER than the declared `units` means
    /// the `default` NUMBER is expressed in the wrong unit — `units: "K"` with
    /// `default: 25.0, default_units: "degC"` stores 25 for a variable that
    /// actually reads 298.15 (esm-spec §4.8; `tests/invalid/
    /// units_parameter_default_mismatch.esm`).
    ///
    /// The comparison is on unit IDENTITY, not dimension: `K` and `degC` share a
    /// dimension and (in a purely multiplicative model) a scale, differing only
    /// by an affine OFFSET that `Unit` cannot represent — so a dimensional check
    /// is structurally incapable of catching this, which is why every binding but
    /// Python missed it. Matching Python, any difference is reported.
    fn check_default_units_identity(&self, errors: &mut Vec<StructuralError>) {
        for (var_name, variable) in &self.model.variables {
            let (Some(declared), Some(default_units)) =
                (variable.units.as_deref(), variable.default_units.as_deref())
            else {
                continue;
            };
            if declared.trim() == default_units.trim() {
                continue;
            }
            errors.push(StructuralError {
                path: format!("{}/variables/{}", self.model_path, pointer_token(var_name)),
                code: StructuralErrorCode::UnitInconsistency,
                message: "Parameter default value units do not match declared units".to_string(),
                details: serde_json::json!({
                    "variable": var_name,
                    "declared_units": declared,
                    "default_value": variable.default,
                    "inferred_default_units": default_units,
                }),
            });
        }
    }

    /// An OBSERVED unknown's defining expression is an EQUATION from esm 1.0.0
    /// — there is no `expression` field on a variable, and an observed with
    /// nothing defining it is no longer a malformed declaration but an
    /// UNBALANCED SYSTEM, already reported above as `equation_count_mismatch`
    /// (esm-spec §4.9.4). So the checks that used to run over
    /// `variables[v].expression` now run over that equation's RHS, keyed by the
    /// unknown it defines. Reference integrity on the RHS is covered by the
    /// equations loop above; what is specific here is the DIMENSIONAL check
    /// against the unknown's declared `units`, whose error path is the VARIABLE
    /// (`/models/<M>/variables/<v>`), as pinned by
    /// `tests/invalid/expected_errors.json`.
    fn check_observed_definitions(
        &self,
        unit_env: &ComponentUnitEnv<'_>,
        errors: &mut Vec<StructuralError>,
        warnings: &mut Vec<UnitWarning>,
    ) {
        for (var_name, rhs) in &self.class().observed_definitions {
            let Some(variable) = self.model.variables.get(var_name) else {
                continue;
            };
            let declared = variable.units.as_deref().and_then(|u| parse_unit(u).ok());
            record_unit_findings(
                expression_findings(rhs, declared.as_ref(), unit_env),
                &format!("{}/variables/{}", self.model_path, pointer_token(var_name)),
                &format!("Observed variable \"{var_name}\""),
                errors,
                warnings,
            );
            if let Some(declared) = &declared {
                check_linear_conversion_factor(
                    rhs,
                    declared,
                    self.model,
                    &format!("{}/variables/{}", self.model_path, pointer_token(var_name)),
                    var_name,
                    errors,
                );
            }
        }
    }

    /// The Expressions a VARIABLE still carries are the parameter-update ones
    /// (§5.4): each rule's `when` trigger, its `expression` value form, and a
    /// `from` binding's `unit_conversion`. Reference integrity applies to every
    /// expression-bearing field (§4.9.5), and nothing else walks these.
    fn check_update_expression_refs(&self, errors: &mut Vec<StructuralError>) {
        // Only a variable with an `update` carries an expression here.
        let mut var_names: Vec<&String> = self
            .model
            .variables
            .iter()
            .filter(|(_, v)| v.update.is_some())
            .map(|(n, _)| n)
            .collect();
        var_names.sort();
        for var_name in var_names {
            let variable = &self.model.variables[var_name];
            let base = format!(
                "{}/variables/{}/update",
                self.model_path,
                pointer_token(var_name)
            );
            variable.for_each_expression_at(&mut |expr, site| {
                self.check_refs(expr, &format!("{base}{site}"), 0, errors)
            });
        }
    }

    /// Validate discrete events.
    fn check_discrete_events(&self, errors: &mut Vec<StructuralError>) {
        if let Some(ref discrete_events) = self.model.discrete_events {
            for (event_idx, event) in discrete_events.iter().enumerate() {
                validate_discrete_event(
                    event,
                    event_idx,
                    &self.model_path,
                    &self.defined_vars,
                    &self.model.variables,
                    &|name| self.message_name(name),
                    errors,
                );
            }
        }
    }

    /// Validate continuous events.
    fn check_continuous_events(&self, errors: &mut Vec<StructuralError>) {
        if let Some(ref continuous_events) = self.model.continuous_events {
            for (event_idx, event) in continuous_events.iter().enumerate() {
                validate_continuous_event(
                    event,
                    event_idx,
                    &self.model_path,
                    &self.defined_vars,
                    &self.model.variables,
                    &|name| self.message_name(name),
                    errors,
                );
            }
        }
    }
}

/// A literal-scaled UNIT CONVERSION whose numeric factor is wrong
/// (`tests/invalid/units_conversion_factor_error.esm`).
///
/// The shape is exactly `<literal> * <variable>` where the variable's declared
/// unit has the SAME DIMENSION as the observed variable's but a DIFFERENT SCALE
/// — that is what makes the expression a unit conversion rather than ordinary
/// arithmetic. In that case the literal is not free: it MUST be the conversion
/// factor between the two units. `converted_pressure [Pa] ~ 50000 * p_atm [atm]`
/// is dimensionally impeccable and numerically nonsense — the factor has to be
/// 101325.
///
/// The same-scale case is deliberately SKIPPED, and that is what keeps the check
/// sound: `y [m] ~ 2 * x [m]` is a legitimate coefficient, not a botched
/// conversion, and a naive "the literal must make the scales agree" rule would
/// reject it. No conversion is implied when the units are already identical, so
/// nothing is asserted about the coefficient. (This is the formulation Python
/// arrived at; Go and TS check neither case.)
fn check_linear_conversion_factor(
    expr: &crate::Expr,
    declared: &crate::units::Unit,
    model: &crate::Model,
    path: &str,
    var_name: &str,
    errors: &mut Vec<StructuralError>,
) {
    let crate::Expr::Operator(node) = expr else {
        return;
    };
    if node.op != "*" || node.args.len() != 2 {
        return;
    }

    // Exactly one literal factor and one bare variable reference.
    let (factor, src_name) = match (&node.args[0], &node.args[1]) {
        (crate::Expr::Number(f), crate::Expr::Variable(v)) => (*f, v),
        (crate::Expr::Variable(v), crate::Expr::Number(f)) => (*f, v),
        (crate::Expr::Integer(i), crate::Expr::Variable(v)) => (*i as f64, v),
        (crate::Expr::Variable(v), crate::Expr::Integer(i)) => (*i as f64, v),
        _ => return,
    };

    let Some(src_units) = model
        .variables
        .get(src_name)
        .and_then(|v| v.units.as_deref())
    else {
        return;
    };
    let Ok(src) = parse_unit(src_units) else {
        return;
    };

    // A dimension MISMATCH is a different defect, already reported by
    // `check_expression_dimensions`; do not double-report it here.
    if !src.same_dimensions(declared) {
        return;
    }

    let (src_scale, dst_scale) = (src.scale(), declared.scale());
    if !src_scale.is_finite() || !dst_scale.is_finite() || dst_scale == 0.0 {
        return;
    }
    // Identical scales ⇒ no conversion is implied ⇒ the coefficient is free.
    // Decided exactly (esm-spec §4.8.1): a tolerance here would let the order a
    // binding folded its scale arithmetic in decide whether a coefficient is
    // checked at all.
    if src.exact_scale() == declared.exact_scale() {
        return;
    }

    // The expected factor is formed EXACTLY and rounded once; the tolerance
    // below only absorbs the literal's own decimal spelling.
    let expected = src.exact_scale().divide(declared.exact_scale()).to_f64();
    if (factor - expected).abs() <= 1e-6 * expected.abs() {
        return;
    }

    errors.push(StructuralError {
        path: path.to_string(),
        code: StructuralErrorCode::UnitInconsistency,
        message: "Unit conversion factor is incorrect for specified unit transformation"
            .to_string(),
        details: serde_json::json!({
            "variable": var_name,
            "declared_units": model.variables[var_name].units,
            "source_units": src_units,
            "declared_factor": factor,
            "expected_factor": expected,
        }),
    });
}

/// Every system a coupling entry NAMES — as a `systems` member (including the
/// root of a dotted subsystem path) or as the system half of a `from`/`to`
/// scoped reference.
///
/// A COUPLED system does not own all the names its equations mention. An
/// operator-style model spells its operand as the §6.4 placeholder `_var` (or a
/// bare stand-in name), and a `variable_map` supplies a value the target model
/// never declares; its `equations` may likewise drive a state that lives in the
/// system it is composed with, so its own equation/unknown count need not
/// balance. Reference integrity and equation balance are therefore SKIPPED for
/// these systems — the settled cross-binding contract (Go `coupledSystemNames`,
/// TS `validate/orchestrator.ts` `coupledSystems`). Event consistency still runs
/// with `_var` credited, which is where a genuinely undeclared event target is
/// still caught.
///
/// Rust applied both checks unconditionally, which is why it rejected nine valid
/// coupled documents that Go and TS accept: `equation_count_mismatch` on models
/// whose equations live in their partner, and `undefined_variable` on the very
/// operands coupling supplies.
pub(crate) fn coupled_system_names(esm_file: &EsmFile) -> HashSet<String> {
    let mut coupled = HashSet::new();
    let mut add = |name: &str| {
        if name.is_empty() {
            return;
        }
        coupled.insert(name.to_string());
        // A dotted endpoint ("Atmosphere.Chemistry.O3") couples the ROOT system
        // too — that is the model whose checks must relax.
        if let Some((root, _)) = name.split_once('.') {
            coupled.insert(root.to_string());
        }
    };

    for entry in esm_file.coupling.iter().flatten() {
        match entry {
            crate::CouplingEntry::OperatorCompose { systems, .. }
            | crate::CouplingEntry::Couple { systems, .. } => {
                for s in systems {
                    add(s);
                }
            }
            crate::CouplingEntry::VariableMap { from, to, .. } => {
                add(from);
                add(to);
            }
            // `operator_apply`, `callback` and `event` do not name a pair of
            // systems whose equations merge, so they do not relax anything.
            _ => {}
        }
    }
    coupled
}

/// Check that every parameter `update` whose kind is `data` names a declared
/// `data_sources` entry (esm-spec §8.5; diagnostic `data_source_undefined`).
///
/// From esm 1.0.0 this is the ONLY way a document can name a data source, so it
/// is the only place the name can be wrong. It is schema-valid by construction
/// (any string), which is precisely why the check has to live here.
pub(crate) fn validate_data_source_references(
    esm_file: &EsmFile,
    errors: &mut Vec<StructuralError>,
) {
    let declared: Vec<String> = {
        let mut names: Vec<String> = esm_file
            .data_sources
            .iter()
            .flatten()
            .map(|(k, _)| k.clone())
            .collect();
        names.sort();
        names
    };

    for (model_name, model) in esm_file.models.iter().flatten() {
        // Only a variable with an `update` names a source.
        let mut var_names: Vec<&String> = model
            .variables
            .iter()
            .filter(|(_, v)| v.update.is_some())
            .map(|(n, _)| n)
            .collect();
        var_names.sort();
        for var_name in var_names {
            let var = &model.variables[var_name];
            for source in var.update_sources() {
                if declared.iter().any(|d| d == source) {
                    continue;
                }
                errors.push(StructuralError {
                    path: format!("/models/{}/variables/{}/update", pointer_token(model_name), pointer_token(var_name)),
                    code: StructuralErrorCode::DataSourceUndefined,
                    message: format!(
                        "Parameter update names data source '{source}', which the document does not declare"
                    ),
                    details: serde_json::json!({
                        "variable": var_name,
                        "source": source,
                        "available_sources": declared,
                    }),
                });
            }
        }
    }
}

/// Does the document still hold a `{ref}` mount: a subsystem, at any depth of
/// a model or reaction system, that is still a `{"ref": …}` edge? Mounting one
/// merges its file's `index_sets` into the document's (esm-spec §4.7), so an
/// index set the document does not declare may still arrive.
pub(crate) fn has_unmounted_refs(esm_file: &EsmFile) -> bool {
    fn any_ref<C: HasSubsystems>(root: &C) -> bool {
        component_tree(root, "", "", TreeOrder::Declared)
            .iter()
            .flat_map(|node| node.component.subsystems().into_iter().flatten())
            .any(|(_, sub)| sub.as_reference().is_some())
    }
    let in_models = esm_file.models.iter().flatten().any(|(_, m)| any_ref(m));
    let in_reaction_systems = esm_file
        .reaction_systems
        .iter()
        .flatten()
        .any(|(_, r)| any_ref(r));
    in_models || in_reaction_systems
}

/// Is index set `name` a RECORD AXIS: an `interval` carrying `"records": true`
/// (esm-spec §8.5.1)? `None` when that is not decidable yet: the document does
/// not declare `name` while `unmounted_refs` (a `{ref}` still to be mounted
/// could declare it). An index set nothing can declare any more is not one.
pub(crate) fn record_axis_state(
    esm_file: &EsmFile,
    name: &str,
    unmounted_refs: bool,
) -> Option<bool> {
    match esm_file.index_sets.as_ref().and_then(|s| s.get(name)) {
        Some(set) => Some(set.kind == "interval" && set.records == Some(true)),
        None if unmounted_refs => None,
        None => Some(false),
    }
}

pub(crate) struct RecordTargetDeclaration {
    pub(crate) shape: Option<Vec<String>>,
    pub(crate) is_parameter: bool,
}

/// Find the declaration named by a scoped record target, if it is reachable.
fn declared_record_target(esm_file: &EsmFile, scoped: &str) -> Option<RecordTargetDeclaration> {
    let mut parts: Vec<&str> = scoped.split('.').collect();
    let var = parts.pop()?;
    let (first, rest) = parts.split_first()?;
    if let Some(model) = esm_file.models.as_ref().and_then(|m| m.get(*first)) {
        let model = model.inline_subsystem_at(rest)?;
        let variable = model.variables.get(var)?;
        return Some(RecordTargetDeclaration {
            shape: variable.shape.clone(),
            is_parameter: variable.var_type == crate::VariableType::Parameter,
        });
    }
    let rs = esm_file
        .reaction_systems
        .as_ref()?
        .get(*first)?
        .inline_subsystem_at(rest)?;
    if let Some(p) = rs.parameters.get(var) {
        return Some(RecordTargetDeclaration {
            shape: p.shape.clone(),
            is_parameter: true,
        });
    }
    let species = rs.species.get(var)?;
    Some(RecordTargetDeclaration {
        shape: None,
        is_parameter: species.constant == Some(true),
    })
}

/// One parameter carrying an `update`, as [`for_each_updated_variable`] hands
/// it out.
struct UpdatedVariable<'a> {
    /// The dotted `Component[.Sub…].name`.
    scoped: &'a str,
    /// The JSON pointer of the variable's (or reaction-system parameter's)
    /// declaration.
    pointer: &'a str,
    name: &'a str,
    /// Its declared `shape`, `None` when it declares none.
    shape: Option<&'a [String]>,
    update: &'a crate::ParameterUpdateSpec,
}

/// Calls `f` for every variable carrying an `update`: each model's
/// `variables` and each reaction system's `parameters`, in every top-level
/// component and every subsystem at any depth, in sorted name order within
/// each component.
fn for_each_updated_variable(esm_file: &EsmFile, f: &mut impl FnMut(UpdatedVariable<'_>)) {
    fn sorted_updated<'v, V>(
        vars: impl Iterator<Item = (&'v String, &'v V)>,
        update: impl Fn(&V) -> Option<&crate::ParameterUpdateSpec>,
    ) -> Vec<(&'v String, &'v V)> {
        let mut out: Vec<_> = vars.filter(|(_, v)| update(v).is_some()).collect();
        out.sort_by(|a, b| a.0.cmp(b.0));
        out
    }
    for (model_name, model) in esm_file.models.iter().flatten() {
        let root = format!("/models/{}", pointer_token(model_name));
        for node in component_tree(model, model_name, &root, TreeOrder::Declared) {
            let vars = node.component.variables.iter();
            for (name, var) in sorted_updated(vars, |v| v.update.as_ref()) {
                let Some(update) = var.update.as_ref() else {
                    continue;
                };
                f(UpdatedVariable {
                    scoped: &format!("{}.{name}", node.path),
                    pointer: &format!("{}/variables/{}", node.pointer, pointer_token(name)),
                    name,
                    shape: var.shape.as_deref(),
                    update,
                });
            }
        }
    }
    for (rs_name, rs) in esm_file.reaction_systems.iter().flatten() {
        let root = format!("/reaction_systems/{}", pointer_token(rs_name));
        for node in component_tree(rs, rs_name, &root, TreeOrder::Declared) {
            let params = node.component.parameters.iter();
            for (name, param) in sorted_updated(params, |p| p.update.as_ref()) {
                let Some(update) = param.update.as_ref() else {
                    continue;
                };
                f(UpdatedVariable {
                    scoped: &format!("{}.{name}", node.path),
                    pointer: &format!("{}/parameters/{}", node.pointer, pointer_token(name)),
                    name,
                    shape: param.shape.as_deref(),
                    update,
                });
            }
        }
    }
}

/// The JSON pointer of rule `i` of the `update` of the variable declared at
/// `var_pointer`: `/update` for the single-rule form, `/update/<i>` for the
/// array form (esm-spec §8.5.1).
fn update_rule_pointer(var_pointer: &str, is_array: bool, i: usize) -> String {
    if is_array {
        format!("{var_pointer}/update/{i}")
    } else {
        format!("{var_pointer}/update")
    }
}

pub(crate) struct RecordTarget<'a> {
    name: &'a str,
    forwards: bool,
    declaration: Option<RecordTargetDeclaration>,
}

impl<'a> RecordTarget<'a> {
    pub(crate) fn new(
        name: &'a str,
        transform: &str,
        declared_target: impl FnOnce(&str) -> Option<RecordTargetDeclaration>,
    ) -> Option<Self> {
        let forwards = match transform {
            "param_to_var" => true,
            "conversion_factor" => false,
            _ => return None,
        };
        let declaration = declared_target(name);
        // Flatten takes the conversion target's shape only for shaped
        // parameters. Retain unresolved targets for deferred record counts.
        if !forwards
            && declaration.as_ref().is_some_and(|target| {
                !target.is_parameter || target.shape.as_ref().is_none_or(Vec::is_empty)
            })
        {
            return None;
        }
        Some(Self {
            name,
            forwards,
            declaration,
        })
    }
}

pub(crate) type RecordTargets<'a> = HashMap<&'a str, Vec<RecordTarget<'a>>>;

/// Shape-promoting variable maps, keyed by source in coupling order. Build
/// this once so record inference can look up a source without a coupling scan.
fn record_targets(file: &EsmFile) -> RecordTargets<'_> {
    let mut out = RecordTargets::new();
    for entry in file.coupling.iter().flatten() {
        if let crate::CouplingEntry::VariableMap {
            from,
            to,
            transform: crate::VariableMapTransform::Named(transform),
            ..
        } = entry
            && let Some(target) =
                RecordTarget::new(to, transform, |name| declared_record_target(file, name))
        {
            out.entry(from.as_str()).or_default().push(target);
        }
    }
    out
}

/// The record shapes of a data-fed parameter (esm-spec §8.5.1) that a
/// document shows, gathered by [`record_shapes`].
pub(crate) struct RecordShapes {
    /// Every record shape that could be decided: the declared `shape` when
    /// the parameter declares one (`[]` included), else the declared `shape`
    /// of each `param_to_var` target whose declaration resolves, following
    /// through parameters with no nonempty shape to other `param_to_var`
    /// targets or to a terminal `conversion_factor` target.
    pub(crate) shapes: Vec<Vec<String>>,
    /// The parameter declares no `shape` and is the `from` of no
    /// `param_to_var` entry of the coupling: its record shape is empty.
    pub(crate) unmapped: bool,
}

/// The record shapes of the parameter scoped `me`, declaring `own_shape`,
/// against the shape-promoting edges `targets` (esm-spec §8.5.1 "The record
/// shape"). The one statement of which shapes are a parameter's record
/// shapes; validation passes the loaded coupling's edges, `flatten` those of
/// the coupling expanded past every `coupling_import`. A target whose
/// declaration does not resolve is left out, never read as empty.
fn record_shapes(
    targets: &RecordTargets<'_>,
    me: &str,
    own_shape: Option<&[String]>,
) -> RecordShapes {
    if let Some(own_shape) = own_shape {
        return RecordShapes {
            shapes: vec![own_shape.to_vec()],
            unmapped: false,
        };
    }
    let shapes = mapped_record_shapes(targets, me);
    RecordShapes {
        unmapped: shapes.is_none(),
        shapes: shapes.unwrap_or_default(),
    }
}

/// Start with `param_to_var` (esm-spec §8.5.1), following parameter targets
/// with no nonempty shape. After such a hop, a `conversion_factor` target
/// can contribute its shape because flatten promotes the surviving source,
/// but the conversion cannot forward the untranslated source. `None` means
/// the source has no `param_to_var` edge.
pub(crate) fn mapped_record_shapes(
    targets: &RecordTargets<'_>,
    source: &str,
) -> Option<Vec<Vec<String>>> {
    let mapped = targets.get(source)?;
    let mut pending: Vec<_> = mapped.iter().rev().filter(|t| t.forwards).collect();
    if pending.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut shapes = Vec::new();
    while let Some(target) = pending.pop() {
        if !seen.insert((target.name, target.forwards)) {
            continue;
        }
        let Some(declaration) = &target.declaration else {
            continue;
        };
        if target.forwards
            && declaration.is_parameter
            && declaration.shape.as_ref().is_none_or(Vec::is_empty)
            && let Some(next) = targets.get(target.name)
        {
            // Only parameter targets can pass a shape through the alias being
            // removed. Keep the existing shape rules for direct targets.
            let previous_len = pending.len();
            pending.extend(next.iter().rev().filter(|edge| {
                edge.declaration
                    .as_ref()
                    .is_none_or(|target| target.is_parameter)
            }));
            if pending.len() > previous_len {
                continue;
            }
        }
        shapes.push(declaration.shape.clone().unwrap_or_default());
    }
    Some(shapes)
}

/// esm-spec §8.5.1 over a parameter's record shapes, given what a record axis
/// is (`None`: not decidable yet, an index set an unmounted `{ref}` could
/// still declare). `Err(shape)` names a shape that breaks rule 2
/// (`record_axis_misplaced`): a known record axis anywhere but first, or
/// decidable shapes that disagree about beginning with one. Otherwise
/// `Ok(Some(2))` when the decidable shapes begin with a record axis,
/// `Ok(Some(1))` when they do not (or there are no shapes at all: an empty
/// record shape), and `Ok(None)` when no shape's first entry is decidable.
/// Shared by validation, `flatten` (`loader_fields`) and the raw-document
/// EarthSciIO caller.
pub(crate) fn records_from_shapes(
    shapes: &[Vec<String>],
    is_record_axis: impl Fn(&str) -> Option<bool>,
) -> Result<Option<u8>, Vec<String>> {
    if let Some(bad) = shapes
        .iter()
        .find(|s| s.iter().skip(1).any(|d| is_record_axis(d) == Some(true)))
    {
        return Err(bad.clone());
    }
    if shapes.is_empty() {
        return Ok(Some(1));
    }
    let begins = |s: &Vec<String>| match s.first() {
        None => Some(false),
        Some(d) => is_record_axis(d),
    };
    let mut decided = shapes.iter().filter_map(|s| begins(s).map(|b| (s, b)));
    let Some((_, first)) = decided.next() else {
        return Ok(None);
    };
    if let Some((bad, _)) = decided.find(|(_, b)| *b != first) {
        return Err(bad.clone());
    }
    Ok(Some(if first { 2 } else { 1 }))
}

/// Is a source with this `temporal` block time-varying: does the block anchor
/// at a non-empty `start` (esm-spec §8.5.1 rule 3)? Without one the source is
/// time-invariant and has no successor record.
fn source_has_temporal_start(temporal: &crate::types::DataSourceTemporal) -> bool {
    temporal.start.as_deref().is_some_and(|s| !s.is_empty())
}

/// One esm-spec §8.5.1 finding on a parameter's `update` rule.
struct RecordFinding {
    code: &'static str,
    message: String,
    details: serde_json::Value,
}

impl RecordFinding {
    fn structural_code(&self) -> StructuralErrorCode {
        match self.code {
            crate::diagnostic::codes::RECORD_AXIS_MISPLACED => {
                StructuralErrorCode::RecordAxisMisplaced
            }
            crate::diagnostic::codes::RECORD_AXIS_TIME_INVARIANT_SOURCE => {
                StructuralErrorCode::RecordAxisTimeInvariantSource
            }
            _ => StructuralErrorCode::RecordsPerSampleInvalid,
        }
    }
}

/// What one pass over a document's record shapes knows: the shape-promoting
/// edges (built once), whether an empty record shape may still be filled by
/// a `coupling_import` (`defer_empty`), and whether an undeclared index set
/// may still be declared by an unmounted `{ref}`.
struct RecordPass<'a> {
    esm_file: &'a EsmFile,
    targets: RecordTargets<'a>,
    defer_empty: bool,
    unmounted_refs: bool,
}

impl<'a> RecordPass<'a> {
    fn new(esm_file: &'a EsmFile, defer_empty: bool) -> Self {
        Self {
            esm_file,
            targets: record_targets(esm_file),
            defer_empty,
            unmounted_refs: has_unmounted_refs(esm_file),
        }
    }

    /// The record count of the parameter scoped `me`, declaring `own_shape`:
    /// `Err(shape)` on a rule-2 break, `Ok(None)` when not decidable here.
    fn count(
        &self,
        me: &str,
        own_shape: Option<&[String]>,
    ) -> (RecordShapes, Result<Option<u8>, Vec<String>>) {
        let found = record_shapes(&self.targets, me, own_shape);
        let n = records_from_shapes(&found.shapes, |d| {
            record_axis_state(self.esm_file, d, self.unmounted_refs)
        });
        (found, n)
    }
}

/// Rules 2 and 3 of esm-spec §8.5.1 and the agreement of a written
/// (deprecated) `records_per_sample` with the record shape, for ONE `data`
/// rule of `parameter` reading `source`, given its record shapes
/// and their count from [`RecordPass::count`]. A record shape that cannot be
/// decided is skipped; an empty record shape is judged against a written
/// value only when nothing could still bring a target (`defer_empty` off, or
/// the parameter not unmapped). Rule 2 first; rule 3 only when the shape
/// gives two records; the agreement independently.
fn check_data_rule(
    pass: &RecordPass<'_>,
    found: &RecordShapes,
    counted: &Result<Option<u8>, Vec<String>>,
    parameter: &UpdatedVariable<'_>,
    source_name: &str,
    source: &crate::DataSource,
    binding: &crate::types::DataSourceBinding,
) -> Vec<RecordFinding> {
    use crate::diagnostic::codes;
    let (scoped, name) = (parameter.scoped, parameter.name);
    let records = match counted {
        Ok(Some(n)) => *n,
        Ok(None) => return Vec::new(),
        Err(shape) => {
            return vec![RecordFinding {
                code: codes::RECORD_AXIS_MISPLACED,
                message: format!(
                    "Parameter '{scoped}' is fed by data source '{source_name}' and its \
                     record shape {shape:?} names a record axis anywhere but first, or its \
                     record shapes disagree about beginning with one (esm-spec §8.5.1)"
                ),
                details: serde_json::json!({"variable": name, "shape": shape}),
            }];
        }
    };
    let mut out = Vec::new();
    if records == 2
        && !source
            .temporal
            .as_ref()
            .is_some_and(source_has_temporal_start)
    {
        let why = if source.temporal.is_none() {
            "declares no temporal block"
        } else {
            "declares no temporal start"
        };
        out.push(RecordFinding {
            code: codes::RECORD_AXIS_TIME_INVARIANT_SOURCE,
            message: format!(
                "Parameter '{scoped}' has a record shape beginning with a record axis, so it \
                 receives two records per sample from data source '{source_name}', which \
                 {why}, so it is time-invariant and has no successor record"
            ),
            details: serde_json::json!({"variable": name, "source": source_name}),
        });
    }
    let decided = !found.shapes.is_empty() || (found.unmapped && !pass.defer_empty);
    if let Some(written) = binding.written_records_per_sample(Some(source))
        && written != records
        && decided
    {
        out.push(RecordFinding {
            code: codes::RECORDS_PER_SAMPLE_INVALID,
            message: format!(
                "Parameter '{scoped}' writes the deprecated records_per_sample {written}, \
                 but its record shape {:?} gives it {records} record(s) per sample: two \
                 exactly when the record shape begins with an interval index set carrying \
                 \"records\": true (esm-spec §8.5.1)",
                found.shapes.first().cloned().unwrap_or_default()
            ),
            details: serde_json::json!({
                "variable": name,
                "written": written,
                "records": records,
            }),
        });
    }
    out
}

/// Walks every rule of a parameter `update`, at any depth, of a model or a
/// reaction system: calls `f(pointer, finding)` for each esm-spec §8.5.1
/// finding, and returns the number of records each data-fed parameter whose
/// rules raised none receives, keyed by its scoped name. The findings are
/// [`check_data_rule`] on each `data` rule whose source is declared (an
/// undeclared one is `data_source_undefined`'s) and, with `report_non_data`,
/// the deprecated `from.records_per_sample` on a non-`data` rule, which only
/// validation reports (esm-spec §8.5.1; `flatten` never does).
fn for_each_record_finding(
    pass: &RecordPass<'_>,
    report_non_data: bool,
    f: &mut impl FnMut(String, RecordFinding),
) -> HashMap<String, u8> {
    let esm_file = pass.esm_file;
    let mut counts = HashMap::new();
    for_each_updated_variable(esm_file, &mut |v| {
        let is_array = matches!(v.update, crate::ParameterUpdateSpec::Several(_));
        let mut counted = None;
        let mut clean = true;
        for (i, rule) in v.update.rules().iter().enumerate() {
            let Some(binding) = rule.value().and_then(|u| u.from.as_ref()) else {
                continue;
            };
            let at = update_rule_pointer(v.pointer, is_array, i);
            let Some(source_name) = rule.data_source() else {
                if report_non_data && binding.records_per_sample.is_some() {
                    f(
                        at,
                        RecordFinding {
                            code: crate::diagnostic::codes::RECORDS_PER_SAMPLE_INVALID,
                            message: format!(
                                "Parameter '{}' sets from.records_per_sample on a \
                                 '{}' rule; only a 'data' rule names a source to read \
                                 records from",
                                v.scoped,
                                rule.kind()
                            ),
                            details: serde_json::json!({
                                "variable": v.name,
                                "kind": rule.kind(),
                            }),
                        },
                    );
                }
                continue;
            };
            let Some(source) = esm_file
                .data_sources
                .as_ref()
                .and_then(|d| d.get(source_name))
            else {
                continue;
            };
            let (found, n) = counted.get_or_insert_with(|| pass.count(v.scoped, v.shape));
            for finding in check_data_rule(pass, found, n, &v, source_name, source, binding) {
                clean = false;
                f(at.clone(), finding);
            }
        }
        if clean && let Some((_, Ok(n))) = counted {
            counts.insert(v.scoped.to_string(), n.unwrap_or(1));
        }
    });
    counts
}

/// Record axes (esm-spec §8.5.1), at structural validation:
/// `record_axis_invalid` on an index set carrying `"records": true` whose
/// (folded) `size` is not 2; and, for every parameter `update` rule of a model
/// or reaction system, `record_axis_misplaced`,
/// `record_axis_time_invariant_source` and `records_per_sample_invalid`
/// against the record shapes the loaded document shows. A `param_to_var`
/// target that does not resolve is skipped, and so is a record shape whose
/// first entry is an index set an unmounted `{ref}` could still declare; an
/// empty record shape is judged only when the parameter is the `from` of no
/// inline `param_to_var` entry and the coupling holds no `coupling_import`.
/// What this cannot decide [`check_record_axes_at_flatten`] checks.
pub(crate) fn validate_record_axes(esm_file: &EsmFile, errors: &mut Vec<StructuralError>) {
    for (name, set) in esm_file.index_sets.iter().flatten() {
        if set.kind != "interval" || set.records != Some(true) {
            continue;
        }
        // A size still symbolic (or absent) is not judged here.
        if let Some(size) = set.size
            && size != 2
        {
            errors.push(StructuralError {
                path: format!("/index_sets/{}", pointer_token(name)),
                code: StructuralErrorCode::RecordAxisInvalid,
                message: format!(
                    "Index set '{name}' is a record axis (\"records\": true), so its size \
                     must be 2, the record at or before the query time and the next; it is \
                     {size}"
                ),
                details: serde_json::json!({"index_set": name, "size": size}),
            });
        }
    }
    let defer_empty = esm_file
        .coupling
        .iter()
        .flatten()
        .any(|e| matches!(e, crate::CouplingEntry::CouplingImport { .. }));
    let pass = RecordPass::new(esm_file, defer_empty);
    for_each_record_finding(&pass, true, &mut |path, finding| {
        errors.push(StructuralError {
            path,
            code: finding.structural_code(),
            message: finding.message,
            details: finding.details,
        });
    });
}

/// Rules 2 and 3 of esm-spec §8.5.1 and the agreement of a written
/// `records_per_sample`, at flatten, against the `param_to_var` edges of
/// `esm_file`'s coupling, which flatten has already expanded past every
/// `coupling_import` and whose refs are mounted. An empty record shape is
/// judged here. Returns the first finding, its code carried and its message
/// led by the rule's JSON pointer; otherwise the number of records each
/// data-fed parameter receives, keyed by its scoped name, which `flatten`
/// reports in `loader_fields`. `record_axis_invalid` and the deprecated field
/// on a non-`data` rule are validation's, which sees them in full.
pub(crate) fn check_record_axes_at_flatten(
    esm_file: &EsmFile,
) -> Result<HashMap<String, u8>, crate::diagnostic::DiagnosticError> {
    let mut first_error = None;
    let pass = RecordPass::new(esm_file, false);
    let counts = for_each_record_finding(&pass, false, &mut |at, finding| {
        if first_error.is_none() {
            first_error = Some(crate::diagnostic::err(
                finding.code,
                format!("{at}: {}", finding.message),
            ));
        }
    });
    first_error.map_or(Ok(counts), Err)
}

/// The JSON pointers at which the deprecated `records_per_sample` is written
/// in `file` (esm-spec §8.5.1), sorted by plain byte order:
/// `/data_sources/<S>/temporal/records_per_sample`,
/// `/models/<M>[/subsystems/<S>…]/variables/<v>/update[/<i>]/from/records_per_sample`
/// and
/// `/reaction_systems/<R>[/subsystems/<S>…]/parameters/<p>/update[/<i>]/from/records_per_sample`
/// (`/<i>` only for an array-form `update`). Loading a document for which
/// this is non-empty warns once, `deprecated_records_per_sample`.
pub fn deprecated_records_per_sample_sites(file: &EsmFile) -> Vec<String> {
    /// The written sites among the rules of one `update`.
    fn update_sites(spec: &crate::ParameterUpdateSpec, var_pointer: &str, out: &mut Vec<String>) {
        let is_array = matches!(spec, crate::ParameterUpdateSpec::Several(_));
        for (i, rule) in spec.rules().iter().enumerate() {
            if rule
                .value()
                .and_then(|v| v.from.as_ref())
                .is_some_and(|b| b.records_per_sample.is_some())
            {
                out.push(format!(
                    "{}/from/records_per_sample",
                    update_rule_pointer(var_pointer, is_array, i)
                ));
            }
        }
    }

    let mut out = Vec::new();
    for (name, source) in file.data_sources.iter().flatten() {
        if source
            .temporal
            .as_ref()
            .is_some_and(|t| t.records_per_sample.is_some())
        {
            out.push(format!(
                "/data_sources/{}/temporal/records_per_sample",
                pointer_token(name)
            ));
        }
    }
    for (model_name, model) in file.models.iter().flatten() {
        let root = format!("/models/{}", pointer_token(model_name));
        for node in component_tree(model, "", &root, TreeOrder::Declared) {
            for (name, var) in &node.component.variables {
                if let Some(spec) = &var.update {
                    update_sites(
                        spec,
                        &format!("{}/variables/{}", node.pointer, pointer_token(name)),
                        &mut out,
                    );
                }
            }
        }
    }
    for (rs_name, rs) in file.reaction_systems.iter().flatten() {
        let root = format!("/reaction_systems/{}", pointer_token(rs_name));
        for node in component_tree(rs, "", &root, TreeOrder::Declared) {
            for (name, param) in &node.component.parameters {
                if let Some(spec) = &param.update {
                    update_sites(
                        spec,
                        &format!("{}/parameters/{}", node.pointer, pointer_token(name)),
                        &mut out,
                    );
                }
            }
        }
    }
    out.sort();
    out
}

/// The `deprecated_records_per_sample` load warning for `file`, or `None`
/// when it writes the deprecated field nowhere.
pub(crate) fn deprecated_records_per_sample_warning(file: &EsmFile) -> Option<String> {
    let sites = deprecated_records_per_sample_sites(file);
    (!sites.is_empty()).then(|| {
        format!(
            "deprecated_records_per_sample: `records_per_sample` is deprecated and is removed \
             at esm 3.0.0; the number of records a data-fed parameter receives is said by its \
             record shape, two when its first axis is an interval index set with \
             \"records\": true (esm-spec §8.5.1). Written at: {}.",
            sites.join(", ")
        )
    })
}

/// Every name DECLARED anywhere in the document: each model's `variables` and
/// each reaction system's `species` and `parameters`.
///
/// A data SOURCE contributes nothing from esm 1.0.0 — it exposes no variables
/// and is not a component (RFC unified-variable-model D2); the name belongs to
/// the parameter that consumes it, which the models loop already counts.
///
/// Does NOT include the implicit symbols (`t`, coordinates, index sets, `_var`,
/// callback-injected names) — combine with `implicitly_declared_symbols` for
/// the full document scope. Mirrors Julia `_document_declared_names`, TS
/// `documentDeclaredNames`, Go `documentWideScope`.
fn document_declared_names(esm_file: &EsmFile) -> HashSet<String> {
    let mut names = HashSet::new();
    for model in esm_file.models.iter().flatten().map(|(_, m)| m) {
        names.extend(model.variables.keys().cloned());
    }
    for rs in esm_file.reaction_systems.iter().flatten().map(|(_, r)| r) {
        names.extend(rs.species.keys().cloned());
        names.extend(rs.parameters.keys().cloned());
    }
    // A data source declares NO names from esm 1.0.0 (RFC
    // unified-variable-model D2): it exposes no variables and is not a
    // component, so it contributes nothing to the document scope. The
    // consuming parameter carries the name, and it is already counted above.
    names
}

/// The spatial coordinate names either side of an initialization
/// equation may read without declaring them (Julia `_CONVENTIONAL_COORDINATE_NAMES`,
/// Go `conventionalCoordinateNames`).
pub(crate) const CONVENTIONAL_COORDINATE_NAMES: [&str; 6] = ["x", "y", "z", "lon", "lat", "lev"];

/// The symbols that are in scope in every model's expressions WITHOUT appearing
/// in its `variables` map (esm-spec §4.9.1). None of these is an
/// `undefined_variable`, and each rule here exists because rejecting one of them
/// rejected a conforming file in the shared corpus.
///
/// 1. **The independent variable** — `domain.independent_variable`, default
///    `"t"`. Every time-dependent model may write `t`; an analytic forcing
///    `A*sin(omega*t)` is the ordinary spelling. (Rust used to hardcode the
///    literal `"t"` at one reference site, so a document that RENAMED its
///    independent variable had every mention of it flagged, while `t` was
///    accepted even in models that never declared a domain.)
///
/// 2. **Spatial coordinate names** — §11.4. A checker resolves as a coordinate
///    any free symbol that is (i) a key of `index_sets`, (ii) the `dim` field of
///    ANY node that carries one (resolved STRUCTURALLY, by field — no op name
///    carries a privileged status, so this is not keyed on an op-name list).
///    Conventional names read by initialization equations are scoped locally.
///
/// 3. **`_var`** — §6.4, the operator-model placeholder, legal wherever a state
///    variable is legal (equation LHS/RHS, a continuous event's
///    `affects`/`affect_neg`). The 0.x `functional_affect`'s `read_vars` was a
///    fourth such site; esm 1.0.0 removed the construct.
pub(crate) fn implicitly_declared_symbols(esm_file: &EsmFile) -> HashSet<String> {
    let mut symbols = HashSet::new();

    // (1) The independent variable, defaulting to `t`.
    symbols.insert(independent_variable(esm_file));

    // (3) The operator placeholder.
    symbols.insert("_var".to_string());

    // (2) The coordinates the whole document reads. Conventional coordinates
    // read by initialization equations are scoped to those equations.
    symbols.extend(document_coordinate_names(esm_file));

    // A `callback` coupling DECLARES the variables it injects into its target
    // system, in `config.callback_variables[].name` — they are ordinary
    // declarations that simply live outside the model's own `variables` map
    // (esm-spec §4.9.5 / CONFORMANCE_SPEC row (k)). Omitting them turns the
    // reference-integrity fix into a FALSE REJECTION of every callback-coupled
    // model, which is a strictly worse bug than the false negative it closes.
    for entry in esm_file.coupling.iter().flatten() {
        let crate::CouplingEntry::Callback { config, .. } = entry else {
            continue;
        };
        let names = config
            .as_ref()
            .and_then(|c| c.get("callback_variables"))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|cv| cv.get("name").and_then(|n| n.as_str()))
            .map(str::to_string);
        symbols.extend(names);
    }

    symbols
}

/// The coordinate names in scope in every equation of the document (esm-spec
/// §4.9.1): (i) each key of `index_sets` and (ii) each axis a node names. The
/// conventional names of clause (iii) are not among them: only an
/// initialization equation reads those ([`CONVENTIONAL_COORDINATE_NAMES`]).
pub(crate) fn document_coordinate_names(esm_file: &EsmFile) -> HashSet<String> {
    let mut names = HashSet::new();
    if let Some(index_sets) = &esm_file.index_sets {
        names.extend(index_sets.keys().cloned());
    }
    if let Some(models) = &esm_file.models {
        for model in models.values() {
            for eq in &model.equations {
                collect_coordinate_symbols(&eq.lhs, &mut names);
                collect_coordinate_symbols(&eq.rhs, &mut names);
            }
            for var in model.variables.values() {
                var.for_each_expression(&mut |expr| collect_coordinate_symbols(expr, &mut names));
            }
        }
    }
    names.remove(&independent_variable(esm_file));
    names
}

/// The species, sorted by qualified name, that an explicit `D(X)` equation of
/// a model and a reaction both determine (esm-libraries-spec §4.7.5, "Conflict
/// detection"). A species is exempt when one `operator_compose` entry names both
/// the top-level component that holds the equation and the species' top-level
/// reaction system: that entry sums the two right-hand sides.
pub(crate) fn conflicting_derivative_species(esm_file: &EsmFile) -> Vec<String> {
    use crate::types::{TreeOrder, component_tree};
    let mut reacting: HashSet<String> = HashSet::new();
    for (name, rs) in esm_file.reaction_systems.iter().flatten() {
        for node in component_tree(rs, name, "", TreeOrder::Declared) {
            for reaction in &node.component.reactions {
                let sides = [&reaction.substrates, &reaction.products];
                for entry in sides.into_iter().flatten().flatten() {
                    reacting.insert(format!("{}.{}", node.path, entry.species));
                }
            }
        }
    }
    if reacting.is_empty() {
        return Vec::new();
    }
    // Index entries by component without materializing every pair in a large compose.
    let mut composed: HashMap<&str, HashSet<usize>> = HashMap::new();
    for (i, entry) in esm_file.coupling.iter().flatten().enumerate() {
        if let crate::CouplingEntry::OperatorCompose { systems, .. } = entry {
            for system in systems {
                composed.entry(system).or_default().insert(i);
            }
        }
    }
    let mut conflicting = std::collections::BTreeSet::new();
    for (holder, model) in esm_file.models.iter().flatten() {
        for node in component_tree(model, holder, "", TreeOrder::Declared) {
            for eq in &node.component.equations {
                let Some(name) = crate::flatten::extract_ddt_dependent(&eq.lhs) else {
                    continue;
                };
                let species = if name.contains('.') {
                    name
                } else {
                    format!("{}.{name}", node.path)
                };
                if !reacting.contains(&species) {
                    continue;
                }
                let system = species.split('.').next().unwrap_or_default();
                let summed = composed
                    .get(holder.as_str())
                    .zip(composed.get(system))
                    .is_some_and(|(a, b)| !a.is_disjoint(b));
                if !summed {
                    conflicting.insert(species);
                }
            }
        }
    }
    conflicting.into_iter().collect()
}

/// `conflicting_derivative` (esm-libraries-spec §4.7.5), the check flatten
/// makes. It spans two top-level blocks, so it is reported at the document
/// root. A document with a `coupling_import` is left to flatten: the library
/// may supply the exempting `operator_compose`.
pub(crate) fn conflicting_derivative_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    let imports =
        |e: &crate::CouplingEntry| matches!(e, crate::CouplingEntry::CouplingImport { .. });
    if esm_file.coupling.iter().flatten().any(imports) {
        return Vec::new();
    }
    conflicting_derivative_species(esm_file)
        .into_iter()
        .map(|name| StructuralError {
            path: String::new(),
            code: StructuralErrorCode::ConflictingDerivative,
            message: format!(
                "Species '{name}' has both an explicit derivative equation and a reaction \
                 contribution"
            ),
            details: serde_json::json!({}),
        })
        .collect()
}

/// The document's independent variable — `domain.independent_variable`, or `t`.
pub(crate) fn independent_variable(esm_file: &EsmFile) -> String {
    esm_file
        .domain
        .as_ref()
        .and_then(|d| d.independent_variable.clone())
        .unwrap_or_else(|| "t".to_string())
}

/// Why a name is reserved, for the `reserved_variable_name` details payload.
fn reserved_declaration_reason(
    esm_file: &EsmFile,
    name: &str,
) -> Option<(&'static str, &'static str)> {
    if name == independent_variable(esm_file) {
        Some((
            "independent_variable",
            "the document's independent variable",
        ))
    } else if name == crate::flatten::VAR_PLACEHOLDER {
        Some(("operator_placeholder", "the operator-model placeholder"))
    } else {
        None
    }
}

/// `reserved_variable_name` for every key of one declaration map spelled with a
/// globally-scoped name (esm-spec §4.9.1.1).
///
/// The independent variable and `_var` are in scope in every component and are
/// resolved BY NAME ahead of the declaration maps — `ModelCtx::new` extends
/// `defined_vars` with exactly these two — so the declaration is unreachable:
/// the implicit symbol shadows it, not the other way round. Same reserved set as
/// `parse::reject_reserved_index_symbols` uses for a `faq` binder,
/// stated once per rule so the two cannot drift.
///
/// Findings are emitted in sorted key order, matching the peer bindings: two of
/// the five cannot reproduce the authored key order at all (Go decodes
/// `variables` into a plain map and this crate's own typed layer sorts its
/// unknowns for the same reason), so sorted is the ordering every binding can
/// give. Takes the KEYS rather than the map so the three declaration maps —
/// which are not all the same container type — share one implementation.
fn check_reserved_declaration_names<'a, I: IntoIterator<Item = &'a String>>(
    esm_file: &EsmFile,
    declarations: I,
    container_path: &str,
    owner: &str,
    kind: &str,
    errors: &mut Vec<StructuralError>,
) {
    let mut found: Vec<(&String, _)> = declarations
        .into_iter()
        .filter_map(|name| Some((name, reserved_declaration_reason(esm_file, name)?)))
        .collect();
    found.sort_by(|a, b| a.0.cmp(b.0));
    for (name, (reason, role)) in found {
        errors.push(StructuralError {
            path: format!("{container_path}/{}", pointer_token(name)),
            code: StructuralErrorCode::ReservedVariableName,
            message: format!("{owner} declares a {kind} named '{name}', which is {role}"),
            details: serde_json::json!({ "name": name, "reserved_as": reason }),
        });
    }
}

/// Every `reserved_variable_name` finding of `esm_file` (esm-spec §4.9.1.1),
/// over all three declaration maps — each model's `variables` with its inline
/// subsystems, and each reaction system's `species` and `parameters` — in
/// sorted order. The same findings `validate` reports; the build refuses on
/// them too (`crate::problem`).
pub(crate) fn reserved_declaration_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    let mut errors = Vec::new();
    if let Some(models) = &esm_file.models {
        let mut names: Vec<&String> = models.keys().collect();
        names.sort();
        for model_name in names {
            let model = &models[model_name];
            check_reserved_declaration_names(
                esm_file,
                model.variables.keys(),
                &format!("/models/{}/variables", pointer_token(model_name)),
                &format!("Model '{model_name}'"),
                "variable",
                &mut errors,
            );
            check_reserved_subsystem_names(
                esm_file,
                model,
                &format!("/models/{}", pointer_token(model_name)),
                &mut errors,
            );
        }
    }
    if let Some(systems) = &esm_file.reaction_systems {
        let mut names: Vec<&String> = systems.keys().collect();
        names.sort();
        for rs_name in names {
            let rs = &systems[rs_name];
            let owner = format!("Reaction system '{rs_name}'");
            for (map, kind, keys) in [
                ("species", "species", rs.species.keys().collect::<Vec<_>>()),
                ("parameters", "parameter", rs.parameters.keys().collect()),
            ] {
                check_reserved_declaration_names(
                    esm_file,
                    keys,
                    &format!("/reaction_systems/{}/{map}", pointer_token(rs_name)),
                    &owner,
                    kind,
                    &mut errors,
                );
            }
        }
    }
    errors
}

/// [`check_reserved_declaration_names`] over every inline subsystem of the
/// model at `model_path`, at any depth (esm-spec §4.9.1.1).
///
/// A subsystem is a model, so its `variables` map declares symbols of the
/// assembled system exactly as the parent's does; the failure reported in issue
/// #200 was a subsystem mount. Keys are visited in sorted order, as the
/// sibling declaration-map check is.
fn check_reserved_subsystem_names(
    esm_file: &EsmFile,
    model: &crate::Model,
    model_path: &str,
    errors: &mut Vec<StructuralError>,
) {
    for sub in subsystem_tree(model, "", model_path, TreeOrder::Sorted) {
        check_reserved_declaration_names(
            esm_file,
            sub.component.variables.keys(),
            &format!("{}/variables", sub.pointer),
            &format!("Model '{}'", sub.key),
            "variable",
            errors,
        );
    }
}

/// One finding per key of one declaration map that no scoped path can carry,
/// in sorted key order: `dotted_declaration_key` for a key containing `.`
/// (esm-spec §4.9.1.3), which the walk splits and so can never reach, and
/// which can collide with the nested path spelled the same way;
/// `empty_declaration_key` for the empty key (§4.9.1.6), which is no usable
/// segment. Shared by the typed walk ([`declaration_name_errors`]) and the
/// walk of the document as read ([`declaration_name_errors_json`]).
fn check_declaration_keys<'a>(
    keys: impl IntoIterator<Item = &'a str>,
    container_path: &str,
    kind: &str,
    errors: &mut Vec<StructuralError>,
) {
    let mut found: Vec<&str> = keys
        .into_iter()
        .filter(|k| k.is_empty() || k.contains('.'))
        .collect();
    found.sort_unstable();
    errors.extend(found.into_iter().map(|name| {
        let (code, message) = if name.is_empty() {
            (
                StructuralErrorCode::EmptyDeclarationKey,
                format!("{kind} key is empty, which is not a usable scoped path segment"),
            )
        } else {
            (
                StructuralErrorCode::DottedDeclarationKey,
                format!(
                    "{kind} key '{name}' contains '.', which a scoped reference cannot reach \
                     (esm-spec §4.9.1.3)"
                ),
            )
        };
        StructuralError {
            path: format!("{container_path}/{}", pointer_token(name)),
            code,
            message,
            details: serde_json::json!({ "name": name }),
        }
    }));
}

/// The `dotted_independent_variable` finding for an independent variable
/// spelled with a `.` (esm-spec §4.9.1.5), which could equal the flat name of
/// a declared variable. Shared by both walks, like [`check_declaration_keys`].
fn independent_variable_error(name: Option<&str>) -> Option<StructuralError> {
    let name = name.filter(|n| n.contains('.'))?;
    Some(StructuralError {
        path: "/domain/independent_variable".to_string(),
        code: StructuralErrorCode::DottedIndependentVariable,
        message: format!(
            "Independent variable '{name}' contains '.', which a flat variable name can spell"
        ),
        details: serde_json::json!({ "name": name }),
    })
}

pub(crate) fn independent_variable_error_json(doc: &serde_json::Value) -> Option<StructuralError> {
    independent_variable_error(
        doc.pointer("/domain/independent_variable")
            .and_then(serde_json::Value::as_str),
    )
}

/// The declaration maps of one component whose keys are walked (esm-spec
/// §4.9.1.3), with the noun each finding names its key by. `subsystems` is
/// checked separately, as it is also descended into.
const WALKED_KEY_MAPS: [(&str, &str); 3] = [
    ("variables", "Variable"),
    ("species", "Species"),
    ("parameters", "Parameter"),
];

/// Every name of `esm_file` no scoped path can carry: each
/// `dotted_declaration_key` (esm-spec §4.9.1.3) and `empty_declaration_key`
/// (§4.9.1.6) among the keys of the top-level `models`, `reaction_systems`
/// and `coupling_roles`, and of each component's `subsystems`, `variables`,
/// `species` and `parameters`, inline subsystems at any depth included, after
/// a `dotted_independent_variable` (§4.9.1.5). The same findings `validate`
/// reports; the build refuses on them too (`crate::problem`). A loaded
/// document never reaches here with one — the schema refuses each, and the
/// load reports these findings from the JSON
/// ([`declaration_name_errors_json`]) — so this walk covers a document built
/// in code.
pub(crate) fn declaration_name_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    fn component<C: HasSubsystems + DeclarationMaps>(
        root: &C,
        pointer: &str,
        errors: &mut Vec<StructuralError>,
    ) {
        for visit in component_tree(root, "", pointer, TreeOrder::Sorted) {
            for (field, kind, keys) in visit.component.declaration_maps() {
                let at = format!("{}/{field}", visit.pointer);
                check_declaration_keys(keys, &at, kind, errors);
            }
            if let Some(subs) = visit.component.subsystems() {
                let at = format!("{}/subsystems", visit.pointer);
                check_declaration_keys(subs.keys().map(String::as_str), &at, "Subsystem", errors);
            }
        }
    }
    /// The top-level map's own keys, then each component in sorted order.
    fn top_level<C: HasSubsystems + DeclarationMaps>(
        map: Option<&indexmap::IndexMap<String, C>>,
        top: &str,
        kind: &str,
        errors: &mut Vec<StructuralError>,
    ) {
        let Some(map) = map else { return };
        check_declaration_keys(
            map.keys().map(String::as_str),
            &format!("/{top}"),
            kind,
            errors,
        );
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();
        for name in names {
            component(
                &map[name],
                &format!("/{top}/{}", pointer_token(name)),
                errors,
            );
        }
    }
    let mut errors: Vec<_> = independent_variable_error(
        esm_file
            .domain
            .as_ref()
            .and_then(|d| d.independent_variable.as_deref()),
    )
    .into_iter()
    .collect();
    top_level(esm_file.models.as_ref(), "models", "Model", &mut errors);
    top_level(
        esm_file.reaction_systems.as_ref(),
        "reaction_systems",
        "Reaction system",
        &mut errors,
    );
    if let Some(roles) = &esm_file.coupling_roles {
        check_declaration_keys(
            roles.keys().map(String::as_str),
            "/coupling_roles",
            "Coupling role",
            &mut errors,
        );
    }
    errors
}

/// A component's declaration maps other than `subsystems`, as `(field, noun,
/// keys)`, for [`declaration_name_errors`]; the typed counterpart of
/// [`WALKED_KEY_MAPS`].
trait DeclarationMaps {
    fn declaration_maps(&self) -> Vec<(&'static str, &'static str, Vec<&str>)>;
}

impl DeclarationMaps for crate::Model {
    fn declaration_maps(&self) -> Vec<(&'static str, &'static str, Vec<&str>)> {
        vec![(
            "variables",
            "Variable",
            self.variables.keys().map(String::as_str).collect(),
        )]
    }
}

impl DeclarationMaps for crate::ReactionSystem {
    fn declaration_maps(&self) -> Vec<(&'static str, &'static str, Vec<&str>)> {
        vec![
            (
                "species",
                "Species",
                self.species.keys().map(String::as_str).collect(),
            ),
            (
                "parameters",
                "Parameter",
                self.parameters.keys().map(String::as_str).collect(),
            ),
        ]
    }
}

/// [`declaration_name_errors`] over the document as read, for a load the
/// schema refuses: the schema refuses the same names (`$defs/ComponentKey`,
/// the pattern on `independent_variable`), so none reaches the typed walk,
/// and the load carries these findings on its refusal instead. Runs after
/// mount resolution, so a mounted subsystem's keys are inline here.
pub(crate) fn declaration_name_errors_json(doc: &serde_json::Value) -> Vec<StructuralError> {
    type Map = serde_json::Map<String, serde_json::Value>;
    fn map<'a>(v: &'a serde_json::Value, field: &str) -> Option<&'a Map> {
        v.get(field).and_then(serde_json::Value::as_object)
    }
    /// `map`'s own keys checked at `pointer`, then each entry, in sorted order.
    fn entries<'a>(
        map: &'a Map,
        pointer: &str,
        kind: &str,
        errors: &mut Vec<StructuralError>,
    ) -> Vec<(&'a String, &'a serde_json::Value)> {
        check_declaration_keys(map.keys().map(String::as_str), pointer, kind, errors);
        let mut sorted: Vec<_> = map.iter().collect();
        sorted.sort_by_key(|(k, _)| *k);
        sorted
    }
    fn component(c: &serde_json::Value, pointer: &str, errors: &mut Vec<StructuralError>) {
        for (field, kind) in WALKED_KEY_MAPS {
            if let Some(m) = map(c, field) {
                entries(m, &format!("{pointer}/{field}"), kind, errors);
            }
        }
        if let Some(subs) = map(c, "subsystems") {
            let at = format!("{pointer}/subsystems");
            for (name, sub) in entries(subs, &at, "Subsystem", errors) {
                component(sub, &format!("{at}/{}", pointer_token(name)), errors);
            }
        }
    }
    let mut errors: Vec<_> = independent_variable_error_json(doc).into_iter().collect();
    for (top, kind) in [
        ("models", "Model"),
        ("reaction_systems", "Reaction system"),
        ("coupling_roles", "Coupling role"),
    ] {
        let Some(m) = map(doc, top) else { continue };
        let at = format!("/{top}");
        for (name, c) in entries(m, &at, kind, &mut errors) {
            // A coupling role declares no maps of its own.
            if top != "coupling_roles" {
                component(c, &format!("{at}/{}", pointer_token(name)), &mut errors);
            }
        }
    }
    errors
}

/// One `duplicate_component_key` finding per key that names both a top-level
/// model and a top-level reaction system (esm-spec §4.9.1.4), in sorted key
/// order, at the reaction system's pointer. The first segment of a scoped
/// reference is looked up in either map, so the two share one namespace and
/// such a key leaves the reference ambiguous. Shared by the typed walk
/// ([`duplicate_component_key_errors`]) and the load's walk of the document as
/// read ([`duplicate_component_key_errors_json`]).
fn check_duplicate_component_keys<'a>(
    has_model: impl Fn(&str) -> bool,
    reaction_system_keys: impl IntoIterator<Item = &'a str>,
) -> Vec<StructuralError> {
    let mut found: Vec<&str> = reaction_system_keys
        .into_iter()
        .filter(|k| has_model(k))
        .collect();
    found.sort_unstable();
    found
        .into_iter()
        .map(|name| StructuralError {
            path: format!("/reaction_systems/{}", pointer_token(name)),
            code: StructuralErrorCode::DuplicateComponentKey,
            message: format!(
                "Reaction system key '{name}' is also a model key; top-level models and \
                 reaction systems share one namespace (esm-spec §4.9.1.4)"
            ),
            details: serde_json::json!({ "name": name }),
        })
        .collect()
}

/// Every `duplicate_component_key` finding of `esm_file` (esm-spec §4.9.1.4).
/// The same findings `validate` reports; the build refuses on them too
/// (`crate::problem`). A loaded document never reaches here with one — the
/// load refuses it ([`duplicate_component_key_errors_json`]) — so this covers
/// a document built in code.
pub(crate) fn duplicate_component_key_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    let (Some(models), Some(systems)) = (&esm_file.models, &esm_file.reaction_systems) else {
        return Vec::new();
    };
    if models.is_empty() {
        return Vec::new();
    }
    check_duplicate_component_keys(
        |name| models.contains_key(name),
        systems.keys().map(String::as_str),
    )
}

/// [`duplicate_component_key_errors`] over the document as read, for the
/// load's post-schema structural checks: the schema cannot relate the keys of
/// two maps, so the load refuses the document with these findings.
pub(crate) fn duplicate_component_key_errors_json(doc: &serde_json::Value) -> Vec<StructuralError> {
    let map = |field| doc.get(field).and_then(serde_json::Value::as_object);
    let (Some(models), Some(systems)) = (map("models"), map("reaction_systems")) else {
        return Vec::new();
    };
    if models.is_empty() {
        return Vec::new();
    }
    check_duplicate_component_keys(
        |name| models.contains_key(name),
        systems.keys().map(String::as_str),
    )
}

/// One `array_default_without_shape` finding, at the offending `default` field.
fn array_default_without_shape(
    esm_file: &EsmFile,
    pointer: &str,
    component: &str,
    name: &str,
    var_type: &str,
) -> StructuralError {
    StructuralError {
        path: format!("{pointer}/variables/{}/default", pointer_token(name)),
        code: StructuralErrorCode::ArrayDefaultWithoutShape,
        message: format!(
            "Variable '{}' has inline array data as its default but declares no shape; inline \
             array data is a shaped variable's value (esm-spec §6.3)",
            message_name(esm_file, component, name)
        ),
        details: serde_json::json!({ "variable": name, "variable_type": var_type }),
    }
}

/// `array_default_without_shape` for every variable of `model`, and of its
/// inline subsystems, whose `default` is inline ARRAY data but which declares
/// no `shape` (esm-spec §6.3); `inline_array_shape_mismatch` for one that
/// declares a shape its data does not fill, whenever every axis of that shape
/// has a load-time extent ([`LoadTimeExtents`]).
///
/// Inline array data is a SHAPED variable's value, so with no shape (omitted,
/// null or empty) there is nothing for it to fill. `prepare::scalar_params`
/// still keeps such a parameter out of the build's scalar scope, so a route
/// that skips validation reads it fail-closed rather than as a fabricated
/// number; this is the load-time rejection that names the declaration. A
/// mismatch on an axis sized only at build is the build's to refuse, under
/// the same code.
fn check_array_defaults(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
    errors: &mut Vec<StructuralError>,
) {
    let extents = LoadTimeExtents::of(esm_file);
    let root = format!("/models/{}", pointer_token(model_name));
    for node in component_tree(model, model_name, &root, TreeOrder::Sorted) {
        let mut arrays: Vec<(&String, &crate::ModelVariable)> = node
            .component
            .variables
            .iter()
            .filter(|(_, var)| matches!(var.default, Some(crate::types::InlineValue::Array(_))))
            .collect();
        arrays.sort_by(|a, b| a.0.cmp(b.0));
        for (name, var) in arrays {
            let shape = var.shape.as_deref().unwrap_or(&[]);
            if shape.is_empty() {
                let var_type = serde_json::to_value(var.var_type)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                errors.push(array_default_without_shape(
                    esm_file,
                    &node.pointer,
                    &node.path,
                    name,
                    &var_type,
                ));
            } else if let Some(default) = &var.default
                && let Some(finding) = extents.shape_mismatch(
                    default,
                    name,
                    shape,
                    format!("{}/variables/{}/default", node.pointer, pointer_token(name)),
                    &format!("Variable '{}'", message_name(esm_file, &node.path, name)),
                    "§6.3",
                )
            {
                errors.push(finding);
            }
        }
    }
}

/// The index-set extents `validate()` can decide inline array data and
/// `coords` against (esm-spec §6.3 "load-time extent"): an `interval` set's
/// folded `size`, or a `categorical` set's member count. A `derived` or
/// `ragged` set, an undeclared name and an interval without a `size` have
/// none; their extent exists only at build.
///
/// An interval sized by a metaparameter that a data source's `extent` binds
/// (§8.9.4) has no load-time extent either: its folded size is the
/// metaparameter's placeholder until the build measures the data. The loader
/// records which sets those are ([`EsmFile::extent_sized_index_sets`]).
pub(crate) struct LoadTimeExtents<'a> {
    index_sets: Option<&'a indexmap::IndexMap<String, crate::types::IndexSet>>,
    extent_sized: &'a std::collections::BTreeMap<String, serde_json::Value>,
}

impl<'a> LoadTimeExtents<'a> {
    pub(crate) fn of(file: &'a EsmFile) -> Self {
        LoadTimeExtents {
            index_sets: file.index_sets.as_ref(),
            extent_sized: &file.extent_sized_index_sets,
        }
    }

    /// The load-time extent of the index set `name`, or `None`.
    pub(crate) fn extent(&self, name: &str) -> Option<usize> {
        let set = self.index_sets?.get(name)?;
        match set.kind.as_str() {
            "interval" if !self.extent_sized.contains_key(name) => usize::try_from(set.size?).ok(),
            "categorical" => set.members.as_ref().map(Vec::len),
            _ => None,
        }
    }

    /// The load-time extent of every axis of `shape`, or `None` when any
    /// axis has none.
    pub(crate) fn extents(&self, shape: &[String]) -> Option<Vec<usize>> {
        shape.iter().map(|s| self.extent(s)).collect()
    }

    /// `inline_array_shape_mismatch` at `path` when `value` is inline array
    /// data that does not fill `shape` and every axis of `shape` has a
    /// load-time extent. The match rule (esm-spec §6.3): every array at
    /// nesting depth `k` holds exactly as many entries as axis `k + 1` has
    /// extent, and every entry at depth `rank(shape)` is a number. A scalar
    /// broadcasts and is never a mismatch. `subject` opens the message and
    /// `section` cites the rule.
    pub(crate) fn shape_mismatch(
        &self,
        value: &crate::types::InlineValue,
        variable: &str,
        shape: &[String],
        path: String,
        subject: &str,
        section: &str,
    ) -> Option<StructuralError> {
        if !value.is_array() {
            return None;
        }
        let extents = self.extents(shape)?;
        let declared = format!("[{}]", shape.join(", "));
        let fault = match value.to_dense() {
            Err(_) => format!(
                "inline array data is ragged; it does not match the declared shape {declared} \
                 with extents {extents:?}"
            ),
            Ok((dense, _)) if dense.len() != extents.len() => format!(
                "inline array data has rank {} but the declared shape {declared} has rank {}",
                dense.len(),
                extents.len()
            ),
            Ok((dense, _)) => {
                let axis = dense.iter().zip(&extents).position(|(d, e)| d != e)?;
                format!(
                    "inline array data has extent {} on axis '{}' but the declared extent is {}",
                    dense[axis], shape[axis], extents[axis]
                )
            }
        };
        Some(StructuralError {
            path,
            code: StructuralErrorCode::InlineArrayShapeMismatch,
            message: format!("{subject}: {fault} (esm-spec {section})"),
            details: serde_json::json!({
                "variable": variable,
                "shape": shape,
                "extents": extents,
            }),
        })
    }
}

// ---------------------------------------------------------------------------
// esm-spec §6.3.1 "What a left-hand side may name"
// ---------------------------------------------------------------------------

/// Every `equation_defines_parameter` and `unbound_index_symbol` finding for
/// one top-level model and the inline subsystems it mounts, at each equation's
/// `lhs` pointer. Shared by `validate` and by `esm_problem`, which refuses the
/// first (a binding that dropped such an equation, or let it override the
/// parameter, would answer with a number the document does not describe).
pub(crate) fn lhs_name_errors(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
) -> Vec<StructuralError> {
    let mut out = Vec::new();
    let operators = esm_file.component_operators(&format!("models.{model_name}"));
    let mut scope: HashSet<String> = esm_file
        .metaparameters
        .as_ref()
        .and_then(|m| m.as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    scope.insert(independent_variable(esm_file));
    let root = format!("/models/{}", pointer_token(model_name));
    for node in component_tree(model, model_name, &root, TreeOrder::Sorted) {
        lhs_name_errors_in(
            esm_file,
            &node.path,
            &node.pointer,
            node.component,
            &scope,
            &operators,
            &mut out,
        );
    }
    out
}

/// The `equation_defines_parameter` findings of every model in `esm_file`,
/// in model-name order — what `esm_problem` refuses before it builds.
pub(crate) fn parameter_definition_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    let Some(models) = &esm_file.models else {
        return Vec::new();
    };
    let mut names: Vec<&String> = models.keys().collect();
    names.sort();
    names
        .into_iter()
        .flat_map(|n| lhs_name_errors(esm_file, n, &models[n]))
        .filter(|e| matches!(e.code, StructuralErrorCode::EquationDefinesParameter))
        .collect()
}

/// One model's equations (its subsystems are their own models).
fn lhs_name_errors_in(
    esm_file: &EsmFile,
    component: &str,
    path: &str,
    model: &crate::Model,
    doc_scope: &HashSet<String>,
    operators: &crate::operator_refs::OperatorRegistry,
    out: &mut Vec<StructuralError>,
) {
    let names = |sym: &str| doc_scope.contains(sym) || model.variables.contains_key(sym);
    for (k, eq) in model.equations.iter().enumerate() {
        let lhs = &eq.lhs;
        let lhs_path = || format!("{path}/equations/{k}/lhs");
        if crate::initialization::is_initialization_equation(eq) {
            continue;
        }
        if let Some(name) = lhs_defined_name(lhs)
            && lhs_names_parameter(esm_file, model, name)
        {
            out.push(StructuralError {
                path: lhs_path(),
                code: StructuralErrorCode::EquationDefinesParameter,
                message: format!(
                    "Equation {k} defines '{}', which is a parameter; an equation \
                     defines unknowns only",
                    message_name(esm_file, component, name)
                ),
                details: serde_json::json!({ "variable": name }),
            });
        }
        let bound = rhs_output_idx(eq, operators);
        let mut free: Vec<String> = Vec::new();
        collect_free_lhs_subscripts(lhs, &bound, &names, &mut free);
        let subject = lhs_subject_name(lhs);
        for symbol in free {
            let defining = subject.map_or(String::new(), |v| {
                format!(" (defining '{}')", message_name(esm_file, component, v))
            });
            out.push(StructuralError {
                path: lhs_path(),
                code: StructuralErrorCode::UnboundIndexSymbol,
                message: format!(
                    "Equation {k}{defining} subscripts its left-hand side with \
                     '{symbol}', which no faq binds"
                ),
                details: serde_json::json!({ "symbol": symbol, "variable": subject }),
            });
        }
    }
}

/// The variable a left-hand side names, read through its `faq` and `index`
/// wrappers and a time derivative (`D(…)` with `wrt` absent or `t`: a parameter
/// may have neither a definition nor dynamics. The axis is the LITERAL `t`,
/// never `domain.independent_variable`, esm-spec §4.2); `None` for an
/// expression that names no single variable.
fn lhs_defined_name(lhs: &crate::Expr) -> Option<&str> {
    let mut e = lhs;
    loop {
        let crate::Expr::Operator(n) = e else {
            return match e {
                crate::Expr::Variable(s) => Some(s),
                _ => None,
            };
        };
        e = match n.op.as_str() {
            "faq" => n.expr.as_deref()?,
            "index" => n.args.first()?,
            "D" if matches!(n.wrt.as_deref(), None | Some("t")) => n.args.first()?,
            _ => return None,
        };
    }
}

/// Whether `name`, written on a left-hand side in `model`, names a parameter:
/// a local variable, a scoped path into `model`'s subsystems, or a path from a
/// top-level model of the document (which may be `model` itself).
fn lhs_names_parameter(esm_file: &EsmFile, model: &crate::Model, name: &str) -> bool {
    /// Whether the variable at the scoped path `rest` (subsystem names, then
    /// the variable) below `model` is a parameter; `None` when there is no
    /// such variable.
    fn is_param(model: &crate::Model, rest: &[&str]) -> Option<bool> {
        let (last, subs) = rest.split_last()?;
        let owner = model.inline_subsystem_at(subs)?;
        Some(owner.variables.get(*last)?.var_type == crate::VariableType::Parameter)
    }
    let parts: Vec<&str> = name.split('.').collect();
    if let Some(found) = is_param(model, &parts) {
        return found;
    }
    if parts.len() > 1
        && let Some(models) = &esm_file.models
        && let Some(top) = models.get(parts[0])
        && let Some(found) = is_param(top, &parts[1..])
    {
        return found;
    }
    false
}

/// The variable a left-hand side is about, read through `faq`, `index` and
/// `D` wrappers alike (for naming it in a diagnostic).
pub(crate) fn lhs_subject_name(lhs: &crate::Expr) -> Option<&str> {
    let mut e = lhs;
    loop {
        let crate::Expr::Operator(n) = e else {
            return match e {
                crate::Expr::Variable(s) => Some(s),
                _ => None,
            };
        };
        e = match n.op.as_str() {
            "faq" => n.expr.as_deref()?,
            "index" | "D" => n.args.first()?,
            _ => return None,
        };
    }
}

/// Whether a left-hand side is a gather `index(V, …)` of a named variable,
/// nested gathers included.
fn is_bare_index(lhs: &crate::Expr) -> bool {
    match lhs {
        crate::Expr::Operator(n) if n.op == "index" => match n.args.first() {
            Some(crate::Expr::Variable(_)) => true,
            Some(head) => is_bare_index(head),
            None => false,
        },
        _ => false,
    }
}

/// The right-hand side's `output_idx` when `eq` is the bare-index definition
/// `index(V, k) ~ faq{k}(…)`, the one form whose left-hand subscripts come from
/// there (esm-spec §6.3.1). The `faq` is read through references to
/// `operators`. An integer entry is written as a number, which names no
/// subscript.
fn rhs_output_idx(
    eq: &crate::Equation,
    operators: &crate::operator_refs::OperatorRegistry,
) -> HashSet<String> {
    if !is_bare_index(&eq.lhs) {
        return HashSet::new();
    }
    let instances;
    let rhs = if crate::operator_refs::reference(&eq.rhs).is_some() {
        instances = crate::operator_refs::Instances::new(operators.clone());
        instances.expanded_root(&eq.rhs)
    } else {
        std::borrow::Cow::Borrowed(&eq.rhs)
    };
    match rhs.as_ref() {
        crate::Expr::Operator(n) if n.op == "faq" => n
            .output_idx
            .iter()
            .flatten()
            .filter(|s| !is_integer_literal(s))
            .cloned()
            .collect(),
        _ => HashSet::new(),
    }
}

/// The index symbols a left-hand side binds around the variable it defines or
/// differentiates: the loop symbols of `faq{i}(y[i])`, the subscripts of
/// `index(y, i)`, under a `D` or not. They are in scope on the right-hand side.
fn lhs_target_symbols(lhs: &crate::Expr) -> HashSet<String> {
    let mut symbols = HashSet::new();
    let mut target = Some(lhs);
    while let Some(crate::Expr::Operator(node)) = target {
        target = match node.op.as_str() {
            "D" => node.args.first(),
            "faq" => node.expr.as_deref(),
            "index" => None,
            _ => break,
        };
        node.for_each_binder(Binders::LOOP.with(Binders::INDEX_SUBSCRIPTS), |n| {
            symbols.insert(n.to_string());
        });
    }
    symbols
}

/// The two sides of `eq`, each with its field name and the symbols in scope
/// there before its own nodes bind any. A node binds its symbols inside itself
/// only (esm-spec §4.3.1); [`lhs_target_symbols`] and [`rhs_output_idx`] are
/// what crosses the equals sign.
fn sides_with_binders<'e>(
    eq: &'e crate::Equation,
    operators: &crate::operator_refs::OperatorRegistry,
) -> [(&'static str, &'e crate::Expr, HashSet<String>); 2] {
    [
        ("lhs", &eq.lhs, rhs_output_idx(eq, operators)),
        ("rhs", &eq.rhs, lhs_target_symbols(&eq.lhs)),
    ]
}

/// Whether an `output_idx` entry is a canonical integer, which the typed
/// node stores as a string and writes back as a number.
fn is_integer_literal(s: &str) -> bool {
    matches!(s.parse::<i64>(), Ok(v) if v.to_string() == s)
}

/// The string subscripts of `index` nodes in a left-hand side that name no
/// variable or metaparameter in scope and no enclosing `faq` binds, in order,
/// without repeats.
pub(crate) fn collect_free_lhs_subscripts(
    e: &crate::Expr,
    bound: &HashSet<String>,
    names: &dyn Fn(&str) -> bool,
    out: &mut Vec<String>,
) {
    let crate::Expr::Operator(node) = e else {
        return;
    };
    match node.op.as_str() {
        "faq" => {
            let mut inner = bound.clone();
            inner.extend(
                node.output_idx
                    .iter()
                    .flatten()
                    .filter(|s| !is_integer_literal(s))
                    .cloned(),
            );
            if let Some(r) = &node.ranges {
                inner.extend(r.keys().cloned());
            }
            if let Some(x) = node.expr.as_deref() {
                collect_free_lhs_subscripts(x, &inner, names, out);
            }
            for a in &node.args {
                collect_free_lhs_subscripts(a, &inner, names, out);
            }
        }
        "index" => {
            if let Some(base) = node.args.first() {
                collect_free_lhs_subscripts(base, bound, names, out);
            }
            for s in node.args.iter().skip(1) {
                match s {
                    crate::Expr::Variable(sym) => {
                        if !bound.contains(sym) && !names(sym) && !out.iter().any(|o| o == sym) {
                            out.push(sym.clone());
                        }
                    }
                    _ => collect_free_lhs_subscripts(s, bound, names, out),
                }
            }
        }
        _ => {
            for a in &node.args {
                collect_free_lhs_subscripts(a, bound, names, out);
            }
        }
    }
}

/// Collect the `dim` axis of every node that carries one, regardless of its
/// `op` (esm-spec §4.9.1 (ii), as revised).
///
/// Open-tier rewrite targets (`integral`, `curl`, `∇`, user ops) have NO
/// privileged status, so a coordinate axis is resolved STRUCTURALLY — by the presence of a `dim` field
/// — not by matching a hardcoded operator-name list. Resolving by field also
/// credits an axis named by an unregistered user discretization op (e.g.
/// `godunov_hamiltonian`) or by `∇`, which a hand-maintained name list
/// silently missed.
fn collect_coordinate_symbols(expr: &crate::Expr, out: &mut HashSet<String>) {
    if let crate::Expr::Operator(op) = expr {
        if let Some(dim) = &op.dim {
            out.insert(dim.clone());
        }
        // The axis of a spatial derivative; the independent variable, which a
        // time derivative names, is removed by the caller.
        if let Some(wrt) = &op.wrt
            && matches!(op.op.as_str(), "D" | "partial")
        {
            out.insert(wrt.clone());
        }
        op.for_each_child(&mut |child| collect_coordinate_symbols(child, out));
    }
}

/// Static `faq`-node constraints (RFC semiring-faq-unified-ir), decidable
/// from this single document. Walk every `faq` node in the model's
/// `equations` and emit, at the CONTAINING equation FIELD (`.../equations/<i>/lhs`
/// or `/rhs`, the pointer convention shared with the reference checks):
///
/// - `undefined_index_set` — a `ranges` entry `{ "from": NAME }` whose NAME is
///   not a key of the document `index_sets` registry (RFC §5.2: no implicit
///   interval is inferred for an undeclared name).
/// - `join_key_invalid_type` — a value-equality `join` whose key column ranges
///   over a categorical index set carrying a FLOAT or NULL member (RFC §5.3 /
///   §5.7 rule 1): a float is not portably equality-comparable, a null key is
///   unmatchable. Mirrors [`crate::join::JoinKey::from_json`]'s build-time rule.
/// - `relational_node_in_continuous` — a value-invention `distinct` aggregate
///   whose `key`/`expr` reads a model STATE variable, so the cadence partition
///   classes it CONTINUOUS and guard 2 forbids relational work on the per-step
///   hot path (CONFORMANCE_SPEC.md §5.7.6).
#[allow(clippy::too_many_arguments)]
fn validate_aggregate_constraints(
    esm_file: &EsmFile,
    operators: &crate::operator_refs::OperatorRegistry,
    component: &str,
    model_path: &str,
    model: &crate::Model,
    is_state: &dyn Fn(&str) -> bool,
    faq_equations: Option<&[bool]>,
    errors: &mut Vec<StructuralError>,
) {
    let named = |name: &str| message_name(esm_file, component, name);
    // The declared axes of `_var` (esm-spec §6.4), judged as a `ranges` name is:
    // only where the document declares a registry.
    let registry = esm_file.index_sets.as_ref().filter(|sets| !sets.is_empty());
    for name in model.placeholder.iter().flat_map(|p| &p.shape) {
        if registry.is_some_and(|sets| !sets.contains_key(name)) {
            errors.push(StructuralError {
                path: format!("{model_path}/placeholder/shape"),
                code: StructuralErrorCode::UndefinedIndexSet,
                message: format!("`placeholder` names undeclared index set '{name}'"),
                details: serde_json::json!({ "undeclared_index_sets": [name] }),
            });
        }
    }
    // A join key may name a DATA COLUMN, whose range symbol comes from its
    // declared 1-D shape — so the side checks below need the model's shapes.
    let var_shapes = crate::join::declared_var_shapes(model);
    // esm-spec §4.3.1.2: each member of a recurrence group is checked with its
    // peers' `index` reads counted as causal reads, and the members' frames
    // are compared once every member has one.
    let groups = recurrence_groups_in(&model.variables, &model.equations, operators);
    let recurrence_ops = crate::operator_refs::Instances::new(operators.clone());
    let mut frames: Vec<(usize, &str, RecurrenceFrame)> = Vec::new();
    let ragged_sets = esm_file
        .index_sets
        .as_ref()
        .filter(|sets| sets.values().any(|entry| entry.kind == "ragged"));
    let ragged_scope = ragged_sets.map(|_| RaggedReadScope::new(model, component));
    // The aggregate findings of each definition instance the equations reach,
    // found once (esm-spec §9.6.9) and reported at every field reaching it.
    let mut instance_aggregate_errors: HashMap<
        *const crate::operator_refs::Instance,
        Vec<StructuralError>,
    > = HashMap::new();
    for (eq_idx, equation) in model.equations.iter().enumerate() {
        if let (Some(sets), Some(scope)) = (ragged_sets, &ragged_scope) {
            for (field, expr) in [("lhs", &equation.lhs), ("rhs", &equation.rhs)] {
                let field_path = || format!("{model_path}/equations/{eq_idx}/{field}");
                check_ragged_gathers(expr, &field_path, sets, operators, scope, errors);
            }
        }
        // An equation the reference check saw no `faq` node in has none to check.
        if faq_equations.is_none_or(|faq| faq.get(eq_idx).copied().unwrap_or(true)) {
            faq_bare_array_operand_errors(
                &equation.lhs,
                &crate::binders::in_left_hand_frame(&equation.lhs, &equation.rhs),
                &format!("{model_path}/equations/{eq_idx}/rhs"),
                &var_shapes,
                &named,
                errors,
            );
            for (field, expr) in [("lhs", &equation.lhs), ("rhs", &equation.rhs)] {
                let field_path = || format!("{model_path}/equations/{eq_idx}/{field}");
                check_aggregates_in_expr(
                    expr,
                    &field_path,
                    esm_file,
                    is_state,
                    &var_shapes,
                    &named,
                    errors,
                );
                // The `faq` nodes of the definition bodies the field's
                // references reach, read in each instance (esm-spec §9.6.4
                // rule 3) and reported at the field, where the expansion
                // would put them.
                for inst in operators.instances([expr]) {
                    let found = instance_aggregate_errors
                        .entry(std::sync::Arc::as_ptr(&inst))
                        .or_insert_with(|| {
                            let mut found = Vec::new();
                            check_aggregates_in_expr(
                                &inst.body,
                                &String::new,
                                esm_file,
                                is_state,
                                &var_shapes,
                                &named,
                                &mut found,
                            );
                            found
                        });
                    errors.extend(found.iter().map(|e| StructuralError {
                        path: field_path(),
                        ..e.clone()
                    }));
                }
            }
        }
        if let Some((var, _)) = recurrence_lhs_target(&equation.lhs) {
            let group = groups.iter().find(|g| g.contains(var));
            if let Some(frame) = check_recurrence_equation(
                equation,
                &format!("{model_path}/equations/{eq_idx}/rhs"),
                esm_file,
                &var_shapes,
                group,
                &recurrence_ops,
                &named,
                errors,
            ) && group.is_some()
            {
                frames.push((eq_idx, var, frame));
            }
        }
    }
    check_recurrence_group_frames(&groups, &frames, model_path, &named, errors);
    // Each inline subsystem is a model whose equations take the same checks,
    // against its own declarations.
    let mut subsystems: Vec<(&String, &crate::Model)> = model.inline_subsystems().collect();
    subsystems.sort_by(|a, b| a.0.cmp(b.0));
    for (name, sub) in subsystems {
        let class = crate::classification::Classification::of(sub);
        let states: HashSet<&str> = class
            .ode_states
            .iter()
            .chain(&class.algebraic_unknowns)
            .chain(&class.brownian_parameters)
            .map(String::as_str)
            .collect();
        validate_aggregate_constraints(
            esm_file,
            operators,
            &format!("{component}.{name}"),
            &format!("{model_path}/subsystems/{}", pointer_token(name)),
            sub,
            &|n: &str| states.contains(n),
            None,
            errors,
        );
    }
}

// ---------------------------------------------------------------------------
// Causal self-reference (recurrence) well-foundedness — esm-spec §4.3.1.1
// ---------------------------------------------------------------------------
//
// The STATIC half of the construct, and the half every binding implements
// whether or not it evaluates anything (CONFORMANCE_SPEC §5.19.5). It decides
// two things about an equation that defines an array-shaped unknown `V` and
// reads `index(V, …)` in its own RHS:
//
//   * whether the read is well founded — affine in its frame symbol, offset on
//     exactly one axis, and not provably same-cell-or-later;
//   * whether the construct carrying the read can be sequenced cell by cell.
//
// It is deliberately CONSERVATIVE where it cannot prove a lag's sign: an
// unprovable lag is admitted here, because a self-read of a cell the sweep has
// not published cannot return a value at all (esm-spec §4.3.1.1 point 5), so
// soundness does not rest on this check. What rests on it is the DIAGNOSTIC —
// rejecting the shapes that are wrong for every document, at validation time,
// with a code rather than at evaluation time with a fault.

/// Bounds of an index symbol, resolved from the ranges available to the
/// VALIDATOR (unlike the runtime, which sees ranges already resolved against
/// the registry). A dense literal interval, or an `interval`-kind index set's
/// `1..size`; anything else is unknown, and an unknown symbol makes a lag
/// unprovable rather than illegal.
fn validator_symbol_bounds(
    spec: &crate::types::RangeSpec,
    esm_file: &EsmFile,
) -> Option<(i64, i64)> {
    match spec {
        crate::types::RangeSpec::Interval([lo, hi]) => Some((*lo, *hi)),
        // A lag bound needs only the extremes; the step never widens them.
        crate::types::RangeSpec::Strided(r) => crate::types::SteppedRange::from(*r)
            .hull()
            .map(|[lo, hi]| (lo, hi)),
        crate::types::RangeSpec::IndexSetRef { from, of: None } => {
            let set = esm_file.index_sets.as_ref()?.get(from)?;
            // `interval` by declared size, `categorical` by member count. Both
            // are 1-origin dense ranges at evaluation, and the evaluator
            // resolves BOTH before rule building — so leaving `categorical` out
            // here would make the validator prove less than the evaluator and
            // reject a document the evaluator accepts.
            match set.kind.as_str() {
                "interval" => Some((1, set.size?)),
                "categorical" => Some((1, set.members.as_ref()?.len() as i64)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Why `spec` cannot be the range of a recurrence axis, or `None`. A name no
/// index set declares has no known kind, so it is not judged here.
fn recurrence_axis_defect(
    spec: &crate::types::RangeSpec,
    esm_file: &EsmFile,
) -> Option<AxisDefect> {
    use crate::types::RangeSpec;
    match spec {
        RangeSpec::Strided([_, step, _]) if *step != 1 => return Some(AxisDefect::Step(*step)),
        RangeSpec::IndexSetRef { from, of } => {
            let kind = esm_file.index_sets.as_ref()?.get(from)?.kind.as_str();
            if kind == "ragged" || of.as_ref().is_some_and(|of| !of.is_empty()) {
                return Some(AxisDefect::Ragged);
            }
            if kind == "derived" {
                return Some(AxisDefect::Derived);
            }
        }
        _ => {}
    }
    let (lo, _) = validator_symbol_bounds(spec, esm_file)?;
    (lo != 1).then_some(AxisDefect::Start(lo))
}

/// The variable an equation DEFINES, if its LHS names one: a bare variable, or
/// the §4.3 indexed-`faq` LHS form `faq{expr: index(V, k…)}`. A
/// derivative LHS (`D(u)`) defines no array algebraically — a stencil read of
/// `u` at `i−1` there is a gather on the solver's state, not a self-reference —
/// so it deliberately yields `None`.
fn recurrence_lhs_target(lhs: &crate::Expr) -> Option<(&str, Option<&Vec<String>>)> {
    match lhs {
        crate::Expr::Variable(v) => Some((v.as_str(), None)),
        crate::Expr::Operator(node) if node.op == "faq" => {
            let crate::Expr::Operator(inner) = node.expr.as_deref()? else {
                return None;
            };
            if inner.op != "index" {
                return None;
            }
            let crate::Expr::Variable(v) = inner.args.first()? else {
                return None;
            };
            Some((v.as_str(), node.output_idx.as_ref()))
        }
        _ => None,
    }
}

/// Check one equation for a well-founded causal self-reference
/// (esm-spec §4.3.1.1). Emits nothing when the RHS contains no self-read, which
/// is every equation in every document that does not use the construct.
#[allow(clippy::too_many_arguments)]
fn check_recurrence_equation(
    equation: &crate::types::Equation,
    field_path: &str,
    esm_file: &EsmFile,
    shapes: &HashMap<String, Vec<String>>,
    group: Option<&std::collections::BTreeSet<String>>,
    ops: &crate::operator_refs::Instances,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) -> Option<RecurrenceFrame> {
    let (var, lhs_idx) = recurrence_lhs_target(&equation.lhs)?;
    // Only an array-shaped unknown can be defined by a causal self-reference.
    let shape = shapes.get(var).filter(|s| !s.is_empty())?;
    // The names whose `index` reads are causal reads here: the variable
    // itself, plus — for a member of a §4.3.1.2 recurrence group — every peer.
    let mut vars: Vec<&str> = vec![var];
    if let Some(g) = group {
        vars.extend(g.iter().map(String::as_str).filter(|n| *n != var));
    }
    let bounds = |spec: &crate::types::RangeSpec| validator_symbol_bounds(spec, esm_file);
    let rhs = crate::causal_self_read::recurrence_rhs(&equation.rhs, &vars, ops);
    let SelfReads { reads, bare } =
        crate::causal_self_read::collect_self_reads(&rhs, &vars, &bounds);
    if reads.is_empty() {
        return None;
    }
    let push = |errors: &mut Vec<StructuralError>,
                code: StructuralErrorCode,
                message: String,
                axis: Option<&str>| {
        errors.push(StructuralError {
            path: field_path.to_string(),
            code,
            message,
            details: serde_json::json!({
                "variable": var,
                "recurrence_axis": axis,
            }),
        });
    };
    let shown = named(var);
    if let Some(name) = bare {
        let whose = if name == var {
            "its own defining equation".to_string()
        } else {
            format!("the definition of '{shown}', a member of its recurrence group")
        };
        push(
            errors,
            StructuralErrorCode::RecurrenceNotWellfounded,
            format!(
                "'{}' is read bare inside {whose} as well as through `index`. A bare read \
                 names the whole array, which does not exist while the recurrence sweeps it \
                 (esm-spec §4.3.1.1, §4.3.1.2).",
                named(name)
            ),
            None,
        );
        return None;
    }
    if reads.iter().any(|r| r.unsequenceable) {
        push(
            errors,
            StructuralErrorCode::RecurrenceUnsupportedForm,
            format!(
                "a causal self-read of '{shown}' is reached only through a construct that \
                 evaluates its operand whole — a `makearray` region value, or a \
                 `reshape`/`transpose`/`concat`/`broadcast` operand — so no cell-by-cell sweep \
                 can supply it. A `makearray`'s region order fixes which write WINS, not the \
                 order cells are EVALUATED in (esm-spec §4.3.1.1, §4.3.2); write the recurrence \
                 as one `faq` with the base case as an `ifelse` guard in the body."
            ),
            None,
        );
        return None;
    }
    // The cell frame: the indexed-`faq` LHS's own indices, else the RHS
    // aggregate's.
    let rhs_idx = match rhs.as_ref() {
        crate::Expr::Operator(node) if node.op == "faq" => node.output_idx.as_ref(),
        _ => None,
    };
    let Some(idx_names) = lhs_idx.or(rhs_idx) else {
        push(
            errors,
            StructuralErrorCode::RecurrenceUnsupportedForm,
            format!(
                "the definition of '{shown}' reads '{shown}' at another position, but the equation \
                 declares no cell frame to sweep: its RHS is not a `faq` over the \
                 variable's axes and its LHS is not the indexed-`faq` form \
                 `aggregate{{expr: index({var}, k…)}}` (esm-spec §4.3.1.1)."
            ),
            None,
        );
        return None;
    };
    if idx_names.is_empty() || idx_names.iter().any(|n| n.parse::<i64>().is_ok()) {
        push(
            errors,
            StructuralErrorCode::RecurrenceUnsupportedForm,
            format!(
                "the recurrence definition of '{shown}' has no symbolic output index to fold \
                 along ({idx_names:?}); a literal singleton dimension cannot be a recurrence \
                 axis (esm-spec §4.3.1.1)."
            ),
            None,
        );
        return None;
    }
    let frame_env: HashMap<String, (i64, i64)> = match rhs.as_ref() {
        crate::Expr::Operator(node) if node.op == "faq" => node
            .ranges
            .as_ref()
            .map(|m| {
                m.iter()
                    .filter_map(|(k, spec)| bounds(spec).map(|b| (k.clone(), b)))
                    .collect()
            })
            .unwrap_or_default(),
        _ => HashMap::new(),
    };

    let set_size = |set: &str| {
        let extent = esm_file.index_sets.as_ref()?.get(set)?;
        i64::try_from(crate::initialization::index_set_size(extent)?).ok()
    };
    let written = cell_axes(&equation.lhs, &rhs, shape, &set_size);
    // An indexed left-hand side over known ranges may write some of the array's
    // cells (esm-spec §6.3.1): the recurrence axis is the array's, and the range
    // only says which cells.
    let is_piece = written.is_some();
    let axes = written.unwrap_or_else(|| idx_names.iter().map(|n| CellAxis::own(n)).collect());
    let fold = match classify_self_reads(&reads, var, &axes, &frame_env, None) {
        Ok(fold) => fold,
        Err(defect) => {
            let (message, axis) = recurrence_defect_message(var, &axes, defect, named);
            push(
                errors,
                StructuralErrorCode::RecurrenceNotWellfounded,
                message,
                axis,
            );
            return None;
        }
    };
    // Each axis's range as the validator can resolve it — bounds when an
    // interval or an index set proves them, the authored spec otherwise — so
    // `{from: steps}` and `[1, 4]` over a 4-element `steps` are one frame. The
    // ranges are the frame-declaring `faq`'s: the indexed-`faq` LHS's own when
    // the LHS is that form, else the RHS aggregate's.
    let frame_node = if lhs_idx.is_some() {
        &equation.lhs
    } else {
        rhs.as_ref()
    };
    // Every output index declares a range, and the recurrence axis is a
    // unit-step interval that starts at 1.
    let declared = |n: &String| match frame_node {
        crate::Expr::Operator(node) => node.ranges.as_ref().and_then(|m| m.get(n)),
        _ => None,
    };
    let bad_range = if let Some(n) = idx_names.iter().find(|n| declared(n).is_none()) {
        Some((
            n,
            format!(
                "axis '{n}' of the recurrence definition of '{shown}' has no declared range. \
                 The sweep's order is read off the frame's ranges, so a recurrence declares one \
                 for every output index (esm-spec §4.3.1.1)."
            ),
        ))
    } else {
        fold.axis.filter(|_| !is_piece).and_then(|d| {
            let n = &idx_names[d];
            let defect = recurrence_axis_defect(declared(n)?, esm_file)?;
            Some((n, defect.message(&shown, n)))
        })
    };
    if let Some((axis, message)) = bad_range {
        push(
            errors,
            StructuralErrorCode::RecurrenceNotWellfounded,
            message,
            Some(axis),
        );
        return None;
    }
    let ranges = match frame_node {
        crate::Expr::Operator(node) if node.op == "faq" => node.ranges.as_ref().map(|m| {
            idx_names
                .iter()
                .map(|n| {
                    m.get(n)
                        .map(|spec| match validator_symbol_bounds(spec, esm_file) {
                            Some((lo, hi)) => format!("{lo}..{hi}"),
                            None => serde_json::to_string(spec).unwrap_or_default(),
                        })
                })
                .collect::<Vec<_>>()
        }),
        _ => None,
    };
    Some(RecurrenceFrame {
        idx_names: idx_names.clone(),
        ranges,
        axis: fold.axis,
        same_cell: fold.same_cell,
    })
}

/// The validator's message for a causal self-read that is not well founded,
/// and the recurrence axis it names, if any.
fn recurrence_defect_message<'a>(
    var: &str,
    axes: &'a [CellAxis],
    defect: SelfReadDefect,
    named: &dyn Fn(&str) -> String,
) -> (String, Option<&'a str>) {
    let shown = named(var);
    let sym = |d: usize| axes[d].symbol.as_deref().unwrap_or("1");
    match defect {
        SelfReadDefect::Arity { supplied, axes } => (
            format!(
                "a causal self-read of '{shown}' supplies {supplied} indices but its frame has \
                 {axes} axes; every self-read indexes every axis (esm-spec §4.3.1.1)."
            ),
            None,
        ),
        SelfReadDefect::NotAffine { d } => (
            format!(
                "index {d} of a causal self-read of '{shown}' is not affine in its frame symbol \
                 '{s}'. A self-read names a position RELATIVE to the cell being written \
                 (`{s} - 1`, `{s} - a`, `{s} - a - 2`), which is what makes the recurrence axis \
                 and its direction decidable (esm-spec §4.3.1.1). {}",
                data_lag_guidance(var, sym(d)),
                s = sym(d)
            ),
            None,
        ),
        SelfReadDefect::Coefficient { d, coef } => (
            format!(
                "index {d} of a causal self-read of '{shown}' carries its frame symbol '{}' with \
                 coefficient {coef}, not 1, so it does not name a position relative to the cell \
                 being written (esm-spec §4.3.1.1).",
                sym(d)
            ),
            None,
        ),
        SelfReadDefect::Forward { d } => (
            format!(
                "index {d} of a causal self-read of '{shown}' names the cell being written, or a \
                 later one, on axis '{}'. A causal self-reference reads strictly EARLIER \
                 positions; no sweep order can satisfy a same-cell or forward read (esm-spec \
                 §4.3.1.1).",
                sym(d)
            ),
            Some(sym(d)),
        ),
        SelfReadDefect::MultiAxis { d } => (
            format!(
                "a causal self-read of '{shown}' is offset on more than one axis. A recurrence \
                 folds along exactly ONE axis; every other index must be the bare frame symbol \
                 (esm-spec §4.3.1.1)."
            ),
            Some(sym(d)),
        ),
        SelfReadDefect::SameCell => (
            format!(
                "a causal self-read of '{shown}' is at the same cell on every axis, so it defines \
                 '{shown}' in terms of itself rather than of an earlier position (esm-spec \
                 §4.3.1.1)."
            ),
            None,
        ),
        SelfReadDefect::PeerUnproven { target, d } => (
            format!(
                "the read of '{}' in the definition of '{shown}' — a peer in its recurrence \
                 group — is not provably strictly earlier on axis '{}'. A read of a PEER must be \
                 strictly earlier for every value of its lag (esm-spec §4.3.1.2): unlike a \
                 self-read, whose same-cell values simply have not been published, a \
                 same-position read of another variable would make the result depend on which \
                 member the sweep evaluates first.",
                named(&target),
                sym(d)
            ),
            Some(sym(d)),
        ),
        SelfReadDefect::AxisDisagree { prev, d } => (
            format!(
                "the causal self-reads of '{shown}' disagree on the recurrence axis: one folds \
                 along '{}' and another along '{}'. A definition folds along exactly one axis \
                 (esm-spec §4.3.1.1).",
                sym(prev),
                sym(d)
            ),
            Some(sym(d)),
        ),
        // The validator is never handed a member axis.
        SelfReadDefect::MemberSelect { d, hi } => (
            format!(
                "a read of the stacked recurrence group '{shown}' does not select a member with a \
                 constant in 1..{hi} on axis '{}' (esm-spec §4.3.1.2).",
                sym(d)
            ),
            Some(sym(d)),
        ),
    }
}

/// Every member of a recurrence group must sweep the same frame along the same
/// axis (esm-spec §4.3.1.2). Compared against the group's first member, in
/// equation order, that has a recurrence axis, and reported at the first member
/// that disagrees. A member
/// whose own check already failed has no frame and is skipped: one diagnosis
/// per defect.
fn check_recurrence_group_frames(
    groups: &[std::collections::BTreeSet<String>],
    frames: &[(usize, &str, RecurrenceFrame)],
    model_path: &str,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    for g in groups {
        let in_group: Vec<&(usize, &str, RecurrenceFrame)> =
            frames.iter().filter(|(_, v, _)| g.contains(*v)).collect();
        // The frame of reference: the first member, in equation order, that
        // folds along an axis.
        let Some(reference) = in_group.iter().find(|(_, _, f)| f.axis.is_some()) else {
            continue;
        };
        let (first_var, first) = (reference.1, &reference.2);
        if let Some((eq_idx, var, frame)) = in_group
            .iter()
            .map(|x| (x.0, x.1, &x.2))
            .find(|(_, _, f)| !f.same_frame(first))
        {
            let (shown, first_shown) = (named(var), named(first_var));
            let what = if frame.idx_names != first.idx_names {
                format!(
                    "its output indices {:?} differ from {:?}",
                    frame.idx_names, first.idx_names
                )
            } else if frame.ranges != first.ranges {
                "its ranges differ".to_string()
            } else {
                format!(
                    "it folds along '{}' where '{first_shown}' folds along '{}'",
                    frame.idx_names[frame.axis.unwrap_or(0)],
                    first.idx_names[first.axis.unwrap_or(0)]
                )
            };
            errors.push(StructuralError {
                path: format!("{model_path}/equations/{eq_idx}/rhs"),
                code: StructuralErrorCode::RecurrenceGroupAxisMismatch,
                message: format!(
                    "'{shown}' and '{first_shown}' read each other as a recurrence group, but \
                     '{shown}' does not sweep the same frame: {what}. Every member of a group \
                     shares one cell frame — the same `output_idx`, the same ranges — and one \
                     recurrence axis (esm-spec §4.3.1.2)."
                ),
                details: serde_json::json!({
                    "variable": var,
                    "group": g,
                }),
            });
            continue;
        }
        // Rule 1: the same-cell reads between members must admit an order.
        let edges: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
            in_group
                .iter()
                .map(|(_, v, f)| (v.to_string(), f.same_cell.iter().cloned().collect()))
                .collect();
        if let Some(cycle) = crate::classification::first_observed_cycle(&edges) {
            let (eq_idx, var) = in_group
                .iter()
                .find(|(_, v, _)| cycle.iter().any(|c| c == v))
                .map(|(i, v, _)| (*i, *v))
                .expect("a cycle is among the group's members");
            errors.push(StructuralError {
                path: format!("{model_path}/equations/{eq_idx}/rhs"),
                code: StructuralErrorCode::RecurrenceNotWellfounded,
                message: format!(
                    "the members of a recurrence group read one another at the cell being \
                     written in a cycle ({}), so no order within the cell satisfies them. Reads \
                     between members at the same position must be acyclic (esm-spec §4.3.1.2 \
                     rule 1); break the cycle with a read at an earlier position.",
                    cycle
                        .iter()
                        .map(|name| named(name))
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ),
                details: serde_json::json!({ "variable": var, "cycle": cycle }),
            });
        }
    }
}

/// What a recurrence definition sweeps over: its output indices, their
/// authored ranges (when the RHS is the `faq` that declares them), and the
/// recurrence axis. Every member of a §4.3.1.2 recurrence group must agree on
/// all three (`recurrence_group_axis_mismatch`).
#[derive(Debug)]
struct RecurrenceFrame {
    idx_names: Vec<String>,
    ranges: Option<Vec<Option<String>>>,
    /// `None` for a member whose every causal read is a same-cell peer read.
    axis: Option<usize>,
    /// The peers this member reads at the cell being written (esm-spec
    /// §4.3.1.2 rule 1): the within-cell order the group must be able to take.
    same_cell: Vec<String>,
}

impl RecurrenceFrame {
    /// Whether two members sweep one frame: the same indices, the same
    /// ranges, and — where both fold along an axis — the same axis.
    fn same_frame(&self, other: &RecurrenceFrame) -> bool {
        self.idx_names == other.idx_names
            && self.ranges == other.ranges
            && match (self.axis, other.axis) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

// ---------------------------------------------------------------------------
// Observed dependency cycles — esm-spec §4.9.6
// ---------------------------------------------------------------------------

/// The model's recurrence CANDIDATES: array-shaped unknowns whose own defining
/// RHS reads them back through at least one `index` (esm-spec §4.3.1.1).
///
/// This is the predicate CONFORMANCE_SPEC §5.19.5 requires every check that
/// would otherwise fire on the self-edge to be exempted by — *candidacy*, not
/// the well-foundedness verdict. Gating on the verdict would let the cycle
/// check fire on an ill-founded self-read and collapse the document to one
/// cycle error, giving back exactly the named `recurrence_*` diagnosis the
/// construct exists to produce. Gating on "is this a self-edge at all" is the
/// mirror-image mistake and is just as wrong: it would swallow a scalar
/// `x ~ x + 1` and a bare `s ~ s + 1`, which have no axis to fold along and can
/// never be recurrences, and drop the cycle error they must keep getting.
fn recurrence_candidate_vars(
    model: &crate::Model,
    operators: &crate::operator_refs::OperatorRegistry,
) -> HashSet<String> {
    recurrence_candidate_vars_of_parts(&model.variables, &model.equations, operators)
}

/// [`recurrence_candidate_vars`] over a model node's raw parts, for the
/// document-wide `circular_dependency` graph, which holds a subsystem as its
/// `variables` and `equations` rather than as a whole [`crate::Model`].
fn recurrence_candidate_vars_of_parts(
    variables: &indexmap::IndexMap<String, crate::ModelVariable>,
    equations: &[crate::Equation],
    operators: &crate::operator_refs::OperatorRegistry,
) -> HashSet<String> {
    let array_shaped: HashSet<&str> = variables
        .iter()
        .filter(|(_, v)| v.shape.as_ref().is_some_and(|s| !s.is_empty()))
        .map(|(n, _)| n.as_str())
        .collect();
    let mut out = HashSet::new();
    for equation in equations {
        let Some((var, _)) = recurrence_lhs_target(&equation.lhs) else {
            continue;
        };
        if array_shaped.contains(var) && has_index_self_read(&equation.rhs, var, operators) {
            out.insert(var.to_string());
        }
    }
    out
}

/// Does `expr` gather `var` through at least one `index` node — the second half
/// of the §4.3.1.1 candidacy predicate?
///
/// Deliberately its own walk rather than a call into
/// [`crate::causal_self_read::collect_self_reads`], because THE TWO WALKS MUST SEE THE SAME
/// TREE. The edge set of the cycle graph comes from [`collect_bare_symbols`],
/// which descends the canonical child set (`ExpressionNode::for_each_child` —
/// esm-spec §4.9.5 requires every Expression-valued field, `bindings` and
/// `axes` included). `collect_self_reads` descends the smaller set
/// the recurrence LOWERING has to reason about, and says so: it skips
/// `bindings` on the stated grounds that five bindings mirror that field set
/// and §5.19.5 is exact agreement. Where the two disagree, a self-read is
/// visible as an EDGE and invisible as a CANDIDATE — and a legal recurrence is
/// reported as a cycle of length one.
///
/// That gap is reachable, not theoretical. `apply_expression_template` carries
/// its call-site arguments in `bindings`, and from `esm: 0.9.0` a reference is
/// preserved uninlined (§9.6.4 rule 2), so a self-read bound to a template
/// parameter — `twice(v = s[k-1])`, which is
/// `tests/fixtures/recurrence/09_recurrence_through_expression_template.esm` —
/// reaches the validator still wrapped. Widening the WALK rather than the RULE
/// is what keeps this faithful: the exemption is still "an array-shaped unknown
/// with at least one `index` self-read in its own defining RHS", still gated on
/// CANDIDACY and never on the well-foundedness verdict (CONFORMANCE_SPEC
/// §5.19.5), and still narrower than "reads its own name" — a bare
/// `s ~ s + 1` has no `index` read anywhere and stays a cycle of length one.
/// Narrowing the EDGE walk instead would be wrong: a template binding naming a
/// DIFFERENT observed is a real dependency once the application expands.
/// Python resolves this the same way, for the same reason.
///
/// The walk sees through operator references as the expansion would put the
/// bodies there (esm-spec §4.9.6, "the two walks must see the same tree"):
/// a body that reads `var` as an `index` base, free or through a parameter
/// bound to `var`, is such a read, each body analysed once
/// ([`crate::operator_refs::DefinitionReads::index_bases`]).
fn has_index_self_read(
    expr: &crate::Expr,
    var: &str,
    operators: &crate::operator_refs::OperatorRegistry,
) -> bool {
    index_read_through(expr, var, operators, false)
}

/// [`has_index_self_read`] and [`has_offset_index_read`]: an `index` read of
/// `var` in `expr` or in a body its references reach; `offset` asks for one
/// with a subscript that is not a bare name.
fn index_read_through(
    expr: &crate::Expr,
    var: &str,
    operators: &crate::operator_refs::OperatorRegistry,
    offset: bool,
) -> bool {
    let crate::Expr::Operator(node) = expr else {
        return false;
    };
    if node.op == "index"
        && matches!(node.args.first(), Some(crate::Expr::Variable(v)) if v == var)
        && (!offset
            || node.args[1..]
                .iter()
                .any(|a| !matches!(a, crate::Expr::Variable(_))))
    {
        return true;
    }
    if let Some(r) = crate::operator_refs::reference_node(node)
        && let Some(d) = operators.resolve(&r)
    {
        let reads = d.reads(operators);
        let bases = if offset {
            &reads.offset_index_bases
        } else {
            &reads.index_bases
        };
        let through_body = bases.iter().any(|b| {
            if d.params.contains(b) {
                matches!(r.binding(b), Some(crate::Expr::Variable(v)) if v == var)
            } else {
                b == var
            }
        });
        if through_body {
            return true;
        }
    }
    node.any_child(&mut |child| index_read_through(child, var, operators, offset))
}

/// The observeds each observed's defining RHS names, as a sorted adjacency map.
///
/// Sorted (`BTreeMap`/`BTreeSet`) rather than hashed because the cycle the
/// diagnostic NAMES is chosen by the traversal order, and a `HashMap` would
/// hand a different member of the same cycle to two runs of the same binary.
/// Binder symbols are subtracted first, so a `faq` range key that
/// happens to share a name with an observed does not manufacture an edge.
///
/// An operator reference in a definition also reads, at its site, the names
/// its definition's body reads free (esm-spec §9.6.4 rule 2), read through
/// `operators` ([`crate::operator_refs::DefinitionReads::free`]).
fn observed_dependency_graph(
    class: &crate::classification::Classification,
    candidates: &HashSet<String>,
    groups: &[std::collections::BTreeSet<String>],
    operators: &crate::operator_refs::OperatorRegistry,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let observed: HashSet<&str> = class.observed_unknowns.iter().map(String::as_str).collect();
    class
        .observed_definitions
        .iter()
        .map(|(name, rhs)| {
            // Dotted names too: a flattened system's own observeds are
            // qualified (`M.a`), and keeping only this model's observeds below
            // leaves out a scoped reference to another component.
            let mut deps: std::collections::BTreeSet<String> = referenced_names(rhs, operators)
                .into_iter()
                .filter(|s| observed.contains(s.as_str()))
                .collect();
            // esm-spec §4.3.1.1: a well-founded causal self-read is an ORDERING
            // within one variable, not a dependency between two, so `V → V` is
            // dropped from this graph — for a CANDIDATE, and only for one.
            if candidates.contains(name) {
                deps.remove(name);
            }
            // esm-spec §4.3.1.2: the edges INSIDE a recurrence group candidate
            // are orderings along the group's shared axis, exactly as a
            // candidate's self-edge is — dropped on CANDIDACY, with the
            // well-foundedness verdict left to `check_recurrence_equation`.
            if let Some(g) = groups.iter().find(|g| g.contains(name)) {
                deps.retain(|d| !g.contains(d));
            }
            (name.clone(), deps)
        })
        .collect()
}

/// Does `expr` gather `var` through an `index` with at least one argument that
/// is not a bare name — a read that could be offset along an axis?
fn has_offset_index_read(
    expr: &crate::Expr,
    var: &str,
    operators: &crate::operator_refs::OperatorRegistry,
) -> bool {
    index_read_through(expr, var, operators, true)
}

/// The recurrence GROUP candidates of one model node (esm-spec §4.3.1.2): each
/// strongly connected component of two or more observeds, in the dependency
/// graph with every recurrence candidate's self-edge already dropped, whose
/// members are all array-shaped and whose every internal edge is carried by at
/// least one `index` read.
///
/// Like a single recurrence's candidacy, this is the predicate the cycle
/// exemption is gated on, never the well-foundedness verdict (CONFORMANCE_SPEC
/// §5.19.5): a group with an ill-founded read is still a candidate, so it
/// reaches the named `recurrence_*` diagnosis instead of collapsing to
/// `observed_cycle`. A component with a scalar member, or an internal edge
/// that is only a bare read, is no candidate and stays a cycle.
pub(crate) fn recurrence_groups_of_parts(
    variables: &indexmap::IndexMap<String, crate::ModelVariable>,
    equations: &[crate::Equation],
) -> Vec<std::collections::BTreeSet<String>> {
    recurrence_groups_in(variables, equations, &Default::default())
}

/// [`recurrence_groups_of_parts`], the equations' operator references read
/// through `operators` (their top-level component's registry).
fn recurrence_groups_in(
    variables: &indexmap::IndexMap<String, crate::ModelVariable>,
    equations: &[crate::Equation],
    operators: &crate::operator_refs::OperatorRegistry,
) -> Vec<std::collections::BTreeSet<String>> {
    let class = crate::classification::Classification::from_parts(variables, equations);
    if class.observed_definitions.len() < 2 {
        return Vec::new();
    }
    let candidates = recurrence_candidate_vars_of_parts(variables, equations, operators);
    let deps = observed_dependency_graph(&class, &candidates, &[], operators);
    let array_shaped = |n: &str| {
        variables
            .get(n)
            .is_some_and(|v| v.shape.as_ref().is_some_and(|s| !s.is_empty()))
    };
    crate::classification::observed_sccs(&deps)
        .into_iter()
        .filter(|scc| {
            // At least one read inside the component must be OFFSET — not a
            // plain gather whose every index is a bare name. A cycle closed by
            // same-cell gathers alone has no axis to fold along, exactly as a
            // bare `s ~ s + 1` has none, and stays an `observed_cycle`.
            scc.iter().any(|u| {
                class
                    .observed_definitions
                    .get(u)
                    .is_some_and(|rhs| scc.iter().any(|v| has_offset_index_read(rhs, v, operators)))
            }) && scc.iter().all(|m| array_shaped(m))
                && scc.iter().all(|u| {
                    let Some(rhs) = class.observed_definitions.get(u) else {
                        return false;
                    };
                    deps.get(u).is_none_or(|succ| {
                        succ.iter()
                            .filter(|v| *v != u && scc.contains(*v))
                            .all(|v| has_index_self_read(rhs, v, operators))
                    })
                })
        })
        .collect()
}

/// Reject a dependency cycle among a model's observed unknowns
/// (esm-spec §4.9.6; issue #181).
///
/// An observed is *defined* by its equation's RHS, so the definitions induce a
/// dependency graph over the observed names, and a cycle in it means no
/// evaluation order satisfies every definition. That is decidable from the
/// equations alone — no shapes, no values, no solver — which is why it is a
/// hard error here rather than a surprise at build time. Before this check,
/// `esm validate` accepted a cyclic document and the build reported
/// `E_TREEWALK_UNBOUND_NAME` against whichever name its walk reached first
/// *after* the cycle, which is generally an innocent one.
///
/// One cycle is reported per model (the first the sorted DFS closes), like
/// [`check_circular_dependencies_in_models`]: a second cycle is usually the
/// same defect seen from another entry point, and the author fixes them one at
/// a time anyway.
fn check_observed_dependency_cycle(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
    class: &crate::classification::Classification,
    operators: &crate::operator_refs::OperatorRegistry,
    errors: &mut Vec<StructuralError>,
) {
    if class.observed_definitions.is_empty() {
        return;
    }
    let candidates = recurrence_candidate_vars(model, operators);
    let groups = recurrence_groups_in(&model.variables, &model.equations, operators);
    let deps = observed_dependency_graph(class, &candidates, &groups, operators);

    if let Some(cycle) = crate::classification::first_observed_cycle(&deps) {
        errors.push(StructuralError {
            path: format!("/models/{}", pointer_token(model_name)),
            code: StructuralErrorCode::ObservedCycle,
            message: format!(
                "Observed dependency cycle: {}. Each of these observed variables is defined \
                 in terms of the next, so no evaluation order satisfies every definition \
                 (esm-spec §4.9.6). Break the cycle by splitting one observed into a \
                 pre-value and a post-value.",
                cycle
                    .iter()
                    .map(|name| message_name(esm_file, model_name, name))
                    .collect::<Vec<_>>()
                    .join(" -> ")
            ),
            details: serde_json::json!({
                "cycle": cycle,
                "dependency_type": "observed_definitions",
            }),
        });
    }
}

/// Reject a BARE array-level expression whose operand carries an index set the
/// result does not (esm-spec §4.3.4; issue #100).
///
/// A **bare** array-level expression is one written over whole arrays with no
/// explicit index symbols — `D(dp) ~ w2 * z1`, `p3 ~ w2 * z1` — as opposed to
/// the `faq` spelling, where the author names the axes and there is
/// nothing to infer. Its operands align by index-set NAME: an operand declared
/// over a SUBSET of the result's index sets broadcasts along the ones it is
/// missing (a `[lat]` operand replicates along `lon` and `lev` in a
/// `[lon,lat,lev]` result), and axis ORDER is immaterial (a `[lat,lon]` operand
/// transposes). An operand carrying an index set the result does NOT have has
/// no axis to align to and no defensible value to take.
///
/// Both shapes are declared, so the check is static. It is deliberately
/// CONSERVATIVE: it fires only where both the result and the operand carry
/// declared, non-repeating index-set names, and it descends only through
/// ELEMENTWISE operators. Anonymous shapes (the results of `reshape` /
/// `transpose` / `concat` / `makearray` / literal arrays) keep the positional
/// `broadcast` convention of §4.3.4 and are not checked here.
fn validate_array_broadcast_shapes(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
    errors: &mut Vec<StructuralError>,
) {
    let model_path = format!("/models/{}", pointer_token(model_name));
    let declared_axes: HashMap<&str, &Vec<String>> = model
        .variables
        .iter()
        .filter_map(|(name, var)| {
            var.shape
                .as_ref()
                .filter(|s| !s.is_empty())
                .map(|s| (name.as_str(), s))
        })
        .collect();
    if declared_axes.is_empty() {
        return;
    }

    // Equations whose LHS names a whole array: `D(var) ~ rhs` and `var ~ rhs`.
    // An INDEXED LHS (`D(var[i]) ~ …`) is a per-cell equation whose RHS axes are
    // the author's to spell, so it is left alone.
    for (eq_idx, equation) in model.equations.iter().enumerate() {
        let Some(target) = whole_array_lhs_target(&equation.lhs) else {
            continue;
        };
        check_operand_axes(
            &equation.rhs,
            target,
            &declared_axes,
            &|name| message_name(esm_file, model_name, name),
            &format!("{model_path}/equations/{eq_idx}/rhs"),
            errors,
        );
    }

    // An OBSERVED unknown's defining expression is an equation with a
    // bare-variable LHS, already covered by the equation loop above: its
    // `check_operand_axes` target is the LHS variable, which is exactly this
    // check. esm 1.0.0 leaves nothing array-shaped on the variable itself.
}

/// Refuse a definition, a `D(u)` right-hand side or a solved initial
/// condition that does not cover the unknown's declared shape
/// ([`crate::shape_cover`]). An axis without a load-time extent is
/// checked at flatten.
fn validate_declared_shape_cover(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
    operators: &crate::operator_refs::OperatorRegistry,
    errors: &mut Vec<StructuralError>,
) {
    use crate::shape_cover::{Target, mismatch};
    let model_path = format!("/models/{}", pointer_token(model_name));
    let instances = crate::operator_refs::Instances::new(operators.clone());
    let extents = LoadTimeExtents::of(esm_file);
    let size = |set: &str| extents.extent(set).and_then(|n| i64::try_from(n).ok());
    for (eq_idx, equation) in model.equations.iter().enumerate() {
        let (name, side, rhs, target) =
            if let Some(name) = crate::initialization::ic_name(&equation.lhs) {
                (name, "rhs", &equation.rhs, Target::Initial)
            } else if let Some(name) = crate::initialization::ic_name(&equation.rhs) {
                (name, "lhs", &equation.lhs, Target::Initial)
            } else if let Some(name) = whole_array_lhs_target(&equation.lhs) {
                (name, "rhs", &equation.rhs, Target::Whole)
            } else {
                continue;
            };
        let Some(shape) = model.variables.get(name).and_then(|v| v.shape.as_deref()) else {
            continue;
        };
        if let Some(found) = mismatch(rhs, shape, target, &size, &instances) {
            let shown = message_name(esm_file, model_name, name);
            errors.push(StructuralError {
                path: format!("{model_path}/equations/{eq_idx}/{side}"),
                code: StructuralErrorCode::ArrayShapeMismatch,
                message: found.message(&shown, shape, target),
                details: serde_json::json!({
                    "variable": name,
                    "result_shape": shape,
                    "declared_extents": found.declared,
                    "covered": found.covered,
                }),
            });
        }
    }
}

/// The whole-array variable an equation LHS defines: `D(var, t)` or a bare
/// `var`. `None` for an indexed / aggregate / expression LHS.
fn whole_array_lhs_target(lhs: &crate::Expr) -> Option<&str> {
    match lhs {
        crate::Expr::Variable(name) => Some(name.as_str()),
        crate::Expr::Operator(node) if node.op == "D" => match node.args.first() {
            Some(crate::Expr::Variable(name)) => Some(name.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// Report every operand of the bare array-level expression `expr` whose
/// declared index sets are not a subset of `target`'s. See
/// [`validate_array_broadcast_shapes`] for the rule and its deliberate limits.
fn check_operand_axes(
    expr: &crate::Expr,
    target: &str,
    declared_axes: &HashMap<&str, &Vec<String>>,
    named: &dyn Fn(&str) -> String,
    path: &str,
    errors: &mut Vec<StructuralError>,
) {
    let Some(target_axes) = declared_axes.get(target) else {
        return;
    };
    // A repeated axis name gives no unambiguous position to align to; the
    // runtime keeps the positional lowering there, so do not reject it here.
    if (1..target_axes.len()).any(|d| target_axes[..d].contains(&target_axes[d])) {
        return;
    }
    let mut operands: Vec<&str> = Vec::new();
    collect_bare_array_operands(expr, declared_axes, &mut operands);
    for operand in operands {
        let Some(operand_axes) = declared_axes.get(operand) else {
            continue;
        };
        for axis in operand_axes.iter() {
            if target_axes.contains(axis) {
                continue;
            }
            let shown = named(target);
            errors.push(StructuralError {
                path: path.to_string(),
                code: StructuralErrorCode::ArrayShapeMismatch,
                message: format!(
                    "Operand '{}' of the array-level expression for '{shown}' is \
                     declared over index set '{axis}', which '{shown}' is not shaped over",
                    named(operand)
                ),
                details: serde_json::json!({
                    "variable": target,
                    "operand": operand,
                    "operand_shape": operand_axes,
                    "result_shape": target_axes,
                    "missing_index_set": axis,
                }),
            });
            break;
        }
    }
}

/// Collect the declared array-shaped variables an expression references in BARE
/// (whole-array, elementwise) position.
///
/// The descent enters only ELEMENTWISE nodes
/// ([`crate::op_registry::is_elementwise_node`]) — arithmetic, the elementary
/// functions, the conditionals, and a `broadcast` whose `fn` names one of them
/// — because those are the only ones for which "corresponding elements" is
/// what the expression means. Every other op consumes its operands whole under
/// its own contract: a `faq` and a `makearray` name their axes, an
/// `index` gathers, and the shape ops restructure.
/// This mirrors the descent the array-runtime lowering uses when it wraps
/// leaves in per-cell gathers
/// (`simulate_array::compile::collect_wrapped_array_leaves`) — the two must
/// agree on WHICH references the alignment rule governs.
fn collect_bare_array_operands<'a>(
    expr: &'a crate::Expr,
    declared_axes: &HashMap<&str, &Vec<String>>,
    out: &mut Vec<&'a str>,
) {
    match expr {
        crate::Expr::Variable(name) if declared_axes.contains_key(name.as_str()) => {
            out.push(name.as_str());
        }
        crate::Expr::Operator(node) => {
            if !crate::op_registry::is_elementwise_node(node) {
                return;
            }
            node.for_each_child(&mut |child| {
                collect_bare_array_operands(child, declared_axes, out)
            });
        }
        _ => {}
    }
}

/// `faq_bare_array_operand` (esm-spec §4.3.1 "Shaped variables inside a
/// `faq`", issue #441): every `faq` node in `expr` whose `expr` or `filter`
/// reads a variable declared with a non-empty `shape` by BARE name in an
/// elementwise position, reported at `path`.
///
/// A `faq` names its axes by its range symbols, and an elementwise operator
/// inside its body is evaluated once per index tuple, so a whole array there
/// has no defined meaning: nothing says WHICH of the node's symbols its axes
/// are. Every evaluator nonetheless gave it one, and they disagreed. Rust's
/// per-cell reference aligned an array-valued `filter` to the output box by
/// position and treated a rank mismatch as "keep the term", so with two
/// output indices the filter was silently ignored; Python's whole-box tiers
/// let numpy broadcasting align the array's axis with the LAST box axis, which
/// is a different symbol whenever the extents coincide; the tape refused it.
/// The document has to say which index it means, `index(a_val, i)`, and a
/// document that says so cannot silently mean the wrong one.
///
/// The descent is the one [`collect_bare_array_operands`] uses (elementwise
/// operators only): a shaped variable consumed whole by its own operator
/// contract (an `index` base, a nested `faq`, a shape op) is not a per-tuple
/// read. A name bound as a loop
/// symbol by this node or an enclosing one shadows the declaration and is not
/// a variable read. Nested `faq` nodes are checked in their own right.
///
/// An operator reference is opaque to this walk: an array bound to one of
/// its parameters is not a bare read here (a definition's parameter may be
/// read whole, esm-spec §9.6.11). `named` spells a variable
/// in the message: `validate` qualifies it, and the build's model already
/// carries the names it reports.
///
/// `expr` is an equation's right-hand side and `lhs` its left-hand side. A
/// variable an observed or recurrence definition's left-hand side names is
/// skipped: a bare read of the variable such an equation defines is a causal
/// self-reference read whole, which `recurrence_not_wellfounded` (esm-spec
/// §4.3.1.1) or `observed_cycle` already reports, and one defect is reported
/// once. A derivative left-hand side — `D(y)`, or the array-equation
/// `faq[i](D(y[i]))` — skips nothing: no other check reports
/// `D(y) ~ faq(… y …)`.
pub(crate) fn faq_bare_array_operand_errors(
    lhs: &crate::Expr,
    expr: &crate::Expr,
    path: &str,
    var_shapes: &HashMap<String, Vec<String>>,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    let mut defined = HashSet::new();
    fn holds_derivative(e: &crate::Expr) -> bool {
        let crate::Expr::Operator(n) = e else {
            return false;
        };
        let mut found = n.op == "D";
        n.for_each_child(&mut |c| found = found || holds_derivative(c));
        found
    }
    if !holds_derivative(lhs) {
        collect_variable_refs(lhs, &mut defined);
    }
    // A VIEW over `var_shapes` minus `defined`, not a map rebuilt from it:
    // this runs once per equation, and copying every variable's shape into a
    // fresh map each time is O(equations x variables) over the document, for
    // a walk that reads only the few variables the equation names.
    let declared_axes = DeclaredAxes {
        shapes: var_shapes,
        defined: &defined,
    };
    let mut bound: Vec<String> = Vec::new();
    let mut visited = HashMap::new();
    let walk = BareWalk {
        path,
        declared_axes: &declared_axes,
        named,
    };
    walk.faq_operands(expr, &mut bound, &mut visited, errors);
}

/// The shaped variables a [`faq_bare_array_operand_errors`] walk checks: every
/// declared variable with a non-empty shape, except those the equation defines.
struct DeclaredAxes<'a> {
    shapes: &'a HashMap<String, Vec<String>>,
    defined: &'a HashSet<String>,
}

impl<'a> DeclaredAxes<'a> {
    fn get(&self, name: &str) -> Option<&'a Vec<String>> {
        self.shapes
            .get(name)
            .filter(|s| !s.is_empty() && !self.defined.contains(name))
    }

    fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

/// One [`faq_bare_array_operand_errors`] walk's fixed inputs.
struct BareWalk<'a> {
    path: &'a str,
    declared_axes: &'a DeclaredAxes<'a>,
    /// How a message names a variable.
    named: &'a dyn Fn(&str) -> String,
}

impl BareWalk<'_> {
    /// Whether the walk does not enter `node`: an operator reference, which
    /// is opaque to it (see [`faq_bare_array_operand_errors`]).
    fn is_opaque(&self, node: &crate::types::ExpressionNode) -> bool {
        node.op == crate::operator_refs::APPLY_OP
    }
}

/// The walk is DAG-safe: a node shared by many parents (a lifted or folded
/// chain on the build's expanded model) is visited once per distinct
/// loop-symbol scope, not once per path.
impl BareWalk<'_> {
    fn faq_operands(
        &self,
        expr: &crate::Expr,
        bound: &mut Vec<String>,
        visited: &mut HashMap<*const crate::types::ExpressionNode, Vec<Vec<String>>>,
        errors: &mut Vec<StructuralError>,
    ) {
        let (path, declared_axes) = (self.path, self.declared_axes);
        let crate::Expr::Operator(node) = expr else {
            return;
        };
        if self.is_opaque(node) {
            return;
        }
        let scopes = visited.entry(std::sync::Arc::as_ptr(node)).or_default();
        if scopes.iter().any(|s| s == bound) {
            return;
        }
        scopes.push(bound.clone());
        let is_faq = crate::faq::is_faq_op(&node.op);
        let pushed = if is_faq {
            let before = bound.len();
            node.for_each_binder(Binders::ALL, |n| bound.push(n.to_string()));
            bound.len() - before
        } else {
            0
        };
        if is_faq {
            for (field, part) in [
                ("expr", node.expr.as_deref()),
                ("filter", node.filter.as_deref()),
            ] {
                let Some(part) = part else { continue };
                let mut operands: Vec<&str> = Vec::new();
                self.collect_operands(part, &mut HashSet::new(), &mut operands);
                let mut seen: HashSet<&str> = HashSet::new();
                for operand in operands {
                    if bound.iter().any(|b| b == operand) || !seen.insert(operand) {
                        continue;
                    }
                    let Some(axes) = declared_axes.get(operand) else {
                        continue;
                    };
                    let syms: Vec<String> = node
                        .ranges
                        .as_ref()
                        .map(|r| {
                            let mut k: Vec<&String> = r.keys().collect();
                            k.sort();
                            k.into_iter().cloned().collect()
                        })
                        .unwrap_or_default();
                    errors.push(StructuralError {
                        path: path.to_string(),
                        code: StructuralErrorCode::FaqBareArrayOperand,
                        message: format!(
                            "faq `{field}` reads '{}', declared over [{}], by bare name. A \
                         faq names its axes by its range symbols ({}), and its `{field}` is \
                         evaluated once per index tuple, so a whole array there does not say \
                         which symbol each of its axes is. Read it through `index`, e.g. \
                         index({operand}, <symbol>…) (esm-spec §4.3.1)",
                            (self.named)(operand),
                            axes.join(", "),
                            if syms.is_empty() {
                                "none".to_string()
                            } else {
                                syms.join(", ")
                            },
                        ),
                        details: serde_json::json!({
                            "field": field,
                            "variable": operand,
                            "shape": axes,
                        }),
                    });
                }
            }
        }
        node.for_each_child(&mut |child| {
            self.faq_operands(child, bound, visited, errors);
        });
        bound.truncate(bound.len() - pushed);
    }

    /// [`collect_bare_array_operands`], visiting each shared node once and not
    /// entering an opaque application.
    fn collect_operands<'e>(
        &self,
        expr: &'e crate::Expr,
        seen: &mut HashSet<*const crate::types::ExpressionNode>,
        out: &mut Vec<&'e str>,
    ) {
        match expr {
            crate::Expr::Variable(name) if self.declared_axes.contains_key(name.as_str()) => {
                out.push(name.as_str());
            }
            crate::Expr::Operator(node) => {
                if !crate::op_registry::is_elementwise_node(node)
                    || self.is_opaque(node)
                    || !seen.insert(std::sync::Arc::as_ptr(node))
                {
                    return;
                }
                node.for_each_child(&mut |child| self.collect_operands(child, seen, out));
            }
            _ => {}
        }
    }
}

/// Every variable's index-set axes as the build sees them: the declared
/// `shape`, or, for a variable declared without one, the shape its defining
/// (bare left-hand side) equation infers. The inference is Julia's
/// `promote_downstream_shapes` (`shape_promotion.jl`) and Python's
/// `_promoted_axes`: a `faq` / `makearray` over named ranges has its output
/// axes' index sets, one over inline `[1, n]` ranges has anonymous axes, an
/// `index` gather and a geometry kernel are scalar, and every other op
/// spans the union of its operands' index sets, in order of first appearance
/// (esm-spec §4.3.4), so operands over disjoint sets span their outer product. The
/// definitions are inferred in dependency order
/// ([`dependency_first_order`]), each after every definition it reads, so a
/// definition is never inferred from operands not yet inferred, whatever the
/// order of the equations; one on a cycle of definitions is then retried
/// until nothing changes. A variable declared `shape: []` is a scalar and
/// never inferred.
pub(crate) fn promoted_var_shapes(model: &crate::Model) -> HashMap<String, Vec<String>> {
    let mut shapes: HashMap<String, Vec<String>> = HashMap::new();
    let mut declared_scalar: HashSet<&str> = HashSet::new();
    for (name, var) in &model.variables {
        match &var.shape {
            Some(s) if s.is_empty() => {
                declared_scalar.insert(name.as_str());
            }
            Some(s) => {
                shapes.insert(name.clone(), s.clone());
            }
            None => {}
        }
    }
    let open: Vec<(&str, &crate::Expr)> = model
        .equations
        .iter()
        .filter_map(|eq| match &eq.lhs {
            crate::Expr::Variable(n) => Some((n.as_str(), &eq.rhs)),
            _ => None,
        })
        .filter(|(n, _)| !shapes.contains_key(*n) && !declared_scalar.contains(n))
        .collect();
    for (name, rhs) in &open {
        if let Some(axes) = inline_producer_axes(rhs, name) {
            shapes.insert((*name).to_string(), axes);
        }
    }
    let def_of: HashMap<&str, usize> = open
        .iter()
        .enumerate()
        .rev()
        .map(|(i, (n, _))| (*n, i))
        .collect();
    let deps: Vec<Vec<usize>> = open
        .iter()
        .map(|(_, rhs)| {
            let mut out = Vec::new();
            for_each_variable(rhs, &mut |n| out.extend(def_of.get(n).copied()));
            out
        })
        .collect();
    for i in dependency_first_order(&deps) {
        let (name, rhs) = open[i];
        if shapes.contains_key(name) {
            continue;
        }
        let inferred = infer_expr_axes(rhs, &shapes, &mut HashMap::new());
        if !inferred.is_empty() {
            shapes.insert(name.to_string(), inferred);
        }
    }
    // Only a definition on a cycle can still be open with an operand shaped.
    loop {
        let mut changed = false;
        for (name, rhs) in &open {
            if shapes.contains_key(*name) {
                continue;
            }
            let inferred = infer_expr_axes(rhs, &shapes, &mut HashMap::new());
            if !inferred.is_empty() {
                shapes.insert((*name).to_string(), inferred);
                changed = true;
            }
        }
        if !changed {
            return shapes;
        }
    }
}

/// An order of `deps.len()` definitions in which each comes after every
/// definition it reads: `deps[i]` lists, by position, the definitions
/// definition `i` reads. Otherwise in the order given, each definition's
/// unplaced dependencies pulled ahead of it. On a cycle, the definition the
/// walk enters first comes after the others, which read it before it is
/// placed. Iterative, so a long chain of definitions does not deepen the
/// stack.
///
/// The shape inferences that resolve a definition from the shapes of the
/// names it reads ([`promoted_var_shapes`],
/// [`crate::elementwise_lift::plan_elementwise_lift`]) visit definitions in
/// this order, so what they infer does not depend on the order of the
/// equations.
pub(crate) fn dependency_first_order(deps: &[Vec<usize>]) -> Vec<usize> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let mut mark = vec![Mark::New; deps.len()];
    let mut order = Vec::with_capacity(deps.len());
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for root in 0..deps.len() {
        if mark[root] != Mark::New {
            continue;
        }
        mark[root] = Mark::Open;
        stack.push((root, 0));
        while let Some(top) = stack.last_mut() {
            let (v, next) = *top;
            match deps[v].get(next) {
                Some(&w) => {
                    top.1 += 1;
                    if mark[w] == Mark::New {
                        mark[w] = Mark::Open;
                        stack.push((w, 0));
                    }
                }
                None => {
                    mark[v] = Mark::Done;
                    order.push(v);
                    stack.pop();
                }
            }
        }
    }
    order
}

/// Call `f` with every variable name `expr` holds, in any field, visiting
/// each shared node once.
fn for_each_variable<'e>(expr: &'e crate::Expr, f: &mut dyn FnMut(&'e str)) {
    fn go<'e>(
        e: &'e crate::Expr,
        seen: &mut HashSet<*const crate::types::ExpressionNode>,
        f: &mut dyn FnMut(&'e str),
    ) {
        match e {
            crate::Expr::Variable(n) => f(n),
            crate::Expr::Operator(node) if seen.insert(std::sync::Arc::as_ptr(node)) => {
                node.for_each_child(&mut |c| go(c, seen, f));
            }
            _ => {}
        }
    }
    go(expr, &mut HashSet::new(), f);
}

/// The ops whose result is an array over their own `output_idx`.
fn is_array_producer_op(op: &str) -> bool {
    crate::faq::is_faq_op(op) || op == "makearray"
}

/// The anonymous axes of a `faq` / `makearray` whose every output index ranges
/// over an inline `[1, n]` interval.
fn inline_producer_axes(rhs: &crate::Expr, name: &str) -> Option<Vec<String>> {
    let crate::Expr::Operator(node) = rhs else {
        return None;
    };
    if !is_array_producer_op(&node.op) {
        return None;
    }
    let (idx, ranges) = (node.output_idx.as_ref()?, node.ranges.as_ref()?);
    if idx.is_empty() {
        return None;
    }
    idx.iter()
        .map(|sym| match ranges.get(sym) {
            Some(crate::types::RangeSpec::Interval([1, _])) => Some(format!("{name}__{sym}")),
            _ => None,
        })
        .collect()
}

/// The index sets a producer's output indices range over, in `output_idx`
/// order (`{"from": "lat"}` names `lat`), or `None` when any ranges over
/// something else (an inline interval, an anonymous axis).
pub(crate) fn producer_index_sets(node: &crate::types::ExpressionNode) -> Option<Vec<String>> {
    node.output_idx
        .iter()
        .flatten()
        .map(|sym| match node.ranges.as_ref().and_then(|r| r.get(sym)) {
            Some(crate::types::RangeSpec::IndexSetRef { from, .. }) => Some(from.clone()),
            _ => None,
        })
        .collect()
}

/// Julia's `_infer_expr_shape`: the index-set axes `expr` evaluates over.
fn infer_expr_axes(
    expr: &crate::Expr,
    shapes: &HashMap<String, Vec<String>>,
    memo: &mut HashMap<*const crate::types::ExpressionNode, Vec<String>>,
) -> Vec<String> {
    let node = match expr {
        crate::Expr::Variable(n) => return shapes.get(n).cloned().unwrap_or_default(),
        crate::Expr::Operator(node) => node,
        _ => return Vec::new(),
    };
    let key = std::sync::Arc::as_ptr(node);
    if let Some(hit) = memo.get(&key) {
        return hit.clone();
    }
    let out = if node.op == "index" {
        Vec::new()
    } else if is_array_producer_op(&node.op) {
        producer_index_sets(node).unwrap_or_default()
    } else {
        let mut result: Vec<String> = Vec::new();
        for arg in &node.args {
            for axis in infer_expr_axes(arg, shapes, memo) {
                if !result.contains(&axis) {
                    result.push(axis);
                }
            }
        }
        result
    };
    memo.insert(key, out.clone());
    out
}

/// Recurse through `expr`, applying [`check_aggregate_node`] to every
/// `faq` node reached (including nested ones), each reported at
/// `field_path()` — the top-level equation side that contains it.
fn check_aggregates_in_expr(
    expr: &crate::Expr,
    field_path: &dyn Fn() -> String,
    esm_file: &EsmFile,
    is_state: &dyn Fn(&str) -> bool,
    var_shapes: &HashMap<String, Vec<String>>,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    let crate::Expr::Operator(node) = expr else {
        return;
    };
    if node.op == "faq" {
        let path = field_path();
        if let Some(outputs) = &node.output_idx
            && let Some(symbol) = crate::shape_cover::first_repeated(outputs)
        {
            errors.push(StructuralError {
                path: path.clone(),
                code: StructuralErrorCode::RepeatedOutputIndex,
                message: crate::shape_cover::repeated_message(outputs, symbol),
                details: serde_json::json!({ "output_idx": outputs, "symbol": symbol }),
            });
        }
        check_aggregate_node(node, &path, esm_file, is_state, var_shapes, named, errors);
    }
    node.for_each_child(&mut |child| {
        check_aggregates_in_expr(
            child, field_path, esm_file, is_state, var_shapes, named, errors,
        );
    });
}

/// Bind a member factor to its local declaration when there is one. A scoped
/// suffix can name a remote factor, and a direct observed alias can read either.
struct RaggedReadScope<'a> {
    prefix: String,
    model: &'a crate::Model,
    aliases: HashMap<&'a str, &'a str>,
}

impl<'a> RaggedReadScope<'a> {
    fn new(model: &'a crate::Model, component: &str) -> Self {
        let observed = crate::classification::inlined_unknowns(model);
        let mut aliases = HashMap::new();
        for equation in &model.equations {
            if let (crate::Expr::Variable(name), crate::Expr::Variable(original)) =
                (&equation.lhs, &equation.rhs)
                && observed.binary_search(name).is_ok()
            {
                aliases.entry(name.as_str()).or_insert(original.as_str());
            }
        }
        Self {
            prefix: format!("{component}."),
            model,
            aliases,
        }
    }

    fn local_name<'b>(&self, name: &'b str) -> &'b str {
        name.strip_prefix(&self.prefix)
            .filter(|local| self.model.variables.contains_key(*local))
            .unwrap_or(name)
    }

    fn matches(&self, reference: &str, values: &str, scoped: Option<&str>) -> bool {
        let mut seen = HashSet::new();
        let mut name = reference;
        loop {
            name = self.local_name(name);
            if name == values || scoped.is_some_and(|suffix| name.ends_with(suffix)) {
                return true;
            }
            let Some(next) = self.aliases.get(name).filter(|_| seen.insert(name)) else {
                return false;
            };
            name = next;
        }
    }
}

/// Check each reachable FAQ in the frame that binds its definition parameters.
fn check_ragged_gathers(
    expr: &crate::Expr,
    field_path: &dyn Fn() -> String,
    sets: &indexmap::IndexMap<String, crate::types::IndexSet>,
    operators: &crate::operator_refs::OperatorRegistry,
    scope: &RaggedReadScope<'_>,
    errors: &mut Vec<StructuralError>,
) {
    use crate::operator_refs::{Frame, OperatorRegistry};
    use crate::types::{Expr, ExpressionNode};

    fn denoted(expr: &Expr, frame: &Frame, operators: &OperatorRegistry) -> (Expr, Frame) {
        let (value, frame) = match expr {
            Expr::Variable(name) => frame.leaf(name),
            _ => (expr.clone(), frame.clone()),
        };
        if let Expr::Operator(node) = &value
            && let Some(target) = operators.denoted_root(node, &frame)
        {
            return target;
        }
        (value, frame)
    }

    struct Read<'a> {
        scope: &'a RaggedReadScope<'a>,
        bound: &'a HashMap<String, crate::types::RangeSpec>,
        values: &'a str,
        scoped: Option<&'a str>,
    }

    fn reads_member(
        expr: &Expr,
        frame: &Frame,
        operators: &OperatorRegistry,
        read: &Read<'_>,
        seen: &mut HashSet<(*const ExpressionNode, usize)>,
    ) -> bool {
        let (value, frame) = denoted(expr, frame, operators);
        match value {
            Expr::Variable(name) => {
                !read.bound.contains_key(&name)
                    && read.scope.matches(&name, read.values, read.scoped)
            }
            Expr::Operator(node) => {
                seen.insert((std::sync::Arc::as_ptr(&node), frame.id()))
                    && node
                        .any_child(&mut |child| reads_member(child, &frame, operators, read, seen))
            }
            _ => false,
        }
    }

    operators.walk_through(expr, &Frame::root(), &mut |node, frame| {
        let Some(ranges) = &node.ranges else {
            return true;
        };
        if node.op != "faq"
            || node.distinct == Some(true)
            || node.expr.as_deref().is_some_and(|body| {
                matches!(denoted(body, frame, operators).0, Expr::Operator(root) if root.op == "distinct")
            })
        {
            return true;
        }
        let mut range_entries: Vec<_> = ranges.iter().collect();
        range_entries.sort_by_key(|(sym, _)| *sym);
        for (sym, range) in range_entries {
            let crate::types::RangeSpec::IndexSetRef { from, of } = range else {
                continue;
            };
            let (Expr::Variable(from), _) = frame.leaf(from) else {
                continue;
            };
            let Some(iset) = sets.get(&from).filter(|entry| entry.kind == "ragged") else {
                continue;
            };
            let Some(values) = iset.values.as_deref() else {
                continue;
            };
            let local_values = scope.local_name(values);
            let scoped = (!values.contains('.') && !scope.model.variables.contains_key(local_values))
                .then(|| format!(".{values}"));
            let read = Read {
                scope,
                bound: ranges,
                values: local_values,
                scoped: scoped.as_deref(),
            };
            let mut seen = HashSet::new();
            if [node.expr.as_deref(), node.filter.as_deref()]
                .into_iter()
                .flatten()
                .any(|part| reads_member(part, frame, operators, &read, &mut seen))
            {
                continue;
            }
            let parent = of
                .as_ref()
                .filter(|p| !p.is_empty())
                .map(|p| p.join(", "))
                .unwrap_or_else(|| "<parent>".to_string());
            let offsets = iset.offsets.as_deref().unwrap_or("offsets");
            errors.push(StructuralError {
                path: field_path(),
                code: StructuralErrorCode::RaggedValuesNotGathered,
                message: format!(
                    "faq range '{sym}' iterates ragged index set '{from}', so it binds the POSITION k in 1..{offsets}[{parent}], not a member; the body never reads the set's `values` array '{values}'. Gather the member explicitly: index({values}, {parent}, {sym})"
                ),
                details: serde_json::json!({
                    "range": sym,
                    "index_set": from,
                    "values": values,
                }),
            });
        }
        true
    });
}

/// The two static `join` SIDE checks of CONFORMANCE_SPEC §5.5.8, decidable from
/// this one document — the node's `ranges`, the declared variable shapes and the
/// clause itself are all here, so no evaluation, no runtime data and no other
/// file are needed. Both are stated about the DOCUMENT rather than about where
/// any one implementation happens to resolve a join, which is what lets all five
/// bindings pin the same fixtures (`tests/invalid/expected_errors.json`).
///
/// - `join_syms_unknown_symbol` — a clause's `syms` entry that is not a key of
///   that node's `ranges`. Unchecked, the side would resolve to no symbol at
///   all and §5.3's degenerate-positional rule would silently DROP the pair: an
///   ungated full product, reported as a number rather than as a failure.
/// - `join_side_ambiguous` — an `on` key for which the document does not
///   determine a range symbol. A key names a range symbol, an index set, or a
///   declared 1-D variable; in the latter two the symbol comes from the index
///   set (named outright, or the variable's single shape axis). If that set is
///   drawn `{from}` by more than one of the node's ranges and the clause carries
///   no `syms`, the key does not say which. TWO candidates are resolved by the
///   default side assignment only when the key is a DATA COLUMN — a key naming
///   the index set can already say which side it means by naming the range
///   symbol instead, so that spelling is ambiguous at two as well.
fn check_join_sides(
    node: &crate::types::ExpressionNode,
    field_path: &str,
    var_shapes: &HashMap<String, Vec<String>>,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    let (Some(joins), Some(ranges)) = (node.join.as_ref(), node.ranges.as_ref()) else {
        return;
    };
    // index-set name -> how many of this node's ranges draw it, and which.
    let mut set_to_syms: HashMap<&str, Vec<&str>> = HashMap::new();
    for (sym, spec) in ranges {
        if let crate::types::RangeSpec::IndexSetRef { from, .. } = spec {
            set_to_syms.entry(from.as_str()).or_default().push(sym);
        }
    }
    for syms in set_to_syms.values_mut() {
        syms.sort_unstable();
    }

    for clause in joins {
        if let Some([sl, sr]) = clause.syms.as_ref() {
            for s in [sl, sr] {
                if !ranges.contains_key(s) {
                    let mut declared: Vec<&str> = ranges.keys().map(String::as_str).collect();
                    declared.sort_unstable();
                    errors.push(StructuralError {
                        path: field_path.to_string(),
                        code: StructuralErrorCode::JoinSymsUnknownSymbol,
                        message: format!(
                            "Aggregate join `syms` names '{s}', which is not a range symbol of this aggregate; both entries must name one of its `ranges`"
                        ),
                        details: serde_json::json!({
                            "join_syms_entry": s,
                            "declared_ranges": declared,
                        }),
                    });
                    return; // one finding per node is enough
                }
            }
            // An explicit `syms` answers the ambiguity for every pair here.
            continue;
        }
        for pair in &clause.on {
            for (side, key) in [("left", pair[0].as_str()), ("right", pair[1].as_str())] {
                // A key naming a range symbol outright is never ambiguous.
                if ranges.contains_key(key) {
                    continue;
                }
                // Otherwise the symbol comes from an index set: the one this key
                // names, or the sole axis of the declared 1-D variable it names.
                let (set_name, via_column) = match set_to_syms.get(key) {
                    Some(_) => (key, false),
                    None => match var_shapes.get(key) {
                        Some(shape) if shape.len() == 1 => (shape[0].as_str(), true),
                        _ => continue, // resolves to nothing here; not this check's business
                    },
                };
                let Some(cands) = set_to_syms.get(set_name) else {
                    continue;
                };
                // One candidate: the ordinary join of two distinct relations.
                // Two: resolved by the default assignment, but only for a data
                // column. Three or more: never.
                if cands.len() < 2 || (cands.len() == 2 && via_column) {
                    continue;
                }
                errors.push(StructuralError {
                    path: field_path.to_string(),
                    code: StructuralErrorCode::JoinSideAmbiguous,
                    message: if via_column {
                        format!(
                            "Aggregate join key column '{}' lives on index set '{set_name}', which {} range symbols of this aggregate draw, so the document does not determine which one the key is read at; name the clause's two sides with `syms`",
                            named(key),
                            cands.len()
                        )
                    } else {
                        format!(
                            "Aggregate join key '{key}' names an index set that {} range symbols of this aggregate draw; reference the range symbol directly, or name the clause's two sides with `syms`",
                            cands.len()
                        )
                    },
                    details: serde_json::json!({
                        "join_key": key,
                        "side": side,
                        "index_set": set_name,
                        "candidate_range_symbols": cands,
                    }),
                });
                return; // one finding per node is enough
            }
        }
    }
}

/// The `join_key_kind` refusal of CONFORMANCE_SPEC §5.5.8: an `on` key that
/// names DIRECTLY a range drawing a RAGGED or DERIVED index set — its loop
/// symbol, or the index set's name. Neither kind has one agreed key value per
/// position (a ragged position repeats across parent rows, and a derived
/// position is not its member), so the direct spelling is refused. A declared
/// data column over such a range, such as a derived set's `member_factor`,
/// compares its stored values and is not refused. Decidable from the document,
/// so `validate()` reports it, whether or not the clause carries `syms`.
fn check_join_key_kinds(
    node: &crate::types::ExpressionNode,
    field_path: &str,
    index_sets: Option<&indexmap::IndexMap<String, crate::types::IndexSet>>,
    errors: &mut Vec<StructuralError>,
) {
    let (Some(joins), Some(ranges), Some(index_sets)) =
        (node.join.as_ref(), node.ranges.as_ref(), index_sets)
    else {
        return;
    };
    let drawn: HashSet<&str> = ranges
        .values()
        .filter_map(|spec| match spec {
            crate::types::RangeSpec::IndexSetRef { from, .. } => Some(from.as_str()),
            _ => None,
        })
        .collect();
    for pair in joins.iter().flat_map(|clause| clause.on.iter()) {
        for (side, key) in [("left", pair[0].as_str()), ("right", pair[1].as_str())] {
            let set_name = match ranges.get(key) {
                Some(crate::types::RangeSpec::IndexSetRef { from, .. }) => from.as_str(),
                Some(_) => continue,
                None if drawn.contains(key) => key,
                None => continue,
            };
            let Some(kind) = index_sets
                .get(set_name)
                .map(|iset| iset.kind.as_str())
                .filter(|kind| matches!(*kind, "ragged" | "derived"))
            else {
                continue;
            };
            errors.push(StructuralError {
                path: field_path.to_string(),
                code: StructuralErrorCode::JoinKeyKind,
                message: format!(
                    "Aggregate join key '{key}' is read at a range over {kind} index set '{set_name}', which has no agreed key value per position; write the equality as a filter (`index(<member factor>, <symbol>) == <other symbol>`) or key on a declared data column"
                ),
                details: serde_json::json!({
                    "join_key": key,
                    "side": side,
                    "index_set": set_name,
                    "index_set_kind": kind,
                }),
            });
            return; // one finding per node is enough
        }
    }
}

/// Collect every variable-reference name in `expr`, scoped (dotted) names
/// included.
fn collect_variable_refs(expr: &crate::Expr, out: &mut HashSet<String>) {
    match expr {
        crate::Expr::Variable(name) => {
            out.insert(name.clone());
        }
        crate::Expr::Operator(node) => {
            node.for_each_child(&mut |child| collect_variable_refs(child, out));
        }
        crate::Expr::Number(_) | crate::Expr::Integer(_) => {}
    }
}

/// Apply the three static aggregate checks to a single `faq` node.
fn check_aggregate_node(
    node: &crate::types::ExpressionNode,
    field_path: &str,
    esm_file: &EsmFile,
    is_state: &dyn Fn(&str) -> bool,
    var_shapes: &HashMap<String, Vec<String>>,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    let index_sets = esm_file.index_sets.as_ref();
    check_join_sides(node, field_path, var_shapes, named, errors);
    check_join_key_kinds(node, field_path, index_sets, errors);

    // (a) undefined_index_set: a `{from: NAME}` range absent from the registry.
    //
    // Run only when the document DECLARES a registry. A document that declares
    // none is a §9.7.10 discretization-agnostic PDE leaf: its index sets arrive
    // from a discretization library injected into this component's scope by a
    // composing document, a subsystem-ref edge or an inline test (§6.6.6), so
    // the effective registry exists only in that per-run build and resolving
    // `{from: NAME}` against the empty local registry would reject every
    // conforming leaf. The check is deferred there, mirroring §9.6.1's
    // standalone exemption for `operator_constraint_unknown_index_set`; a name
    // still unresolved once injection has run is rejected by the evaluating
    // bindings' resolvers (issue #185).
    let registry_declared = index_sets.is_some_and(|m| !m.is_empty());
    if let Some(ranges) = &node.ranges
        && registry_declared
    {
        let mut undeclared: Vec<String> = ranges
            .values()
            .filter_map(|r| match r {
                crate::types::RangeSpec::IndexSetRef { from, .. } => Some(from.clone()),
                _ => None,
            })
            .filter(|name| index_sets.is_none_or(|m| !m.contains_key(name)))
            .collect();
        undeclared.sort();
        undeclared.dedup();
        if let Some(first) = undeclared.first() {
            errors.push(StructuralError {
                path: field_path.to_string(),
                code: StructuralErrorCode::UndefinedIndexSet,
                message: format!("Aggregate range references undeclared index set '{first}'"),
                details: serde_json::json!({ "undeclared_index_sets": undeclared }),
            });
        }
    }

    // (b) join_key_invalid_type: a value-equality join whose key column ranges
    // over a categorical index set with a FLOAT or NULL member.
    if let Some(joins) = &node.join
        && !joins.is_empty()
    {
        // The key columns are the index symbols named in every `on` pair.
        let cols: Vec<&str> = joins
            .iter()
            .flat_map(|jc| jc.on.iter())
            .flat_map(|pair| [pair[0].as_str(), pair[1].as_str()])
            .collect();
        let ranges = node.ranges.as_ref();
        'cols: for col in cols {
            let Some(crate::types::RangeSpec::IndexSetRef { from, .. }) =
                ranges.and_then(|r| r.get(col))
            else {
                continue;
            };
            let Some(iset) = index_sets.and_then(|m| m.get(from)) else {
                continue;
            };
            if iset.kind != "categorical" {
                continue;
            }
            let Some(members) = &iset.members else {
                continue;
            };
            // A member that cannot project to a portable equality key (a float or
            // a null) poisons the whole column. `JoinKey::from_json` is the exact
            // build-time discipline (RFC §5.7 rule 1).
            if members
                .iter()
                .any(|m| crate::join::JoinKey::from_json(m).is_err())
            {
                errors.push(StructuralError {
                    path: field_path.to_string(),
                    code: StructuralErrorCode::JoinKeyInvalidType,
                    message: format!(
                        "Aggregate join key column '{col}' ranges over categorical index set '{from}' whose members are not portable equality keys (a float or null member)"
                    ),
                    details: serde_json::json!({
                        "join_key_column": col,
                        "index_set": from,
                    }),
                });
                break 'cols;
            }
        }
    }

    // (c) relational_node_in_continuous: a `distinct` value-invention node whose
    // `key`/`expr` reads a STATE variable (⇒ CONTINUOUS class ⇒ guard 2 rejects).
    if node.distinct == Some(true) {
        let mut free = HashSet::new();
        if let Some(key) = node.key.as_deref() {
            collect_bare_symbols(key, &mut free);
        }
        if let Some(body) = node.expr.as_deref() {
            collect_bare_symbols(body, &mut free);
        }
        let mut states_read: Vec<String> = free.into_iter().filter(|name| is_state(name)).collect();
        if !states_read.is_empty() {
            states_read.sort();
            errors.push(StructuralError {
                path: field_path.to_string(),
                code: StructuralErrorCode::RelationalNodeInContinuous,
                message: "Value-invention aggregate (distinct) reads a state variable, so it classes continuous; relational work is not permitted on the per-step hot path".to_string(),
                details: serde_json::json!({ "state_variables_read": states_read }),
            });
        }
    }
}

/// Route dimensional findings to the right channel.
///
/// This is the one place the cross-binding units severity policy is applied:
///
/// * A PROVABLE dimensional mismatch ([`UnitSeverity::Error`]) becomes a hard
///   `unit_inconsistency` structural error at `path`, so `is_valid` is false.
///   The shared corpus requires this — `tests/invalid/expected_errors.json`
///   pins every `units_*.esm` fixture as `is_valid: false` with a structural
///   error, so keeping these as warnings would ACCEPT files the corpus pins
///   invalid. The code and JSON-Pointer path match the TypeScript reference
///   (`validate/orchestrator.ts::promoteUnitWarningsToErrors`).
///
/// * An ANALYSIS finding — the checker could not DETERMINE a dimension
///   (unknown variable, unparseable unit, symbolic exponent, an op with no
///   dimensional rule) — stays a non-blocking warning. It reports what the
///   checker could not conclude, not a defect in the file.
fn record_unit_findings(
    findings: Vec<crate::units::UnitFinding>,
    path: &str,
    subject: &str,
    errors: &mut Vec<StructuralError>,
    warnings: &mut Vec<UnitWarning>,
) {
    // A definition's undeterminable-body warning (esm-spec §9.6.12) is
    // reported once per definition and kind at a site, however many calls of
    // it the site holds.
    let mut seen_definition_warnings = std::collections::HashSet::new();
    for finding in findings {
        if finding.severity == crate::units::UnitSeverity::DefinitionUndetermined
            && !seen_definition_warnings.insert(finding.message.clone())
        {
            continue;
        }
        if finding.is_error() {
            errors.push(StructuralError {
                path: path.to_string(),
                code: finding.error_code(),
                message: finding.message.clone(),
                details: serde_json::json!({
                    "subject": subject,
                    "detail": finding.message,
                }),
            });
        } else {
            // Classified at the RAISE SITE from the finding's severity, never
            // recovered from the prose (`UnitFinding::code`). `message` keeps
            // the exact composed string this field carried when it was a
            // `Vec<String>`; `lhs_units` / `rhs_units` stay empty because an
            // `analysis` finding is precisely one whose operand dimensions the
            // checker could not determine.
            warnings.push(UnitWarning {
                path: path.to_string(),
                code: finding.code().to_string(),
                message: format!("{subject}: {} (in {path})", finding.message),
                lhs_units: String::new(),
                rhs_units: String::new(),
            });
        }
    }
}

/// Well-known physical constants whose declared units can be dimensionally
/// verified against a canonical form. Conservative on purpose — names chosen
/// to minimize collision with common non-constant uses (e.g., no `c` for
/// speed of light, which conflicts with concentration). Mirrors Python's
/// `units.KNOWN_PHYSICAL_CONSTANTS`.
fn known_physical_constants() -> &'static [(&'static str, &'static str, &'static str)] {
    &[
        ("R", "J/(mol*K)", "ideal gas constant"),
        ("k_B", "J/K", "Boltzmann constant"),
        ("N_A", "1/mol", "Avogadro constant"),
    ]
}

/// Message pinned for a physical-constant dimensional error
/// (`tests/invalid/expected_errors.json`). Named so the same string drives
/// both the emitted record and the supersession filter below.
const PHYSICAL_CONSTANT_UNIT_MESSAGE: &str =
    "Physical constant used with incorrect dimensional analysis";

/// Flag parameters whose name matches a well-known physical constant but whose
/// declared units are dimensionally incompatible with the canonical form
/// (e.g., `R` declared as `kcal/mol` — missing temperature — instead of
/// `J/(mol*K)`). Reports at the first observed-variable usage site in the
/// same model; otherwise at the declaration. Mirrors Python's
/// `units.UnitValidator._check_physical_constants` (gt-j91l / gt-3tgv).
fn check_physical_constant_units(
    model_path: &str,
    model: &crate::Model,
    errors: &mut Vec<StructuralError>,
) {
    for (constant_name, canonical, description) in known_physical_constants() {
        let Some(var) = model.variables.get(*constant_name) else {
            continue;
        };
        if var.var_type != crate::VariableType::Parameter {
            continue;
        }
        let Some(declared) = var.units.as_deref() else {
            continue;
        };
        if declared.is_empty() {
            continue;
        }
        let Ok(declared_unit) = parse_unit(declared) else {
            continue;
        };
        let Ok(canonical_unit) = parse_unit(canonical) else {
            continue;
        };
        if declared_unit.is_compatible(&canonical_unit) {
            continue;
        }
        // The observed unknown that USES the constant, if any: its defining
        // equation's RHS is where the wrong dimension actually shows up, and
        // that RHS lives in `equations` from esm 1.0.0. Iterated in sorted
        // order so the reported site does not depend on map iteration.
        let observed = crate::classification::Classification::of(model).observed_definitions;
        let usage_site: Option<&str> = observed
            .iter()
            .find(|(_, rhs)| expr_references_name(rhs, constant_name))
            .and_then(|(name, _)| {
                model
                    .variables
                    .get_key_value(name.as_str())
                    .map(|(k, _)| k.as_str())
            });
        let target = usage_site.unwrap_or(constant_name);
        let target_path = format!("{model_path}/variables/{}", pointer_token(target));
        // A wrong-dimensioned physical constant ALSO makes the observed
        // expression that uses it fail the generic expression-dimension check
        // (`record_unit_findings`), which already pushed a second
        // `unit_inconsistency` record at this very path. This physical-constant
        // diagnostic is the root-cause report and the single record the shared
        // corpus pins (tests/invalid/expected_errors.json), so it supersedes
        // the redundant generic one — each (code, path) is emitted exactly once.
        errors.retain(|e| {
            !(matches!(e.code, StructuralErrorCode::UnitInconsistency)
                && e.path == target_path
                && e.message != PHYSICAL_CONSTANT_UNIT_MESSAGE)
        });
        errors.push(StructuralError {
            path: target_path,
            code: StructuralErrorCode::UnitInconsistency,
            message: PHYSICAL_CONSTANT_UNIT_MESSAGE.to_string(),
            details: serde_json::json!({
                "constant_name": constant_name,
                "constant_description": description,
                "declared_units": declared,
                "canonical_units": canonical,
            }),
        });
    }
}

/// Returns true if the expression references a variable by exact name
/// (string leaf match). Walks the canonical expression-bearing child set
/// ([`crate::types::ExpressionNode::any_child`]).
fn expr_references_name(expr: &crate::Expr, name: &str) -> bool {
    match expr {
        crate::Expr::Variable(v) => v == name,
        crate::Expr::Operator(node) => node.any_child(&mut |a| expr_references_name(a, name)),
        crate::Expr::Number(_) | crate::Expr::Integer(_) => false,
    }
}

/// esm 2.5.0 (esm-spec §11.4.3 "What `validate` reports"): the
/// over-determination of the model's initialization system the document
/// shows by itself ([`crate::initialization::document_over_determination`]).
/// Everything else in the balance needs the build's supplied values and
/// classification.
fn check_initialization_over_determination(
    esm_file: &EsmFile,
    model_name: &str,
    model: &crate::Model,
    errors: &mut Vec<StructuralError>,
) {
    let size = |set: &str| {
        esm_file
            .index_sets
            .as_ref()
            .and_then(|r| r.get(set))
            .and_then(crate::initialization::index_set_size)
    };
    let Some((system, n_equations, free_cells)) =
        crate::initialization::document_over_determination(model, &size)
    else {
        return;
    };
    errors.push(StructuralError {
        path: format!(
            "/models/{}/equations/{}",
            pointer_token(model_name),
            system[0]
        ),
        code: StructuralErrorCode::IcSystemUnbalanced,
        message: format!(
            "the initialization system is over-determined: {n_equations} scalar \
             initialization equation(s) that are not explicit initial conditions, and \
             {free_cells} cell(s) of the starting values they mention that no explicit \
             initial condition of the model sets (esm-spec §11.4.3)"
        ),
        details: serde_json::json!({
            "equations": system,
            "scalar_equations": n_equations,
            "starting_values": free_cells,
        }),
    });
}

/// Every name the non-`ic` equations of one component target, for the
/// `missing_equations_for` detail of an `equation_count_mismatch` (esm-spec
/// §4.9.4), as the equations spell it:
///
/// * a derivative LHS — `D(x)/dt ~ …` targets `x`;
/// * a bare-variable LHS — `x ~ …`, an algebraic/observed equation, targets `x`;
/// * an EXPRESSION LHS — `H*H*SO4 ~ Ksp`, an implicit algebraic constraint —
///   targets every name it mentions, since the constraint is what pins them
///   jointly. (Crediting nothing here is what made the ISORROPIA equilibrium
///   shape report both of its unknowns as "missing an equation".) A mentioned
///   name that is not an unknown credits nothing.
pub(crate) fn equation_targets(equations: &[crate::Equation]) -> impl Iterator<Item = String> + '_ {
    equations
        .iter()
        .filter(|eq| !crate::initialization::is_initialization_equation(eq))
        .flat_map(|equation| -> Vec<String> {
            match &equation.lhs {
                crate::Expr::Operator(op) if op.op == "D" => match op.args.first() {
                    Some(crate::Expr::Variable(name)) => vec![name.clone()],
                    _ => Vec::new(),
                },
                crate::Expr::Variable(name) => vec![name.clone()],
                crate::Expr::Operator(_) => {
                    let mut free = HashSet::new();
                    crate::binders::collect_symbols(&equation.lhs, &mut free);
                    free.into_iter().collect()
                }
                crate::Expr::Number(_) | crate::Expr::Integer(_) => Vec::new(),
            }
        })
}

/// Whether `model` is an operator model (esm-spec §6.4): one whose equations
/// mention the `_var` placeholder, which balances only once composed.
pub(crate) fn is_operator_model(model: &crate::Model) -> bool {
    model.equations.iter().any(|eq| {
        crate::expression::contains(&eq.lhs, crate::flatten::VAR_PLACEHOLDER)
            || crate::expression::contains(&eq.rhs, crate::flatten::VAR_PLACEHOLDER)
    })
}

/// What the expressions of one reaction system, top-level or a subsystem, may
/// name (esm-spec §4.6, §4.9.5): its own species and parameters, the document's
/// implicit symbols, and by a dotted name a member of its own subsystems or of
/// another component.
struct ReactionScope<'a> {
    pointer: &'a str,
    system_refs: &'a HashMap<String, SystemInfo>,
    /// The bare names a rate may use.
    rate_names: HashSet<String>,
    /// The bare names every other site may use: a system a coupling entry names
    /// also reads the document's declared names, as [`ModelCtx::node`] scopes a
    /// model.
    names: HashSet<String>,
    local: LocalScope,
}

impl<'a> ReactionScope<'a> {
    /// The scope of the system `path` (`Chem`, or a subsystem `Chem.Sub`) of the
    /// top-level reaction system `top`, at the JSON pointer `pointer`.
    fn new(
        top: &str,
        path: &str,
        pointer: &'a str,
        rs: &crate::ReactionSystem,
        system_refs: &'a HashMap<String, SystemInfo>,
        document: &DocumentReferenceNames,
    ) -> Self {
        let rate_names: HashSet<String> = rs
            .species
            .keys()
            .chain(rs.parameters.keys())
            .chain(&document.implicit)
            .cloned()
            .collect();
        let mut names = rate_names.clone();
        if document.coupled.contains(top) {
            names.extend(document.shared.iter().cloned());
        }
        ReactionScope {
            pointer,
            system_refs,
            rate_names,
            names,
            local: LocalScope::of(path, rs),
        }
    }

    /// Check the references of `expr`, the site at `path`, against `names`,
    /// with the names of `binders` also in scope.
    fn check(
        &self,
        expr: &crate::Expr,
        names: &HashSet<String>,
        binders: &HashSet<String>,
        path: &str,
        index: usize,
        errors: &mut Vec<StructuralError>,
    ) {
        let is_declared = |name: &str| names.contains(name);
        references_in_scope(
            expr,
            &NameScope::WithSet(&NameScope::Set(&is_declared), binders),
            self.system_refs,
            &self.local,
            path,
            index,
            errors,
            &mut RefWalkSeen::default(),
        );
    }

    /// The references of the system's rates and constraint equations, the
    /// expressions flattening carries into the flattened equations. A bare name
    /// a rate does not declare is `undefined_parameter`; anywhere else it is
    /// `undefined_variable`, as in a model.
    fn check_equation_refs(&self, rs: &crate::ReactionSystem, errors: &mut Vec<StructuralError>) {
        for (i, reaction) in rs.reactions.iter().enumerate() {
            let mut found = Vec::new();
            let path = format!("{}/reactions/{i}/rate", self.pointer);
            let unbound = HashSet::new();
            self.check(
                &reaction.rate,
                &self.rate_names,
                &unbound,
                &path,
                i,
                &mut found,
            );
            for mut e in found {
                let name = e.details["variable"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                e.details = serde_json::json!({
                    "variable": name,
                    "reaction_id": reaction_label(reaction),
                });
                if matches!(e.code, StructuralErrorCode::UndefinedVariable) {
                    e.code = StructuralErrorCode::UndefinedParameter;
                    e.message = format!(
                        "Parameter '{}' referenced in rate expression is not declared",
                        scoped_reading(Some(&self.local.heads), &self.local.owner, &name)
                    );
                    e.details["expected_in"] = "parameters".into();
                }
                errors.push(e);
            }
        }
        // A call is read as written here, as `check` reads one.
        let no_operators = crate::operator_refs::OperatorRegistry::default();
        for (i, eq) in rs.constraint_equations.iter().flatten().enumerate() {
            for (side, expr, binders) in sides_with_binders(eq, &no_operators) {
                let path = format!("{}/constraint_equations/{i}/{side}", self.pointer);
                self.check(expr, &self.names, &binders, &path, i, errors);
            }
        }
    }
}

/// How a finding names `reaction`: its id, else its name.
fn reaction_label(reaction: &crate::Reaction) -> &str {
    reaction
        .id
        .as_deref()
        .or(reaction.name.as_deref())
        .unwrap_or("unnamed")
}

/// Check the top-level reaction system `rs_name` and its inline subsystems at
/// every depth, each in its own scope.
pub(crate) fn validate_reaction_system(
    esm_file: &EsmFile,
    rs_name: &str,
    rs: &crate::ReactionSystem,
    system_refs: &HashMap<String, SystemInfo>,
    document_units: &HashMap<String, Unit>,
    names: &DocumentReferenceNames,
    errors: &mut Vec<StructuralError>,
) {
    let root = format!("/reaction_systems/{}", pointer_token(rs_name));
    let nodes = component_tree(rs, rs_name, &root, TreeOrder::Sorted);
    for node in &nodes {
        let scope = ReactionScope::new(
            rs_name,
            &node.path,
            &node.pointer,
            node.component,
            system_refs,
            names,
        );
        validate_reaction_component(esm_file, &node.path, node.component, &scope, errors);
    }
    // Stoichiometric rate-dimension check (spec §7.4).
    let operator_component = format!("reaction_systems.{rs_name}");
    for node in &nodes {
        validate_reaction_rate_units(
            esm_file,
            &operator_component,
            &node.pointer,
            node.component,
            document_units,
            errors,
        );
    }
}

/// The checks of one reaction system, `rs_name` its scoped name, less those of
/// its subsystems and its units.
fn validate_reaction_component(
    esm_file: &EsmFile,
    rs_name: &str,
    rs: &crate::ReactionSystem,
    scope: &ReactionScope<'_>,
    errors: &mut Vec<StructuralError>,
) {
    let rs_path = scope.pointer;
    let named = |name: &str| message_name(esm_file, rs_name, name);

    // esm-spec §4.9.1.1, the same rule as for a model's `variables`: a species
    // and a reaction parameter become symbols of the derived ODE system exactly
    // as a `variables` entry does (§7.4), so all three declaration maps collide
    // with the globally-scoped names identically.
    let owner = format!("Reaction system '{rs_name}'");
    check_reserved_declaration_names(
        esm_file,
        rs.species.keys(),
        &format!("{rs_path}/species"),
        &owner,
        "species",
        errors,
    );
    check_reserved_declaration_names(
        esm_file,
        rs.parameters.keys(),
        &format!("{rs_path}/parameters"),
        &owner,
        "parameter",
        errors,
    );

    // Check that all reaction references are defined
    for (rxn_idx, reaction) in rs.reactions.iter().enumerate() {
        let rxn_path = format!("{rs_path}/reactions/{rxn_idx}");
        let reaction_label = reaction_label(reaction);

        // Check for null reaction (both substrates and products are null/empty)
        let substrates_empty = reaction.substrates.as_ref().is_none_or(|v| v.is_empty());
        let products_empty = reaction.products.as_ref().is_none_or(|v| v.is_empty());

        if substrates_empty && products_empty {
            errors.push(StructuralError {
                path: rxn_path.clone(),
                code: StructuralErrorCode::NullReaction,
                message: "Reaction has both substrates: null and products: null".to_string(),
                details: serde_json::json!({
                    "reaction_id": reaction_label
                }),
            });
        }

        // Check substrate references. The pointer is the offending stoichiometry
        // entry's own `species` FIELD (§7.1.2) — `.../reactions/<i>/substrates/<j>/species`
        // — not the enclosing reaction, so the finding names the exact leaf that
        // carries the undeclared name.
        for (sub_idx, substrate) in reaction.substrates.iter().flatten().enumerate() {
            if !rs.species.contains_key(&substrate.species) {
                errors.push(StructuralError {
                    path: format!("{rxn_path}/substrates/{sub_idx}/species"),
                    code: StructuralErrorCode::UndefinedSpecies,
                    message: format!(
                        "Species '{}' referenced in reaction substrates is not declared",
                        named(&substrate.species)
                    ),
                    details: serde_json::json!({
                        "species": substrate.species,
                        "reaction_id": reaction_label,
                        "location": "substrates",
                        "expected_in": "species"
                    }),
                });
            }
        }

        // Check product references (pointer is the entry's own `species` field).
        for (prod_idx, product) in reaction.products.iter().flatten().enumerate() {
            if !rs.species.contains_key(&product.species) {
                errors.push(StructuralError {
                    path: format!("{rxn_path}/products/{prod_idx}/species"),
                    code: StructuralErrorCode::UndefinedSpecies,
                    message: format!(
                        "Species '{}' referenced in reaction products is not declared",
                        named(&product.species)
                    ),
                    details: serde_json::json!({
                        "species": product.species,
                        "reaction_id": reaction_label,
                        "location": "products",
                        "expected_in": "species"
                    }),
                });
            }
        }
    }
    scope.check_equation_refs(rs, errors);

    // v0.8.0 §11.4.1: an `ic`-op equation MUST NOT appear inside a reaction
    // system's `constraint_equations`. A reaction system has no `equations`
    // field and hosts no ICs — a species' initial value is its scalar
    // `species.default`, or a scoped-reference `ic` equation in a MODEL. The
    // document is schema-valid (`constraint_equations` is an array of Equation
    // and `ic` is a legal op) but is rejected here structurally.
    if let Some(constraint_eqs) = &rs.constraint_equations {
        for (ce_idx, eq) in constraint_eqs.iter().enumerate() {
            if let crate::Expr::Operator(node) = &eq.lhs
                && node.op == "ic"
            {
                let species = match node.args.first() {
                    Some(crate::Expr::Variable(s)) => s.clone(),
                    _ => String::new(),
                };
                errors.push(StructuralError {
                    path: format!("{rs_path}/constraint_equations/{ce_idx}"),
                    code: StructuralErrorCode::IcInReactionSystem,
                    message: "ic equation not allowed in a reaction system; a reaction system has no equations field and hosts no ic equations (ICs are model-hosted: species.default, or a scoped-reference ic equation in a model, spec §11.4.1)".to_string(),
                    details: serde_json::json!({
                        "system": rs_name,
                        "species": species,
                        "constraint_equation_index": ce_idx,
                    }),
                });
            }
        }
    }

    // A reaction system's events are the same sites as a model's. A reaction
    // system has no `variables` map, so there is no parameter for an affect to
    // write and `event_affects_parameter` cannot arise here.
    let no_variables = indexmap::IndexMap::new();
    for (event_idx, event) in rs.discrete_events.iter().flatten().enumerate() {
        validate_discrete_event(
            event,
            event_idx,
            rs_path,
            &scope.names,
            &no_variables,
            &named,
            errors,
        );
    }
    for (event_idx, event) in rs.continuous_events.iter().flatten().enumerate() {
        validate_continuous_event(
            event,
            event_idx,
            rs_path,
            &scope.names,
            &no_variables,
            &named,
            errors,
        );
    }

    // An inline test's assertion `reference` (§6.6) is the same site on a
    // reaction system as on a model.
    let mut reference_names = None;
    for (t_idx, test) in rs.tests.iter().flatten().enumerate() {
        for (a_idx, assertion) in test.assertions.iter().enumerate() {
            let at = format!("{rs_path}/tests/{t_idx}/assertions/{a_idx}");
            if let Some(expression) = &assertion.expression {
                let path = format!("{at}/expression");
                scope.check(expression, &scope.names, &HashSet::new(), &path, 0, errors);
            }
            if let Some(crate::types::AssertionReference::Expression(reference)) =
                &assertion.reference
            {
                let names = reference_names.get_or_insert_with(|| {
                    let mut names = scope.names.clone();
                    names.extend(crate::reference_aliases::declared_parameter_suffixes(
                        esm_file,
                    ));
                    names
                });
                let path = format!("{at}/reference");
                scope.check(reference, names, &HashSet::new(), &path, 0, errors);
            }
        }
    }
}

/// Enforce the mass-action dimensional constraint from spec §7.4: rate
/// dimensions must equal concentration^(1-total_order)/time, where the
/// reference concentration unit is the first substrate's units. Mirrors the
/// Julia/Python/TS/Go checks so the same invalid fixtures are rejected across
/// all bindings. Skipped when the reference concentration (first substrate) is
/// dimensionless — mole-fraction and ppm species commonly bake a
/// number-density factor into the rate constant.
///
/// A rate may read another system's quantity by scoped reference (`Other.k`,
/// `Sub.k`); it is typed exactly as in a model ([`ComponentUnitEnv`]): the
/// system's own species and parameters, then paths relative to its own
/// subsystems, then the document's top-level systems.
fn validate_reaction_rate_units(
    esm_file: &EsmFile,
    operator_component: &str,
    rs_path: &str,
    rs: &crate::ReactionSystem,
    document_units: &HashMap<String, Unit>,
    errors: &mut Vec<StructuralError>,
) {
    // Build unit environment: species + parameters → Unit.
    //
    // A declared unit string that denotes no real unit is a hard
    // `unit_parse_error` at the declaration's own pointer, exactly as for a
    // model variable (esm-spec §4.8.4) — a species whose units are a typo would
    // otherwise silently drop out of the env and disable the rate-dimension
    // check below. A declaration with NO units simply stays out of the env.
    let mut env: HashMap<String, Unit> = HashMap::new();
    let mut parse_failures: Vec<(String, String, String)> = Vec::new();
    for (name, species) in &rs.species {
        match &species.units {
            Some(s) => match parse_unit(s) {
                Ok(u) => {
                    env.insert(name.clone(), u);
                }
                Err(_) => parse_failures.push(("species".into(), name.clone(), s.clone())),
            },
            None => continue,
        }
    }
    for (name, param) in &rs.parameters {
        match &param.units {
            Some(s) => match parse_unit(s) {
                Ok(u) => {
                    env.insert(name.clone(), u);
                }
                Err(_) => parse_failures.push(("parameters".into(), name.clone(), s.clone())),
            },
            None => continue,
        }
    }
    // `species`/`parameters` are HashMaps — sort for a deterministic report.
    parse_failures.sort();
    for (kind, name, units) in parse_failures {
        errors.push(StructuralError {
            path: format!("{rs_path}/{kind}/{}", pointer_token(&name)),
            code: StructuralErrorCode::UnitParseError,
            message: format!("Unit string '{units}' is not a recognised unit"),
            details: serde_json::json!({
                "name": name,
                "units": units,
            }),
        });
    }

    let env = ComponentUnitEnv::new(env, rs, document_units).with_operators(
        crate::units::OperatorUnits::of_component(esm_file, operator_component),
    );
    let time = Unit::base(crate::units::Dimension::Time, 1, 1.0);

    for (rxn_idx, reaction) in rs.reactions.iter().enumerate() {
        let rxn_path = format!("{rs_path}/reactions/{rxn_idx}");
        let reaction_label = reaction
            .id
            .as_deref()
            .or(reaction.name.as_deref())
            .unwrap_or("unnamed");

        // Rate dimension from expression propagation.
        let rate_unit = match Unit::propagate_in(&reaction.rate, &env) {
            Ok(u) => u,
            Err(crate::units::UnitError::DimensionMismatch(message)) => {
                errors.push(StructuralError {
                    path: rxn_path,
                    code: StructuralErrorCode::UnitInconsistency,
                    message,
                    details: serde_json::json!({ "reaction_id": reaction_label }),
                });
                continue;
            }
            Err(_) => continue,
        };

        let substrates = match reaction.substrates.as_ref() {
            Some(s) if !s.is_empty() => s,
            _ => continue,
        };

        // Reference concentration unit = first substrate's species units.
        let first_sp_name = &substrates[0].species;
        let conc_unit = match env.unit_of(first_sp_name) {
            Some(u) => u.clone(),
            None => continue,
        };
        if conc_unit.is_dimensionless() {
            continue;
        }

        // Unit exponents must be integer, so skip the rate-units compatibility
        // check when any substrate carries a fractional stoichiometry (v0.2.x
        // allows them; fractional *products* — the common atmospheric-chemistry
        // case — never enter this branch).
        let mut total_order: u32 = 0;
        let mut resolvable = true;
        let mut fractional_substrate = false;
        for entry in substrates {
            if !env.contains(&entry.species) {
                resolvable = false;
                break;
            }
            if entry.coefficient.fract() != 0.0 || !entry.coefficient.is_finite() {
                fractional_substrate = true;
                break;
            }
            total_order += entry.coefficient as u32;
        }
        if !resolvable || fractional_substrate {
            continue;
        }

        // The `rate` field is spelled BOTH ways in the shared corpus, and the
        // AST cannot tell them apart:
        //
        //   * as the rate CONSTANT k (`rate: "k"`), whose units for an
        //     n-th-order reaction are conc^(1-n)/time — this is what
        //     `units_reaction_rate_mismatch.esm` pins; and
        //   * as the full mass-action VELOCITY (`rate: k*exp(-Ea/RT)*A*B`),
        //     which already carries the substrate concentrations and so has
        //     units of conc/time — as in `expr_graphs_variable_deps.esm`.
        //
        // Only a rate that fits NEITHER reading is provably inconsistent.
        // Assuming the rate-constant reading alone reported a false mismatch on
        // every fixture that writes out the full rate law.
        let expected_rate_constant = conc_unit.power(1 - total_order as i32).divide(&time);
        let expected_velocity = conc_unit.divide(&time);
        if !rate_unit.is_compatible(&expected_rate_constant)
            && !rate_unit.is_compatible(&expected_velocity)
        {
            let rate_units_str = reaction_rate_units_str(&reaction.rate, rs);
            let first_sp_units = rs
                .species
                .get(first_sp_name)
                .and_then(|s| s.units.clone())
                .unwrap_or_default();
            errors.push(StructuralError {
                path: rxn_path,
                code: StructuralErrorCode::UnitInconsistency,
                message:
                    "Reaction rate expression has incompatible units for reaction stoichiometry"
                        .to_string(),
                details: serde_json::json!({
                    "reaction_id": reaction_label,
                    "rate_units": rate_units_str,
                    "expected_rate_units": format_expected_rate_units(&first_sp_units, total_order),
                    "reaction_order": total_order,
                }),
            });
        }
    }
}

/// Compose the canonical rate-unit string from the reference species unit
/// string and total reaction order, matching the contract in
/// `tests/invalid/expected_errors.json`. Examples:
///
/// - `("mol/L", 2)` → `"L/(mol*s)"`
/// - `("mol/L", 1)` → `"1/s"`
/// - `("mol/L", 0)` → `"mol/(L*s)"`
/// - `("mol/m^3", 2)` → `"m^3/(mol*s)"`
fn format_expected_rate_units(species_units: &str, total_order: u32) -> String {
    let exp: i32 = 1 - total_order as i32;
    if exp == 0 {
        return "1/s".to_string();
    }
    let (mut num, mut den) = split_unit_num_den(species_units);
    let mut exp_abs = exp;
    if exp < 0 {
        std::mem::swap(&mut num, &mut den);
        exp_abs = -exp;
    }
    let num_str = power_factor(&num, exp_abs);
    let mut den_factors: Vec<String> = Vec::new();
    let df = power_factor(&den, exp_abs);
    if !df.is_empty() {
        den_factors.push(df);
    }
    den_factors.push("s".to_string());
    let num_out = if num_str.is_empty() {
        "1".to_string()
    } else {
        num_str
    };
    if den_factors.len() == 1 {
        format!("{}/{}", num_out, den_factors[0])
    } else {
        format!("{}/({})", num_out, den_factors.join("*"))
    }
}

/// Split a unit string like `"mol/L"` into `("mol", "L")`, or `"mol/(L*s)"`
/// into `("mol", "L*s")`. The split is on the first top-level `/`. Returns
/// `("", "")` for an empty input. If no `/` appears, the whole string is the
/// numerator.
fn split_unit_num_den(s: &str) -> (String, String) {
    let s = s.trim();
    if s.is_empty() {
        return (String::new(), String::new());
    }
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '/' if depth == 0 => {
                let num = s[..i].trim().to_string();
                let den_raw = s[i + 1..].trim();
                let den = den_raw
                    .strip_prefix('(')
                    .and_then(|t| t.strip_suffix(')'))
                    .unwrap_or(den_raw)
                    .to_string();
                return (num, den);
            }
            _ => {}
        }
    }
    (s.to_string(), String::new())
}

/// Raise a unit factor to an integer power, rendering the result as a string.
/// Parenthesises compound factors for clarity when the power is not 1.
fn power_factor(s: &str, n: i32) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    if n == 1 {
        return s.to_string();
    }
    if s.contains('*') || s.contains('/') {
        format!("({s})^{n}")
    } else {
        format!("{s}^{n}")
    }
}

/// Best-effort rendering of a rate expression's declared units when the rate
/// is a bare variable reference. Returns an empty string for compound
/// expressions because raw-source rendering is not round-trippable here.
fn reaction_rate_units_str(rate: &crate::Expr, rs: &crate::ReactionSystem) -> String {
    if let crate::Expr::Variable(name) = rate {
        if let Some(p) = rs.parameters.get(name)
            && let Some(u) = &p.units
        {
            return u.clone();
        }
        if let Some(s) = rs.species.get(name)
            && let Some(u) = &s.units
        {
            return u.clone();
        }
    }
    String::new()
}

/// Which half of a scoped reference `<system>.<name>` failed to resolve against
/// the system-reference map. The borrowed slice is the exact segment a caller
/// reports as its `missing_component`.
pub(crate) enum MissingScopedComponent<'a> {
    /// The dotted system prefix is not a known system.
    System(&'a str),
    /// The system exists but does not expose the final component.
    Component(&'a str),
}

/// Resolve a scoped reference `<system>.<name>` against the system-reference map.
///
/// A scoped reference is a dot path of ARBITRARY DEPTH (esm-spec §4.9.2):
/// `A.B.c` walks A → B and takes `c`, so the NAME is the LAST segment and the
/// SYSTEM is the entire dotted prefix — splitting on the FIRST dot instead turns
/// every three-or-more-segment reference into a spurious miss.
/// `build_system_reference_map` registers each nested subsystem under its full
/// dotted path, so the walk is a single prefix lookup.
///
/// Returns `Ok(())` when the string has no `.` (not a scoped reference) or when
/// the system exists AND exposes the component; otherwise reports WHICH half is
/// missing so each caller can build its own `details`/message. This is the one
/// shared resolver behind the three call sites (equation refs, reaction rates,
/// coupling refs) — the resolution rule lives here; only the error records differ.
pub(crate) fn resolve_scoped_ref<'a>(
    name: &'a str,
    system_refs: &HashMap<String, SystemInfo>,
) -> Result<(), MissingScopedComponent<'a>> {
    let Some((system_name, component)) = name.rsplit_once('.') else {
        return Ok(()); // Not a scoped reference — nothing to resolve.
    };
    match system_refs.get(system_name) {
        Some(system) => {
            if system.variables.contains(component)
                || system.species.contains(component)
                || system.parameters.contains(component)
            {
                Ok(())
            } else {
                Err(MissingScopedComponent::Component(component))
            }
        }
        None => Err(MissingScopedComponent::System(system_name)),
    }
}

/// What a component's own expressions read relative to the component
/// (esm-spec §4.6 "References inside a component"): a dotted reference whose
/// first segment is a key of the component's own `subsystems` map walks from
/// that subsystem, and only from it.
#[derive(Clone)]
pub(crate) struct LocalScope {
    /// The component's dotted name, for the message of a reference that does
    /// not resolve.
    owner: String,
    /// `<sub>.<var>` for every variable of every subsystem at any depth, under
    /// the relative dotted path from the component (`A.B.C.var`, esm-spec
    /// §4.9.2): stopping at the first level is the two-segment shortcut §4.9.2
    /// rules out. A mounted subsystem counts as much as an inline one: the
    /// loader has spliced every mount in by now.
    members: HashSet<String>,
    /// The keys of the component's own `subsystems` map, an unresolved `ref`
    /// among them: a reference starting with one never reads the top level.
    heads: HashSet<String>,
}

impl LocalScope {
    /// The local scope of the component `owner`.
    fn of<C: MemberUnits>(owner: &str, component: &C) -> Self {
        LocalScope {
            owner: owner.to_string(),
            members: subsystem_reference_units(component).into_keys().collect(),
            heads: subsystem_heads(component),
        }
    }

    /// A scope with no component around it.
    #[cfg(test)]
    fn document() -> Self {
        LocalScope {
            owner: String::new(),
            members: HashSet::new(),
            heads: HashSet::new(),
        }
    }

    /// The `unresolved_scoped_ref` finding for `name`, when its first segment
    /// is one of this component's subsystems and the rest of the path is not
    /// declared below it; `None` when `name` is not relative to the component
    /// or resolves there.
    fn unresolved(&self, name: &str, path: &str, equation_index: usize) -> Option<StructuralError> {
        let (head, _) = name.split_once('.')?;
        if !self.heads.contains(head) || self.members.contains(name) {
            return None;
        }
        Some(StructuralError {
            path: path.to_string(),
            code: StructuralErrorCode::UnresolvedScopedRef,
            message: format!(
                "Scoped reference '{name}' cannot be resolved: '{head}' is a subsystem of '{}', \
                 which declares no '{}'",
                self.owner,
                &name[head.len() + 1..]
            ),
            details: serde_json::json!({
                "variable": name,
                "equation_index": equation_index,
            }),
        })
    }
}

/// The first equation-side reference, in any model or inline subsystem at any
/// depth, that is relative to its component (its first segment is one of the
/// component's subsystem keys) and not declared below it (esm-spec §4.6
/// "References inside a component"). Flattening would prefix it into a name no
/// declaration carries, so the flatten refuses it
/// ([`crate::flatten::check_component_keys`]); `validate` reports it through
/// its reference walk, which visits every subsystem in its own scope.
pub(crate) fn unresolved_local_reference(esm_file: &EsmFile) -> Option<StructuralError> {
    fn collect_dotted<'a>(
        expr: &'a crate::Expr,
        seen: &mut HashSet<*const crate::ExpressionNode>,
        names: &mut HashSet<&'a str>,
    ) {
        match expr {
            crate::Expr::Variable(name) if name.contains('.') => {
                names.insert(name);
            }
            crate::Expr::Operator(node) if seen.insert(std::sync::Arc::as_ptr(node)) => {
                node.for_each_child(&mut |child| collect_dotted(child, seen, names));
            }
            _ => {}
        }
    }

    for (name, model) in esm_file.models.iter().flatten() {
        let pointer = format!("/models/{}", pointer_token(name));
        for node in component_tree(model, name, &pointer, TreeOrder::Declared) {
            let scope = LocalScope::of(&node.path, node.component);
            if scope.heads.is_empty() {
                continue;
            }
            for (i, eq) in node.component.equations.iter().enumerate() {
                for (side, expr) in [("lhs", &eq.lhs), ("rhs", &eq.rhs)] {
                    let mut names = HashSet::new();
                    collect_dotted(expr, &mut HashSet::new(), &mut names);
                    let mut names: Vec<_> = names.into_iter().collect();
                    names.sort_unstable();
                    let at = format!("{}/equations/{i}/{side}", node.pointer);
                    if let Some(e) = names.into_iter().find_map(|n| scope.unresolved(n, &at, i)) {
                        return Some(e);
                    }
                }
            }
        }
    }
    None
}

/// The first reference that resolves nowhere (esm-spec §4.6, §4.9.5, §6.3.2
/// rule 1) in a model's equations, the expressions of its variables' `update`
/// rules (`when`, `expression`, `unit_conversion`) or its variables' bounds, or
/// in a reaction system's rates or constraint equations, at any depth. Each is
/// read as `validate` reads it, by the same walks and with the same code: a bare
/// name in the component that carries it, a dotted one by its first segment.
/// Flattening would carry the name into the flat system as a dangling
/// reference, so the flatten refuses it
/// ([`crate::flatten::check_component_keys`]). A coupled component's names are
/// widened to the document's, as `validate` widens them.
pub(crate) fn unresolved_reference(esm_file: &EsmFile) -> Option<StructuralError> {
    let system_refs = crate::validate::build_system_reference_map(esm_file);
    // The reference walks read no units.
    let document_units = HashMap::new();
    let names = DocumentReferenceNames::new(esm_file);
    let mut errors = Vec::new();
    for (name, model) in esm_file.models.iter().flatten() {
        for node in component_tree(
            model,
            name,
            &format!("/models/{}", pointer_token(name)),
            TreeOrder::Declared,
        ) {
            let ctx = ModelCtx::node(
                esm_file,
                name,
                &node.path,
                node.pointer.clone(),
                node.component,
                &system_refs,
                &document_units,
                &names,
            );
            ctx.check_equation_refs(&mut errors);
            ctx.check_update_expression_refs(&mut errors);
        }
    }
    for (name, rs) in esm_file.reaction_systems.iter().flatten() {
        let root = format!("/reaction_systems/{}", pointer_token(name));
        for node in component_tree(rs, name, &root, TreeOrder::Declared) {
            let scope = ReactionScope::new(
                name,
                &node.path,
                &node.pointer,
                node.component,
                &system_refs,
                &names,
            );
            scope.check_equation_refs(node.component, &mut errors);
        }
    }
    crate::variable_bounds::validate_variable_bounds(esm_file, &system_refs, true, &mut errors);
    errors.into_iter().find(|e| {
        matches!(
            e.code,
            StructuralErrorCode::UndefinedVariable
                | StructuralErrorCode::UndefinedParameter
                | StructuralErrorCode::UnresolvedScopedRef
        )
    })
}

/// `<System>.<member>` → declared unit string for every member of the
/// document's top-level models and reaction systems (and, through their
/// subsystems, `<System>.<sub>.<member>`) that declares units (esm-spec
/// §4.9.2).
///
/// A mounted component is, after resolution, identical to one written inline
/// (§4.7 "Resolution timing"), so a member reached across a `{ref}` mount edge
/// — a `subsystems.<k>` mount or a top-level `models.<k>` mount — carries the
/// units its declaration states, exactly as a local one does (§4.8.4).
pub(crate) fn toplevel_reference_units(esm_file: &EsmFile) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut insert = |name: String, units: Option<&str>| {
        if let Some(units) = units {
            out.insert(name, units.to_string());
        }
    };
    for (name, model) in esm_file.models.iter().flatten() {
        for node in component_tree(model, name, "", TreeOrder::Declared) {
            for (member, units) in node.component.member_units() {
                insert(format!("{}.{member}", node.path), units);
            }
        }
    }
    for (name, rs) in esm_file.reaction_systems.iter().flatten() {
        for node in component_tree(rs, name, "", TreeOrder::Declared) {
            for (member, units) in node.component.member_units() {
                insert(format!("{}.{member}", node.path), units);
            }
        }
    }
    out
}

/// A component's members as a unit environment reads them: a model's
/// `variables`; a reaction system's `species`, then its `parameters`.
pub(crate) trait MemberUnits: HasSubsystems {
    /// Each member with its declared unit string, if any.
    fn member_units(&self) -> Vec<(&String, Option<&str>)>;
}

impl MemberUnits for crate::Model {
    fn member_units(&self) -> Vec<(&String, Option<&str>)> {
        self.variables
            .iter()
            .map(|(name, v)| (name, v.units.as_deref()))
            .collect()
    }
}

impl MemberUnits for crate::ReactionSystem {
    fn member_units(&self) -> Vec<(&String, Option<&str>)> {
        self.species
            .iter()
            .map(|(name, sp)| (name, sp.units.as_deref()))
            .chain(
                self.parameters
                    .iter()
                    .map(|(name, p)| (name, p.units.as_deref())),
            )
            .collect()
    }
}

/// `<sub>.<member>` → declared unit string, relative to `component`, for
/// every member of its subsystems at any depth. A member that declares NO
/// units is still present (as `None`): the relative path is what the name
/// resolves to, so it must shadow a top-level member with the same dotted
/// name.
pub(crate) fn subsystem_reference_units<C: MemberUnits>(
    component: &C,
) -> HashMap<String, Option<String>> {
    let mut out = HashMap::new();
    for node in subsystem_tree(component, "", "", TreeOrder::Declared) {
        for (member, units) in node.component.member_units() {
            out.insert(format!("{}.{member}", node.path), units.map(str::to_string));
        }
    }
    out
}

/// The names in scope at one point of an expression: a declared set, with the
/// index symbols bound on the way down layered over it, so entering a binding
/// node does not copy the declared set.
enum NameScope<'a> {
    Set(&'a dyn Fn(&str) -> bool),
    WithSet(&'a NameScope<'a>, &'a HashSet<String>),
    With {
        outer: &'a NameScope<'a>,
        names: &'a [&'a str],
        cache_id: std::cell::OnceCell<usize>,
    },
}

impl NameScope<'_> {
    fn contains(&self, name: &str) -> bool {
        match self {
            NameScope::Set(declared) => declared(name),
            NameScope::WithSet(outer, names) => names.contains(name) || outer.contains(name),
            NameScope::With { outer, names, .. } => names.contains(&name) || outer.contains(name),
        }
    }

    /// Identify the union of nested binders above the fixed scope at the root
    /// of this walk. Only shared nodes need this key.
    fn cache_id(&self, scope_ids: &mut HashMap<Vec<String>, usize>) -> usize {
        let NameScope::With { cache_id, .. } = self else {
            return 0;
        };
        *cache_id.get_or_init(|| {
            let mut names = Vec::new();
            let mut base = self;
            while let NameScope::With {
                outer,
                names: bound,
                ..
            } = base
            {
                names.extend_from_slice(bound);
                base = outer;
            }
            names.retain(|name| !base.contains(name));
            names.sort_unstable();
            names.dedup();
            if names.is_empty() {
                return 0;
            }
            let next_id = scope_ids.len() + 1;
            *scope_ids
                .entry(names.into_iter().map(str::to_owned).collect())
                .or_insert(next_id)
        })
    }
}

/// What a [`references_in_scope`] walk met besides references: a `faq` node
/// (or an operator reference, whose definition's body may hold one).
/// `operators` is the registry the walk reads references through.
#[derive(Default)]
struct RefWalkSeen<'r> {
    faq: bool,
    operators: Option<&'r crate::operator_refs::OperatorRegistry>,
    scope_ids: HashMap<Vec<String>, usize>,
    valid_shared: HashSet<(*const crate::ExpressionNode, usize)>,
}

impl RefWalkSeen<'_> {
    fn with_binders(
        &mut self,
        outer: &NameScope<'_>,
        binders: &[&str],
        walk: impl FnOnce(&NameScope<'_>, &mut Self),
    ) {
        if binders.is_empty() {
            walk(outer, self);
        } else {
            walk(
                &NameScope::With {
                    outer,
                    names: binders,
                    cache_id: std::cell::OnceCell::new(),
                },
                self,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn references_in_scope(
    expr: &crate::Expr,
    defined_vars: &NameScope<'_>,
    system_refs: &HashMap<String, SystemInfo>,
    local_scoped: &LocalScope,
    base_path: &str,
    equation_index: usize,
    errors: &mut Vec<StructuralError>,
    seen: &mut RefWalkSeen<'_>,
) {
    let shared = match expr {
        crate::Expr::Operator(node) if std::sync::Arc::strong_count(node) > 1 => {
            let key = (
                std::sync::Arc::as_ptr(node),
                defined_vars.cache_id(&mut seen.scope_ids),
            );
            if seen.valid_shared.contains(&key) {
                return;
            }
            Some(key)
        }
        _ => None,
    };
    let error_count = errors.len();
    check_expression_references(
        expr,
        defined_vars,
        system_refs,
        local_scoped,
        base_path,
        equation_index,
        errors,
        seen,
    );
    // Revisit invalid occurrences so validation still reports each diagnostic.
    if let Some(key) = shared
        && errors.len() == error_count
    {
        seen.valid_shared.insert(key);
    }
}

#[allow(clippy::too_many_arguments)]
fn check_expression_references(
    expr: &crate::Expr,
    defined_vars: &NameScope<'_>,
    system_refs: &HashMap<String, SystemInfo>,
    local_scoped: &LocalScope,
    base_path: &str,
    equation_index: usize,
    errors: &mut Vec<StructuralError>,
    seen: &mut RefWalkSeen<'_>,
) {
    match expr {
        crate::Expr::Variable(var_name) => {
            // Skip derivative markers. A bare string is always a variable
            // reference, even one spelling an op name (esm-spec §4.1). The independent variable
            // (`t`), the spatial coordinates and `_var` are NOT special-cased
            // here: they are seeded into `defined_vars` as implicitly-declared
            // symbols (esm-spec §4.9.1), so they resolve like any other name.
            if var_name.starts_with("d(") {
                return; // These are always valid
            }

            // A reference relative to the component (esm-spec §4.6): one
            // naming a variable of its subsystems resolves; one whose first
            // segment is a subsystem key but whose rest is not declared below
            // it does not, and never falls back to the top level.
            if local_scoped.members.contains(var_name) {
                return;
            }
            if let Some(e) = local_scoped.unresolved(var_name, base_path, equation_index) {
                errors.push(e);
                return;
            }

            // A scoped reference is a dot path of ARBITRARY DEPTH (esm-spec
            // §4.9.2): `A.B.c` walks A → B and takes `c` from it. So the NAME is
            // the LAST segment and the SYSTEM is everything before it —
            // splitting on the FIRST dot and treating segment [1] as the
            // variable turned every three-or-more-segment reference in the
            // corpus into a spurious `unresolved_scoped_ref` (reporting
            // `Meteorology.Temperature.surface_temp` as "variable
            // `Temperature.surface_temp` not found in system `Meteorology`").
            //
            // `build_system_reference_map` registers each nested subsystem under
            // its full dotted path, so the walk is a single lookup of the
            // prefix.
            if var_name.contains('.') {
                // Scoped reference — resolve against the system map. If it
                // resolves, DON'T also flag it as an undefined variable.
                if let Err(missing) = resolve_scoped_ref(var_name, system_refs) {
                    let missing_component = match missing {
                        MissingScopedComponent::System(s) => s,
                        MissingScopedComponent::Component(c) => c,
                    };
                    errors.push(StructuralError {
                        path: base_path.to_string(),
                        code: StructuralErrorCode::UnresolvedScopedRef,
                        message: format!("Scoped reference '{var_name}' cannot be resolved"),
                        details: serde_json::json!({
                            "variable": var_name,
                            "equation_index": equation_index,
                            "missing_component": missing_component
                        }),
                    });
                }
            } else {
                // Regular variable - check if defined locally
                if !defined_vars.contains(var_name) {
                    errors.push(StructuralError {
                        path: base_path.to_string(),
                        code: StructuralErrorCode::UndefinedVariable,
                        message: format!(
                            "Variable '{}' referenced in equation is not declared",
                            scoped_reading(
                                Some(&local_scoped.heads),
                                &local_scoped.owner,
                                var_name
                            )
                        ),
                        details: serde_json::json!({
                            "variable": var_name,
                            "equation_index": equation_index,
                            "expected_in": "variables"
                        }),
                    });
                }
            }
        }
        crate::Expr::Operator(op_node) => {
            // An operator reference reads, at its site, what its expansion
            // would (esm-spec §9.6.4 rule 2): the bindings the expansion reads
            // as values, with the body's own loop symbols in scope (they
            // capture a name a binding substitutes), and the names its
            // bodies read free, in the scope of the site. A binding read only
            // as a literal (a `from`, a `wrt`) is no variable read.
            if let Some(r) = crate::operator_refs::reference_node(op_node)
                && let Some(reg) = seen.operators
                && let Some(def) = reg.resolve(&r)
            {
                seen.faq = true;
                let reads = def.reads(reg);
                let mut keys: Vec<&String> = r.bindings.keys().collect();
                keys.sort();
                for k in keys.into_iter().filter(|k| reads.params.contains(*k)) {
                    let captured: Vec<&str> =
                        reads.captures[k].iter().map(String::as_str).collect();
                    seen.with_binders(defined_vars, &captured, |scope, seen| {
                        references_in_scope(
                            &r.bindings[k],
                            scope,
                            system_refs,
                            local_scoped,
                            base_path,
                            equation_index,
                            errors,
                            seen,
                        );
                    });
                }
                // A bare `index` subscript is an index symbol, not a reference
                // ([`Binders::ALL`]), and so is one the expansion puts there.
                for n in &reads.value_reads {
                    references_in_scope(
                        &crate::Expr::Variable(n.clone()),
                        defined_vars,
                        system_refs,
                        local_scoped,
                        base_path,
                        equation_index,
                        errors,
                        seen,
                    );
                }
                return;
            }
            // esm-spec §4.3.4: a `broadcast` node's `fn` MUST name a scalar
            // operator, and the operand count must be one that operator accepts.
            //
            // This rides the reference walker deliberately. `broadcast.fn` is a
            // NAME embedded in an expression, exactly like the variable names
            // this function resolves, and every expression-bearing block of the
            // document already routes through here — model equations,
            // `initialization_equations`, `guesses`, `tests[].reference`,
            // observed expressions, event conditions and affects, reaction
            // rates, and data-loader `unit_conversion`s. A separate pass would
            // have had to re-enumerate all of them and would have drifted.
            if op_node.op == "broadcast" {
                check_broadcast_fn_node(op_node, base_path, equation_index, errors);
            }
            // An `enum` node's operands are an enum NAME and a SYMBOL (esm-spec
            // §9.3), resolved against the `enums` block, not variable
            // references. Reading them as variables reported every `enum` use
            // as two undefined variables.
            if op_node.op == "enum" {
                return;
            }
            seen.faq |= op_node.op == "faq";
            // Recursively validate every expression-bearing child via the
            // canonical walker — args PLUS the sidecar fields (integral bounds,
            // aggregate/faq bodies, filter predicates, table axes,
            // aggregate keys, template bindings) — so a reference hidden
            // outside `args` is not missed. Index symbols the node BINDS
            // (`output_idx`/`ranges`/`var`/`arg`) are added to the in-scope set
            // for the descent so a bound loop index is not flagged as
            // undefined.
            let bound = op_node.binders(Binders::ALL);
            seen.with_binders(defined_vars, &bound, |scope, seen| {
                op_node.for_each_child(&mut |child| {
                    references_in_scope(
                        child,
                        scope,
                        system_refs,
                        local_scoped,
                        base_path,
                        equation_index,
                        errors,
                        seen,
                    )
                });
            });
        }
        crate::Expr::Number(_) | crate::Expr::Integer(_) => {
            // Numbers are always valid
        }
    }
}

/// Report a `broadcast` node whose `fn` is unusable (esm-spec §4.3.4).
///
/// The rule is delegated wholesale to [`crate::op_registry::check_broadcast_fn`]
/// — the single source of truth for the operator vocabulary — so `validate()`
/// and the simulate-time gate cannot disagree about which files are acceptable.
/// Both failure shapes it can return become the one `invalid_broadcast_fn`
/// structural code, because from the file's point of view they are one defect:
/// this `fn`/`args` pair is not a scalar operator application.
///
/// Note the deliberately NARROW scope. This is not a general op-registry sweep
/// inside `validate()`: arities of ordinary `op` nodes are still checked only at
/// compile time. `broadcast.fn` is singled out because it is the one operator
/// name that no `op`-keyed check can ever see, and because getting it wrong is
/// silent (issue #101) rather than loud.
fn check_broadcast_fn_node(
    node: &crate::types::ExpressionNode,
    base_path: &str,
    equation_index: usize,
    errors: &mut Vec<StructuralError>,
) {
    use crate::op_registry::OpError;
    let Err(err) = crate::op_registry::check_broadcast_fn(node) else {
        return;
    };
    let (message, details) = match err {
        OpError::BroadcastFn { fn_name, reason } => (
            reason,
            serde_json::json!({
                "broadcast_fn": fn_name,
                "equation_index": equation_index,
            }),
        ),
        OpError::Arity { op, got, expected } => (
            format!(
                "'broadcast' fn '{op}' takes {expected} argument(s), got {got} (esm-spec §4.3.4)"
            ),
            serde_json::json!({
                "broadcast_fn": op,
                "got": got,
                "expected": expected,
                "equation_index": equation_index,
            }),
        ),
        // `check_broadcast_fn` returns only the two shapes above.
        other => (other.to_string(), serde_json::json!({})),
    };
    errors.push(StructuralError {
        path: base_path.to_string(),
        code: StructuralErrorCode::InvalidBroadcastFn,
        message,
        details,
    });
}

fn validate_discrete_event<D: DeclaredLookup + ?Sized>(
    event: &crate::DiscreteEvent,
    event_idx: usize,
    parent_path: &str,
    defined_vars: &D,
    variables: &indexmap::IndexMap<String, crate::types::ModelVariable>,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    let event_path = format!("{parent_path}/discrete_events/{event_idx}");
    let event_name = event.name.as_deref().unwrap_or("unnamed");

    // A `condition` trigger's expression (§5.3) is an ordinary predicate: an
    // undeclared bare name in it is an `undefined_variable`, carried by the
    // trigger's `expression` field.
    if let crate::DiscreteEventTrigger::Condition { expression } = &event.trigger {
        validate_event_ref_expression(
            expression,
            defined_vars,
            named,
            &format!("{event_path}/trigger/expression"),
            errors,
        );
    }

    // Validate affects. The `discrete_parameters` list that used to be checked
    // here is GONE from esm 1.0.0 (RFC unified-variable-model D5): an event may
    // affect unknowns only, so the check that a listed name really was a
    // parameter has become its inverse — `event_affects_parameter`, reached
    // through `affects` — and lives in `validate_event_affects`.
    //
    // A document that still SPELLS `discrete_parameters` (or the companion
    // `functional_affect`) is refused one layer up, not here: every event def in
    // the schema — `DiscreteEvent`, `ContinuousEvent`, and the coupling
    // `CouplingEvent` — is `additionalProperties: false` and lists neither key,
    // so the key never reaches a typed value this pass could inspect. Do not add
    // a structural mirror of that refusal; it would be unreachable. The pin is
    // `test_coupling_event_rejects_removed_0x_keys` in
    // `tests/basic_functionality.rs`.
    if let Some(ref affects) = event.affects {
        validate_event_affects(
            affects,
            &EventAffectsCtx {
                defined_vars,
                variables,
                named,
                trigger: Some(&event.trigger),
                event_path: &event_path,
                location: "affects",
                event_name,
                event_type: "discrete",
            },
            errors,
        );
    }
}

/// Structural checks for a continuous event (esm-spec §6.3): every zero-cross
/// `conditions` expression and every `affects`/`affect_neg` equation must
/// reference only declared variables. Mirrors [`validate_discrete_event`].
fn validate_continuous_event<D: DeclaredLookup + ?Sized>(
    event: &crate::ContinuousEvent,
    event_idx: usize,
    parent_path: &str,
    defined_vars: &D,
    variables: &indexmap::IndexMap<String, crate::types::ModelVariable>,
    named: &dyn Fn(&str) -> String,
    errors: &mut Vec<StructuralError>,
) {
    let event_path = format!("{parent_path}/continuous_events/{event_idx}");
    let event_name = event.name.as_deref().unwrap_or("unnamed");

    for (cond_idx, condition) in event.conditions.iter().enumerate() {
        validate_event_ref_expression(
            condition,
            defined_vars,
            named,
            &format!("{event_path}/conditions/{cond_idx}"),
            errors,
        );
    }
    validate_event_affects(
        &event.affects,
        &EventAffectsCtx {
            defined_vars,
            variables,
            named,
            trigger: None,
            event_path: &event_path,
            location: "affects",
            event_name,
            event_type: "continuous",
        },
        errors,
    );
    if let Some(ref affect_neg) = event.affect_neg {
        validate_event_affects(
            affect_neg,
            &EventAffectsCtx {
                defined_vars,
                variables,
                named,
                trigger: None,
                event_path: &event_path,
                location: "affect_neg",
                event_name,
                event_type: "continuous",
            },
            errors,
        );
    }
}

/// What [`validate_event_affects`] checks a list of affect equations against:
/// the scope and declarations the names must resolve in, plus what identifies
/// the owning event (and its trigger, when discrete) in a finding.
struct EventAffectsCtx<'a, D: ?Sized> {
    defined_vars: &'a D,
    variables: &'a indexmap::IndexMap<String, crate::types::ModelVariable>,
    /// How a message names a name the owning component writes
    /// ([`message_name`]).
    named: &'a dyn Fn(&str) -> String,
    trigger: Option<&'a crate::DiscreteEventTrigger>,
    event_path: &'a str,
    /// The affects list being checked: `"affects"` or `"affect_neg"`.
    location: &'a str,
    event_name: &'a str,
    /// `"discrete"` or `"continuous"`, for the finding's detail payload.
    event_type: &'a str,
}

/// Shared affect-equation checks for discrete and continuous events: each
/// LHS must be a declared variable, and each RHS expression must reference
/// only declared names.
fn validate_event_affects<D: DeclaredLookup + ?Sized>(
    affects: &[crate::AffectEquation],
    ctx: &EventAffectsCtx<'_, D>,
    errors: &mut Vec<StructuralError>,
) {
    let &EventAffectsCtx {
        defined_vars,
        variables,
        named,
        trigger,
        event_path,
        location,
        event_name,
        event_type,
    } = ctx;
    for (affect_idx, affect) in affects.iter().enumerate() {
        // esm 1.0.0: an event may affect UNKNOWNS only. A parameter that
        // changes during a run declares its own `update` block (esm-spec §5.4),
        // which is what replaced `discrete_parameters` and `functional_affect`.
        // The check keys off the AFFECTS TARGET, never off the trigger kind.
        if variables.get(&affect.lhs).map(|v| v.var_type) == Some(crate::VariableType::Parameter) {
            let mut details = serde_json::json!({
                "variable": affect.lhs,
                "variable_type": "parameter",
                "event_name": event_name,
                "event_type": event_type,
                "remedy": remedy_for(&affect.lhs, trigger),
            });
            if let Some(kind) = trigger.map(trigger_kind) {
                details["trigger_type"] = serde_json::json!(kind);
            }
            errors.push(StructuralError {
                path: format!("{event_path}/{location}/{affect_idx}"),
                code: StructuralErrorCode::EventAffectsParameter,
                message: format!(
                    "Event '{event_name}' affects '{}', which is a parameter; an event may affect unknowns only",
                    named(&affect.lhs)
                ),
                details,
            });
        }
        // The assignment TARGET (LHS) must be a declared variable — a distinct
        // defect (`event_var_undeclared`) from an ordinary reference. The
        // carrying field (§7.1.2) is the affect's own `lhs`.
        if !defined_vars.declares(&affect.lhs) {
            errors.push(StructuralError {
                path: format!("{event_path}/{location}/{affect_idx}/lhs"),
                code: StructuralErrorCode::EventVarUndeclared,
                message: format!(
                    "Variable '{}' in event {location} is not declared",
                    named(&affect.lhs)
                ),
                details: serde_json::json!({
                    "variable": affect.lhs,
                    "event_name": event_name,
                    "event_type": event_type,
                    "location": location,
                    "expected_in": "variables"
                }),
            });
        }
        // The RHS is an ordinary expression: an undeclared bare name in it is an
        // `undefined_variable`, carried by the affect's `rhs` field.
        validate_event_ref_expression(
            &affect.rhs,
            defined_vars,
            named,
            &format!("{event_path}/{location}/{affect_idx}/rhs"),
            errors,
        );
    }
}

/// The `kind` string of a discrete trigger, for an `event_affects_parameter`
/// detail payload.
fn trigger_kind(trigger: &crate::DiscreteEventTrigger) -> &'static str {
    match trigger {
        crate::DiscreteEventTrigger::Condition { .. } => "condition",
        crate::DiscreteEventTrigger::Periodic { .. } => "periodic",
        crate::DiscreteEventTrigger::PresetTimes { .. } => "preset_times",
    }
}

/// The 1.0.0 replacement for an event that wrote a parameter, spelled out for
/// the trigger at hand: a `periodic` trigger has an exact one
/// (`update: {kind: "schedule", interval}`), the others are pointed at §5.4.
fn remedy_for(variable: &str, trigger: Option<&crate::DiscreteEventTrigger>) -> String {
    match trigger {
        Some(crate::DiscreteEventTrigger::Periodic { interval, .. }) => format!(
            "declare the change as update: {{kind: \"schedule\", interval: {interval:?}}} on '{variable}' (esm-spec 5.4)"
        ),
        Some(crate::DiscreteEventTrigger::PresetTimes { times }) => format!(
            "declare the change as update: {{kind: \"schedule\", times: {times:?}}} on '{variable}' (esm-spec 5.4)"
        ),
        _ => "declare the change as the parameter's own update (esm-spec 5.4)".to_string(),
    }
}

/// Reference-check an event expression — a continuous/discrete condition, a
/// discrete `condition`-trigger, or an affect RHS. An undeclared bare name is an
/// ordinary `undefined_variable`, reported at `path` (the containing expression
/// FIELD, §7.1.2). The independent variable, `_var`, and the spatial coordinates
/// are already seeded into `defined_vars` (esm-spec §4.9.1), so they resolve like
/// any other name, as is a name that spells an op (esm-spec §4.1).
fn validate_event_ref_expression<D: DeclaredLookup + ?Sized>(
    expr: &crate::Expr,
    defined_vars: &D,
    named: &dyn Fn(&str) -> String,
    path: &str,
    errors: &mut Vec<StructuralError>,
) {
    // A bare subscript is an index symbol, a qualified name always a reference.
    let references = crate::binders::free_names(expr, Binders::ALL);
    crate::binders::for_each_free_name(expr, Binders::BODY, &mut |name| {
        if (name.contains('.') || references.contains(name)) && !defined_vars.declares(name) {
            errors.push(StructuralError {
                path: path.to_string(),
                code: StructuralErrorCode::UndefinedVariable,
                message: format!(
                    "Variable \"{}\" referenced in event expression is not declared",
                    named(name)
                ),
                details: serde_json::json!({ "variable": name }),
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Cross-scope observed dependency cycles — esm-spec §4.9.7
// ---------------------------------------------------------------------------

/// One model node of the document — a top-level model or a subsystem at any
/// depth — as the `circular_dependency` graph needs it: its §6.3.1
/// classification (the observeds and their defining right-hand sides), its
/// §4.3.1.1 recurrence candidates, the names it declares, and the dotted names
/// its equations put under `D(·, t)`.
pub(crate) struct ObservedScope {
    /// The node's full scoped name: `ModelA`, `ModelN.Sub`.
    pub(crate) path: String,
    pub(crate) class: crate::classification::Classification,
    candidates: HashSet<String>,
    /// Its §4.3.1.2 recurrence group candidates, by local name.
    groups: Vec<std::collections::BTreeSet<String>>,
    /// Every variable the node declares, whatever its kind: a reference
    /// resolves by DECLARATION (a state found first shadows an observed found
    /// later), and only then asks whether its target is an observed.
    pub(crate) declared: HashSet<String>,
    /// The keys of the node's own `subsystems` map: a dotted reference whose
    /// first segment is one of them is read below the node only (esm-spec
    /// §4.6 "References inside a component").
    heads: HashSet<String>,
    /// The dotted names on a `D(·, t)` left-hand side, read the §6.3.1 way
    /// ([`crate::classification::lhs_form_ref`]: `D(a + b)` credits no
    /// variable). A bare one is this node's own state, which `class` counts.
    differentiated_refs: Vec<String>,
    /// The registry the node's operator references resolve against: its
    /// top-level component's (esm-spec §9.6.4 rule 5).
    pub(crate) operators: crate::operator_refs::OperatorRegistry,
}

impl ObservedScope {
    /// The node at `path` of `esm_file`, its references read through its
    /// top-level component's registry.
    pub(crate) fn in_file(esm_file: &EsmFile, path: String, model: &crate::Model) -> Self {
        let top = path.split('.').next().unwrap_or(&path);
        let operators = esm_file.component_operators(&format!("models.{top}"));
        Self::with_operators(path, model, operators)
    }

    fn with_operators(
        path: String,
        model: &crate::Model,
        operators: crate::operator_refs::OperatorRegistry,
    ) -> Self {
        let (variables, equations) = (&model.variables, &model.equations);
        let differentiated_refs = equations
            .iter()
            .filter_map(|eq| match crate::classification::lhs_form_ref(&eq.lhs) {
                crate::classification::LhsFormRef::Derivative(name) if name.contains('.') => {
                    Some(name.to_string())
                }
                _ => None,
            })
            .collect();
        ObservedScope {
            path,
            class: crate::classification::Classification::from_parts(variables, equations),
            candidates: recurrence_candidate_vars_of_parts(variables, equations, &operators),
            groups: recurrence_groups_in(variables, equations, &operators),
            declared: variables.keys().cloned().collect(),
            heads: subsystem_heads(model),
            differentiated_refs,
            operators,
        }
    }
}

/// A node of the `circular_dependency` graph: the scope that declares the
/// observed, and the observeds its defining RHS reads, by full scoped name.
struct ObservedNode<'a> {
    scope: &'a str,
    successors: std::collections::BTreeSet<String>,
}

/// Every model node of `models`, top-level and subsystems at every depth, in
/// document order (a model, then its subsystems depth-first), handed to `f`
/// as its full scoped name (`ModelA`, `ModelN.Sub`), its JSON pointer
/// (`/models/ModelN/subsystems/Sub`) and the node itself.
pub(crate) fn for_each_model_node(
    models: &indexmap::IndexMap<String, crate::Model>,
    f: &mut dyn FnMut(&str, &str, &crate::Model),
) {
    for (name, model) in models {
        let root = format!("/models/{}", pointer_token(name));
        for node in component_tree(model, name, &root, TreeOrder::Declared) {
            f(&node.path, &node.pointer, node.component);
        }
    }
}

/// Every model node of `models` as the `circular_dependency` graph reads it
/// ([`for_each_model_node`]'s order).
pub(crate) fn observed_scopes(
    esm_file: &EsmFile,
    models: &indexmap::IndexMap<String, crate::Model>,
) -> Vec<ObservedScope> {
    let mut out = Vec::new();
    for_each_model_node(models, &mut |path, _, model| {
        out.push(ObservedScope::in_file(esm_file, path.to_string(), model));
    });
    out
}

/// The full scoped name a reference read from the model node `from` names,
/// read by its first segment (esm-spec §4.6 "References inside a component",
/// the Q-132 and Q-150 rulings): a bare name is `from`'s own; a dotted name
/// whose first segment is one of `from`'s subsystem keys is relative to
/// `from`, and only that; any other dotted name is a top-level system path.
/// `None` when no model node declares it (an unresolved reference, or one
/// into a reaction system or a data loader, none of which declares an
/// observed).
pub(crate) fn resolve_observed_ref(
    scopes: &HashMap<&str, &ObservedScope>,
    from: &str,
    name: &str,
) -> Option<String> {
    let full = scoped_reading(scopes.get(from).map(|s| &s.heads), from, name);
    let (system, var) = full.rsplit_once('.')?;
    scopes
        .get(system)
        .is_some_and(|s| s.declared.contains(var))
        .then_some(full)
}

/// The full scoped name `name`, read in the component `from` whose own
/// subsystem keys are `heads`, would have by §4.6's first-segment rule,
/// whether or not anything declares it.
pub(crate) fn scoped_reading(heads: Option<&HashSet<String>>, from: &str, name: &str) -> String {
    match name.split_once('.') {
        Some((head, _)) if !heads.is_some_and(|h| h.contains(head)) => name.to_string(),
        _ => format!("{from}.{name}"),
    }
}

/// The keys of a component's own `subsystems` map, an unresolved `ref` among
/// them: a dotted name starting with one is relative to the component
/// (esm-spec §4.6).
pub(crate) fn subsystem_heads<C: HasSubsystems>(component: &C) -> HashSet<String> {
    component
        .subsystems()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.clone())
        .collect()
}

/// How a structural error's message names `name`, as the component at the
/// dotted path `component` writes it: by its qualified name (CONFORMANCE_SPEC
/// §7.2), whether or not anything declares it. This is [`scoped_reading`], so
/// a dotted name that does not start at one of the component's own subsystems
/// is quoted as written.
pub(crate) fn message_name(esm_file: &EsmFile, component: &str, name: &str) -> String {
    use crate::inline_test_checks::{ComponentAt, component_at};
    let heads = match component_at(esm_file, component) {
        _ if !name.contains('.') => None,
        Some(ComponentAt::Model(m)) => Some(subsystem_heads(m)),
        Some(ComponentAt::ReactionSystem(r)) => Some(subsystem_heads(r)),
        None => None,
    };
    scoped_reading(heads.as_ref(), component, name)
}

/// Every name in `expr` that a reference may resolve through: the bare names no
/// enclosing node binds ([`Binders::ALL`]) and every dotted reference,
/// descending every Expression child.
///
/// An operator reference also reads, at its site, the names its definition's
/// body reads free (esm-spec §9.6.4 rule 2), read through `operators`
/// ([`crate::operator_refs::DefinitionReads::free`]).
pub(crate) fn referenced_names(
    expr: &crate::Expr,
    operators: &crate::operator_refs::OperatorRegistry,
) -> HashSet<String> {
    let mut read_by_definitions = HashSet::new();
    let mut names = crate::binders::free_names_visiting(expr, Binders::ALL, &mut |node, bound| {
        if let Some(reference) = crate::operator_refs::reference_node(node)
            && let Some(definition) = operators.resolve(&reference)
        {
            let reads = definition.reads(operators);
            let read = reads.value_reads.iter();
            read_by_definitions.extend(read.filter(|n| !bound.contains(&n.as_str())).cloned());
        }
    });
    names.extend(read_by_definitions);
    crate::binders::for_each_distinct_expr(expr, &mut |expr| {
        if let crate::Expr::Variable(name) = expr
            && name.contains('.')
            && !names.contains(name)
        {
            names.insert(name.clone());
        }
    });
    names
}

/// The full scoped names of every observed of the document (esm-spec §6.3.1,
/// §4.9.7): each node's observeds, less any that another node differentiates
/// through a scoped name, which that `D(·, t)` makes a state.
pub(crate) fn document_observeds(
    scopes: &[ObservedScope],
    by_path: &HashMap<&str, &ObservedScope>,
) -> HashSet<String> {
    let states: HashSet<String> = scopes
        .iter()
        .flat_map(|s| {
            s.differentiated_refs
                .iter()
                .filter_map(|r| resolve_observed_ref(by_path, &s.path, r))
        })
        .collect();
    scopes
        .iter()
        .flat_map(|s| {
            s.class
                .observed_definitions
                .keys()
                .map(move |v| format!("{}.{v}", s.path))
        })
        .filter(|n| !states.contains(n))
        .collect()
}

/// The document-wide observed dependency graph of esm-spec §4.9.7, keyed by
/// full scoped name: §4.9.6's graph with its edges extended across scope
/// boundaries. Every reference resolves by [`resolve_observed_ref`]; one that
/// resolves to anything but an observed (a state, a parameter, a species, an
/// algebraic or an undefined unknown, an undeclared name) is no edge. An
/// observed another node differentiates through a scoped name is a state, so
/// it is no node. The recurrence self-edge is dropped for a candidate exactly
/// as in [`observed_dependency_graph`].
fn document_observed_graph(
    scopes: &[ObservedScope],
) -> std::collections::BTreeMap<String, ObservedNode<'_>> {
    let by_path: HashMap<&str, &ObservedScope> =
        scopes.iter().map(|s| (s.path.as_str(), s)).collect();
    let observed = document_observeds(scopes, &by_path);
    let mut nodes = std::collections::BTreeMap::new();
    for scope in scopes {
        for (name, rhs) in &scope.class.observed_definitions {
            let node = format!("{}.{name}", scope.path);
            if !observed.contains(&node) {
                continue;
            }
            let mut successors: std::collections::BTreeSet<String> =
                referenced_names(rhs, &scope.operators)
                    .iter()
                    .filter_map(|r| resolve_observed_ref(&by_path, &scope.path, r))
                    .filter(|full| observed.contains(full))
                    .collect();
            if scope.candidates.contains(name) {
                successors.remove(&node);
            }
            nodes.insert(
                node,
                ObservedNode {
                    scope: scope.path.as_str(),
                    successors,
                },
            );
        }
    }
    // esm-spec §4.3.1.2: a recurrence group is swept as ONE unit, so here it
    // is one node — its first member — carrying every member's external reads.
    // CONTRACTED, not merely stripped of its internal edges: a cycle that
    // leaves the group through another scope and comes back
    // (`a →(group) b → X.c → a`) is a real cycle, and dropping `a → b` would
    // hide it. Within one scope the strongly connected component a group is
    // drawn from is already maximal, so §4.9.6 can simply drop the edges.
    for scope in scopes {
        for g in &scope.groups {
            let members: Vec<String> = g
                .iter()
                .map(|m| format!("{}.{m}", scope.path))
                .filter(|n| nodes.contains_key(n))
                .collect();
            let Some(rep) = members.first().cloned() else {
                continue;
            };
            let mut merged = std::collections::BTreeSet::new();
            for m in &members {
                if let Some(n) = nodes.get(m) {
                    merged.extend(n.successors.iter().cloned());
                }
            }
            for m in &members[1..] {
                nodes.remove(m);
            }
            merged.retain(|s| !members.contains(s));
            for n in nodes.values_mut() {
                if n.successors.iter().any(|s| members.contains(s)) {
                    n.successors.retain(|s| !members.contains(s));
                    n.successors.insert(rep.clone());
                }
            }
            if let Some(n) = nodes.get_mut(&rep) {
                merged.remove(&rep);
                n.successors = merged;
            }
        }
    }
    nodes
}

/// The first cycle of the pinned §4.9.7 traversal that crosses a scope
/// boundary: a depth-first search with roots and successors in lexicographic
/// order, where the first back edge `V → W` closes the cycle from `W` along the
/// search path to `V` and back to `W`. A back edge whose cycle lies in one
/// scope is `observed_cycle`'s (§4.9.6), so it is skipped and the search goes
/// on. Iterative for the reason [`crate::classification::first_observed_cycle`]
/// is: the depth is the length of the longest observed chain, which the
/// document, not the schema, bounds.
fn first_cross_scope_cycle(
    graph: &std::collections::BTreeMap<String, ObservedNode<'_>>,
) -> Option<Vec<String>> {
    const ON_CHAIN: u8 = 1;
    const FINISHED: u8 = 2;
    let mut state: HashMap<&str, u8> = HashMap::new();
    for root in graph.keys() {
        if state.contains_key(root.as_str()) {
            continue;
        }
        state.insert(root.as_str(), ON_CHAIN);
        let mut chain: Vec<&str> = vec![root.as_str()];
        let mut cursors = vec![graph[root].successors.iter()];
        while let Some(&name) = chain.last() {
            let Some(successor) = cursors.last_mut().and_then(Iterator::next) else {
                state.insert(name, FINISHED);
                chain.pop();
                cursors.pop();
                continue;
            };
            match state.get(successor.as_str()).copied() {
                Some(ON_CHAIN) => {
                    let start = chain
                        .iter()
                        .position(|c| *c == successor.as_str())
                        .unwrap_or(0);
                    let on_cycle = &chain[start..];
                    let scope = graph[successor].scope;
                    if on_cycle.iter().all(|n| graph[*n].scope == scope) {
                        continue;
                    }
                    let mut cycle: Vec<String> =
                        on_cycle.iter().map(|s| (*s).to_string()).collect();
                    cycle.push(successor.clone());
                    return Some(cycle);
                }
                Some(_) => {}
                None => {
                    state.insert(successor.as_str(), ON_CHAIN);
                    chain.push(successor.as_str());
                    cursors.push(graph[successor].successors.iter());
                }
            }
        }
    }
    None
}

/// Reject a dependency cycle among observeds that crosses a scope boundary —
/// two top-level models, or a model and one of its subsystems
/// (`circular_dependency`, esm-spec §4.9.7).
///
/// Only an observed is computed during an evaluation, so only a read inside an
/// observed's definition orders two computations: reading a state or a
/// parameter never closes a loop, and neither does a model-level "M reads N
/// and N reads M" whose variable-level chains do not close
/// (`tests/valid/cross_model_observed_reads_no_loop.esm`). One cycle is
/// reported per document, at `/models`, with `details.cycle` the scoped names
/// on it and the entry node repeated.
pub(crate) fn check_circular_dependencies_in_models(
    esm_file: &EsmFile,
    models: &indexmap::IndexMap<String, crate::Model>,
    errors: &mut Vec<StructuralError>,
) {
    let scopes = observed_scopes(esm_file, models);
    let graph = document_observed_graph(&scopes);
    if let Some(cycle) = first_cross_scope_cycle(&graph) {
        errors.push(StructuralError {
            path: "/models".to_string(),
            code: StructuralErrorCode::CircularDependency,
            message: format!(
                "Circular dependency among observeds: {}",
                cycle.join(" \u{2192} ")
            ),
            details: serde_json::json!({ "cycle": cycle }),
        });
    }
}

/// The reference findings a load refuses on, read off the typed document in
/// this order: a `variable_map` whose `from` endpoint does not resolve
/// (`unresolved_scoped_ref`, skipped for a coupling library, whose refs name
/// roles and are judged against `coupling_roles` before typing), a
/// cross-scope dependency cycle (`circular_dependency`), and a top-level
/// model's event that assigns to, or tests in a condition or condition
/// trigger, an undeclared variable (`event_var_undeclared` at an `affects`
/// target, `undefined_variable` in a condition). Each comes from the check
/// [`crate::validate()`] runs, with the same path and message; the event
/// checks' other findings (affect right-hand sides, `affect_neg`, a parameter
/// as target, reaction-system events) are `validate`'s alone.
pub(crate) fn load_reference_errors(esm_file: &EsmFile) -> Vec<StructuralError> {
    let mut errors = crate::coupling_imports::coupling_library_role_errors(esm_file);
    if esm_file.coupling_roles.is_none()
        && let Some(coupling) = esm_file.coupling.as_deref()
        && coupling
            .iter()
            .any(|entry| matches!(entry, crate::CouplingEntry::VariableMap { .. }))
    {
        let system_refs = crate::validate::build_system_reference_map(esm_file);
        crate::coupling::variable_map_from_errors(coupling, &system_refs, &mut errors);
    }
    let Some(models) = esm_file.models.as_ref() else {
        return errors;
    };
    // A cross-scope cycle needs two top-level models, or a model and one of
    // its subsystems.
    if models.len() >= 2 || models.values().any(|m| m.subsystems.is_some()) {
        check_circular_dependencies_in_models(esm_file, models, &mut errors);
    }
    let (no_refs, no_units) = (HashMap::new(), HashMap::new());
    let names = DocumentReferenceNames::new(esm_file);
    for (model_name, model) in models {
        if model.continuous_events.is_none() && model.discrete_events.is_none() {
            continue;
        }
        let ctx = ModelCtx::new(esm_file, model_name, model, &no_refs, &no_units, &names);
        let mut found = Vec::new();
        ctx.check_continuous_events(&mut found);
        ctx.check_discrete_events(&mut found);
        errors.extend(found.into_iter().filter(|e| match e.code {
            StructuralErrorCode::EventVarUndeclared => e.path.contains("/affects/"),
            StructuralErrorCode::UndefinedVariable => {
                e.path.contains("/conditions/") || e.path.ends_with("/trigger/expression")
            }
            _ => false,
        }));
    }
    errors
}

#[cfg(test)]
mod dependency_order_tests {
    use super::*;

    #[test]
    fn a_leaf_subsystem_can_read_a_shared_rhs() {
        check_leaf_subsystem_shared_rhs(shared_sum(crate::Expr::Variable("u".into())));
    }

    #[test]
    fn a_leaf_subsystem_can_read_a_shared_indexed_rhs() {
        let index = crate::Expr::operator(crate::ExpressionNode {
            op: "index".into(),
            args: vec![
                crate::Expr::Variable("grid".into()),
                crate::Expr::Variable("i".into()),
            ],
            ..Default::default()
        });
        check_leaf_subsystem_shared_rhs(shared_sum(index));
    }

    fn shared_sum(mut rhs: crate::Expr) -> crate::Expr {
        for _ in 0..32 {
            rhs = crate::Expr::operator(crate::ExpressionNode {
                op: "+".into(),
                args: vec![rhs.clone(), rhs],
                ..Default::default()
            });
        }
        rhs
    }

    fn check_leaf_subsystem_shared_rhs(rhs: crate::Expr) {
        let mut file = crate::load_string(
            r#"{
            "esm":"2.7.0","metadata":{"name":"shared RHS"},
            "index_sets":{"cells":{"kind":"interval","size":4}},
            "models":{"A":{"variables":{},"equations":[],"subsystems":{"S":{
                "variables":{
                    "u":{"type":"unknown","default":0},
                    "grid":{"type":"parameter","shape":["cells"]}
                },
                "equations":[{"lhs":{"op":"D","args":["u"],"wrt":"t"},"rhs":0}]
            }}}}
        }"#,
        )
        .expect("load leaf");
        let sub = &mut file.models.as_mut().unwrap()["A"]
            .subsystems
            .as_mut()
            .unwrap()["S"];
        let crate::types::Subsystem::Inline(sub) = sub else {
            panic!("expected inline model");
        };
        sub.equations[0].rhs = rhs;
        crate::flatten::check_component_keys(&file)
            .expect("the shared reference resolves in the leaf");
    }

    /// The reference findings of `expr` when nothing is declared.
    fn undeclared_references(expr: &crate::Expr) -> Vec<StructuralError> {
        let mut errors = Vec::new();
        references_in_scope(
            expr,
            &NameScope::Set(&|_| false),
            &HashMap::new(),
            &LocalScope::document(),
            "/rhs",
            0,
            &mut errors,
            &mut RefWalkSeen::default(),
        );
        errors
    }

    #[test]
    fn a_shared_rhs_can_be_checked_under_equivalent_binders() {
        let mut rhs = crate::Expr::Variable("i".into());
        for _ in 0..32 {
            let faq = |names: [&str; 2]| {
                crate::Expr::operator(crate::ExpressionNode {
                    op: "faq".into(),
                    output_idx: Some(names.map(str::to_owned).into()),
                    expr: Some(Box::new(rhs.clone())),
                    ..Default::default()
                })
            };
            rhs = crate::Expr::operator(crate::ExpressionNode {
                op: "+".into(),
                args: vec![faq(["i", "j"]), faq(["j", "i"])],
                ..Default::default()
            });
        }
        let errors = undeclared_references(&rhs);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn shared_rhs_is_checked_again_outside_its_binder() {
        let shared = crate::Expr::operator(crate::ExpressionNode {
            op: "-".into(),
            args: vec![crate::Expr::Variable("i".into())],
            ..Default::default()
        });
        let bound = crate::Expr::operator(crate::ExpressionNode {
            op: "faq".into(),
            output_idx: Some(vec!["i".into()]),
            expr: Some(Box::new(shared.clone())),
            ..Default::default()
        });
        let rhs = crate::Expr::operator(crate::ExpressionNode {
            op: "+".into(),
            args: vec![bound, shared.clone(), shared],
            ..Default::default()
        });
        let errors = undeclared_references(&rhs);
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|error| {
            matches!(error.code, StructuralErrorCode::UndefinedVariable)
                && error.path == "/rhs"
                && error.details["variable"] == "i"
        }));
    }

    #[test]
    fn each_definition_comes_after_what_it_reads() {
        // 0 reads 1, 1 reads 2; 3 is independent; 4 and 5 read each other.
        let deps = vec![vec![1], vec![2], vec![], vec![], vec![5], vec![4]];
        let order = dependency_first_order(&deps);
        let at = |i: usize| order.iter().position(|&o| o == i).unwrap();
        assert_eq!(order.len(), deps.len());
        assert!(at(2) < at(1) && at(1) < at(0), "{order:?}");
        // On the cycle, the one entered first is placed last.
        assert!(at(5) < at(4), "{order:?}");
    }

    /// esm-spec §4.9.6 "the two walks must see the same tree": a causal
    /// self-read the definition's body makes (`index(v, j - 1)` with `v`
    /// bound to `s`) makes `s` a recurrence candidate, so its self-edge is
    /// no `observed_cycle`; a body that reads `s` whole does not.
    #[test]
    fn a_self_read_inside_a_body_makes_a_recurrence_candidate() {
        let doc = |body: serde_json::Value| {
            serde_json::json!({
                "esm": "2.4.0", "metadata": {"name": "self_read_in_body"},
                "index_sets": {"steps": {"kind": "interval", "size": 4}},
                "models": {"M": {
                    "operators": {"prev2": {"params": ["v", "j"], "body": body}},
                    "variables": {"s": {"type": "unknown", "shape": ["steps"], "units": "1"}},
                    "equations": [{"lhs": "s", "rhs": {"op": "faq", "args": [], "output_idx": ["k"],
                        "ranges": {"k": {"from": "steps"}},
                        "expr": {"op": "ifelse", "args": [{"op": "<=", "args": ["k", 1]}, 1.0,
                            {"op": "apply_operator", "args": [], "name": "prev2",
                             "bindings": {"v": "s", "j": "k"}}]}}}]
                }}
            })
        };
        let cycle = |body| {
            let file = crate::parse::load_string(&doc(body).to_string()).expect("loads");
            crate::validate(&file)
                .structural_errors
                .iter()
                .any(|e| matches!(e.code, StructuralErrorCode::ObservedCycle))
        };
        let offset = serde_json::json!({"op": "*", "args": [
            {"op": "index", "args": ["v", {"op": "-", "args": ["j", 1]}]}, 2.0]});
        assert!(
            !cycle(offset),
            "a self-read inside the body is a recurrence"
        );
        let whole = serde_json::json!({"op": "*", "args": ["v", 2.0]});
        assert!(cycle(whole), "a bare self-read through the body is a cycle");
    }

    #[test]
    fn a_promoted_shape_does_not_depend_on_the_equation_order() {
        // `k` reads `u` [c] and `w`, defined after it over [c, l].
        let doc = serde_json::json!({
            "esm": "2.0.0", "metadata": {"name": "order_probe"},
            "index_sets": {"c": {"kind": "interval", "size": 3},
                           "l": {"kind": "interval", "size": 2}},
            "models": {"M": {
                "variables": {
                    "u": {"type": "parameter", "shape": ["c"], "default": 1.0},
                    "v": {"type": "parameter", "shape": ["c", "l"], "default": 1.0},
                    "k": {"type": "unknown"}, "w": {"type": "unknown"},
                    "s": {"type": "unknown", "default": 0.0}},
                "equations": [
                    {"lhs": "k", "rhs": {"op": "*", "args": ["u", "w"]}},
                    {"lhs": "w", "rhs": {"op": "*", "args": [2, "v"]}},
                    {"lhs": {"op": "D", "args": ["s"], "wrt": "t"}, "rhs": 0.0}
                ]
            }}
        });
        let file = crate::parse::load_string(&doc.to_string()).expect("loads");
        let model = file.models.as_ref().expect("models")["M"].clone();
        let shapes = promoted_var_shapes(&model);
        assert_eq!(
            shapes.get("k"),
            Some(&vec!["c".to_string(), "l".to_string()]),
            "{shapes:?}"
        );
    }
}
