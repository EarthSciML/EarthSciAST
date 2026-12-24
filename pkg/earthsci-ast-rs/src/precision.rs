//! Working precision of the evaluator — `domain.element_type` (esm-spec §11.3).
//!
//! # What `element_type: "Float32"` means
//!
//! It means the evaluator computes in **binary32, rounding once per
//! operation** — not "store f32, compute f64". The distinction is not
//! cosmetic: it decides answers. `100 * ((100 - 73.5) / 100) / (100 - 73.5)`
//! is exactly `1.0` in binary64 and `0.99999994` in binary32, and downstream
//! a comparison against such a residual decides which rows a relational model
//! emits at all. A field stored as f32 but multiplied in f64 reproduces
//! neither.
//!
//! # Representation
//!
//! Values keep their `f64` carrier (`Value::Scalar(f64)`, `ArrayD<f64>`); what
//! changes is the arithmetic. Every operation in [`Precision::Float32`] mode
//! converts its operands to `f32`, applies the `f32` operation, and widens the
//! `f32` result back — so every live value is exactly representable in
//! binary32 and every rounding step is the binary32 one. Widening f32→f64 is
//! exact, so the carrier is invisible; this is genuine binary32 arithmetic, not
//! f64 arithmetic with a cast at the end.
//!
//! Two ingress rules keep that invariant total:
//!
//! * **Literals and bindings round on entry** (numbers in the AST, parameter
//!   values, state/observed/forcing reads, `t`), so a value that reaches an
//!   output without passing through any operator is still binary32.
//! * **Loop index bindings do NOT round.** They are integers, exact in `f64`,
//!   and are consumed as array subscripts. Index *arithmetic* (`i + 1`) still
//!   goes through the f32 kernels and so is exact only while every index stays
//!   below `2^24`; [`check_index_set_extent`] rejects a Float32 document whose
//!   declared index sets exceed that rather than let a subscript silently
//!   round.
//!
//! # Where the mode lives
//!
//! A thread-local, set by an RAII [`PrecisionGuard`] at each entry point that
//! has a document (and re-armed from the compiled artifact at each run entry,
//! so a compiled model carries its own precision). The kernels read it where
//! they resolve an operator, which is once per AST node on the taped path
//! and on the oracle's whole-array walks, and once per cell on its per-cell
//! walks — the same place the operator
//! name is already being matched.
//!
//! # Per-variable overrides
//!
//! A variable may declare its own [`ModelVariable::element_type`], overriding
//! the document's, and precision then propagates from the leaves of an
//! expression rather than being one global mode
//! ([`crate::precision_infer`]). Two thread-locals therefore exist, not one:
//!
//! * [`document()`] — what the document declared. The build-time GATES read
//!   this (the index-set extent check, the unsupported-operator set): they ask
//!   what the document is, not what the node under the cursor is.
//! * [`active()`] — the precision of the expression node being evaluated. The
//!   KERNELS read this. It starts at the document's and is re-armed by
//!   [`enter`] wherever the inference pass marked a precision boundary.
//!
//! With no `element_type` anywhere on a variable the two are always equal and
//! nothing is marked, so the machinery is inert.
//!
//! [`ModelVariable::element_type`]: crate::types::ModelVariable::element_type
//!
//! [`Precision::Float64`] is the default and takes the identical code path it
//! took before this module existed: `active()` returns `Float64`, every
//! `is_f32()` branch is not taken, and the f64 kernel tables are the same
//! tables. Float64 results are bit-unchanged by construction, not by testing.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use std::sync::Arc;

use crate::compile_error::CompileError;
use crate::operator_refs::{Instances, reference};

/// The minimum relative tolerance supported for a Float32 state (esm-spec §11.3.2).
pub(crate) const FLOAT32_RELTOL_FLOOR: f64 = 2.0 * f32::EPSILON as f64;

/// The evaluator's working floating-point precision.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash, Serialize)]
pub enum Precision {
    /// IEEE binary64 — the default, and the precision every document that does
    /// not say otherwise evaluates in.
    #[default]
    Float64,
    /// IEEE binary32, rounded per operation.
    Float32,
}

impl Precision {
    /// Parse a `domain.element_type` string.
    ///
    /// `None` (the field absent) is [`Precision::Float64`], the built-in evaluator default.
    ///
    /// # Errors
    ///
    /// [`CompileError::UnsupportedElementType`] for any other spelling. The
    /// schema `enum` already restricts the field to the two names, but a
    /// document reaching the evaluator has not necessarily been schema-checked,
    /// and quietly treating an unknown element type as f64 is the exact silent
    /// fallback this module exists to remove.
    pub fn from_element_type(s: Option<&str>) -> Result<Self, CompileError> {
        match s {
            None | Some("Float64") => Ok(Precision::Float64),
            Some("Float32") => Ok(Precision::Float32),
            Some(other) => Err(CompileError::UnsupportedElementType {
                element_type: other.to_string(),
            }),
        }
    }

    /// Is this the binary32 mode?
    #[inline(always)]
    #[must_use]
    pub fn is_f32(self) -> bool {
        matches!(self, Precision::Float32)
    }

    /// Round a value to this precision. Identity in [`Precision::Float64`].
    #[inline(always)]
    #[must_use]
    pub fn round(self, v: f64) -> f64 {
        match self {
            Precision::Float64 => v,
            Precision::Float32 => v as f32 as f64,
        }
    }

    /// The `domain.element_type` spelling.
    #[must_use]
    pub fn element_type(self) -> &'static str {
        match self {
            Precision::Float64 => "Float64",
            Precision::Float32 => "Float32",
        }
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for f32 {}
    impl Sealed for f64 {}
}

/// A scalar exchanged with an external integrator by the compiled RHS.
pub trait StateScalar: sealed::Sealed + Copy + Send + Sync + 'static {
    const PRECISION: Precision;
    fn widen(self) -> f64;
    fn narrow(value: f64) -> Self;

    #[doc(hidden)]
    fn widen_slice(values: &[Self]) -> std::borrow::Cow<'_, [f64]>;
    #[doc(hidden)]
    fn as_f64_mut(values: &mut [Self]) -> Option<&mut [f64]>;
}

impl StateScalar for f32 {
    const PRECISION: Precision = Precision::Float32;
    fn widen(self) -> f64 {
        f64::from(self)
    }
    fn narrow(value: f64) -> Self {
        value as f32
    }
    fn widen_slice(values: &[Self]) -> std::borrow::Cow<'_, [f64]> {
        values
            .iter()
            .copied()
            .map(Self::widen)
            .collect::<Vec<_>>()
            .into()
    }
    fn as_f64_mut(_: &mut [Self]) -> Option<&mut [f64]> {
        None
    }
}

impl StateScalar for f64 {
    const PRECISION: Precision = Precision::Float64;
    fn widen(self) -> f64 {
        self
    }
    fn narrow(value: f64) -> Self {
        value
    }
    fn widen_slice(values: &[Self]) -> std::borrow::Cow<'_, [f64]> {
        values.into()
    }
    fn as_f64_mut(values: &mut [Self]) -> Option<&mut [f64]> {
        Some(values)
    }
}

/// Whether a variable's evaluation precision is bound by the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecisionSource {
    /// Working precision fixed by a declaration or by the legacy root default.
    Declared(Precision),
    /// Binary64 by default, eligible for an explicit external precision choice.
    Unspecified,
}

/// The first esm version at which a root that declares no
/// `domain.element_type` leaves its precision unspecified (esm-spec §11.3.3).
/// An older root that omits it declares binary64.
pub(crate) const UNSPECIFIED_PRECISION_SINCE: (u32, u32, u32) = (2, 4, 0);

pub(crate) fn omitted_element_type(version: Option<&str>) -> &'static str {
    let parts = version.and_then(crate::diagnostic::parse_semver);
    if parts.is_some_and(|v| v >= UNSPECIFIED_PRECISION_SINCE) {
        "unspecified"
    } else {
        "Float64"
    }
}

/// Return the source of a variable's working precision (esm-spec §11.3.3).
/// Pass `None` for the document default, including reaction species and parameters.
pub fn precision_source(
    document: &crate::types::EsmFile,
    variable: Option<&crate::types::ModelVariable>,
) -> Result<PrecisionSource, CompileError> {
    let declared = variable
        .and_then(|v| v.element_type.as_deref())
        .or_else(|| {
            document
                .domain
                .as_ref()
                .and_then(|d| d.element_type.as_deref())
        });
    match declared {
        Some(p) => Ok(PrecisionSource::Declared(Precision::from_element_type(
            Some(p),
        )?)),
        None if omitted_element_type(Some(&document.esm)) == "unspecified" => {
            Ok(PrecisionSource::Unspecified)
        }
        None => Ok(PrecisionSource::Declared(Precision::Float64)),
    }
}

/// Precision of a variable crossing evaluation groups (§11.3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "precision", rename_all = "snake_case")]
pub enum VariablePrecisionRecord {
    /// A variable whose working precision is fixed by the ESM document.
    Declared { element_type: Precision },
    /// An unspecified variable with consumer-selected storage.
    Unspecified { between_groups: Precision },
}

/// Working and storage precision of one group of equations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GroupPrecisionRecord {
    /// The working precision for unspecified variables in this group.
    pub evaluation: Precision,
    /// Storage precision of each state held in this group.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub state: BTreeMap<String, Precision>,
}

/// Precision metadata an external integrator attaches to its results (§11.3.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrecisionRecord {
    esm_precision_record: &'static str,
    /// Every variable read or written, keyed by flattened name.
    pub variables: BTreeMap<String, VariablePrecisionRecord>,
    /// Every evaluation group, keyed by group name.
    pub groups: BTreeMap<String, GroupPrecisionRecord>,
    /// Consumer-owned precisions, including algebra and table storage.
    /// Each entry is a precision spelling or a map from name to spelling.
    pub integrator: BTreeMap<String, serde_json::Value>,
}

impl Default for PrecisionRecord {
    fn default() -> Self {
        Self {
            esm_precision_record: "1.0",
            variables: BTreeMap::new(),
            groups: BTreeMap::new(),
            integrator: BTreeMap::new(),
        }
    }
}

impl PrecisionRecord {
    /// Serialize the versioned precision record as compact, sorted JSON.
    pub fn canonical_json(&self) -> Result<String, serde_json::Error> {
        let mut value = serde_json::to_value(self)?;
        value.sort_all_objects();
        serde_json::to_string(&value)
    }
}

thread_local! {
    /// The precision the current thread evaluates in. Written only through
    /// [`PrecisionGuard`], which restores the previous value on drop, so a
    /// nested build/solve cannot leak a mode to its caller.
    static ACTIVE: Cell<Precision> = const { Cell::new(Precision::Float64) };
    /// The precision the current DOCUMENT declared, which [`ACTIVE`] starts at
    /// and which the build-time gates ask about. Written only through
    /// [`EnvGuard`].
    static DOCUMENT: Cell<Precision> = const { Cell::new(Precision::Float64) };
    /// Per-variable element-type overrides for the current document, keyed by
    /// every spelling a consumer may use (bare and namespaced). Empty — and
    /// therefore inert — for every document that declares none. Written only
    /// through [`EnvGuard`].
    static VARS: RefCell<Arc<VarPrecisions>> = RefCell::new(Arc::new(VarPrecisions::default()));
    /// The binary32 variables whose value reaches an equality or `join.on`
    /// key in the current document, by fully scoped name, read where external
    /// data is rounded on ingress ([`refuse_inexact_key`]). Written only
    /// through [`KeyColumnsGuard`].
    static KEY_COLUMNS: RefCell<Arc<HashSet<String>>> = RefCell::new(Arc::default());
}

/// Restores the enclosing key-column set when dropped.
#[must_use = "the key-column set is restored as soon as the guard is dropped"]
pub struct KeyColumnsGuard {
    prev: Arc<HashSet<String>>,
}

impl Drop for KeyColumnsGuard {
    fn drop(&mut self) {
        KEY_COLUMNS.with(|k| *k.borrow_mut() = Arc::clone(&self.prev));
    }
}

/// Arm the binary32 key variables of the current document, by fully scoped
/// name (`Model.var`, `Model.Sub.var`).
pub fn enter_key_columns(names: HashSet<String>) -> KeyColumnsGuard {
    let prev = KEY_COLUMNS.with(|k| std::mem::replace(&mut *k.borrow_mut(), Arc::new(names)));
    KeyColumnsGuard { prev }
}

/// Refuse external data about to be rounded into a binary32 key column when
/// binary32 cannot hold one of its values (esm-spec §11.3.3 P8,
/// `key_precision_insufficient`): narrowing it would merge distinct keys.
/// `name` is the fully scoped name of the variable the data fills, and only
/// that spelling matches: a variable of the same bare name in another model
/// is not a key. `Ok` for a variable that is not a binary32 key.
///
/// # Errors
///
/// The refusal message, starting with the code, naming the variable and the
/// first value binary32 cannot represent.
pub fn refuse_inexact_key(name: &str, values: impl IntoIterator<Item = f64>) -> Result<(), String> {
    if of_variable(name).is_f32() && is_key_column(name) {
        check_f32_key_values(name, values)?;
    }
    Ok(())
}

/// Is the variable spelled `name`, fully scoped, a binary32 key column of the
/// current document ([`enter_key_columns`])?
pub(crate) fn is_key_column(name: &str) -> bool {
    KEY_COLUMNS.with(|k| k.borrow().contains(name))
}

/// The repair the `key_precision_insufficient` and `mixed_element_type`
/// refusals suggest (esm-spec §11.3.1). Every operator's operands must
/// agree, including comparison operands, and an arithmetic result must
/// agree with its destination.
pub(crate) const PRECISION_REMEDY: &str = "align the effective element types of the operands \
     and the destination, including explicit variable declarations that override \
     domain.element_type. For a calculation that needs \"Float64\", use it for the whole \
     calculation. A comparison needs matching operand types and yields a flag usable at \
     either precision";

/// Refuse `values` for the binary32 key `name` when binary32 cannot hold one
/// of them (esm-spec §11.3.3 P8, `key_precision_insufficient`).
pub(crate) fn check_f32_key_values(
    name: &str,
    values: impl IntoIterator<Item = f64>,
) -> Result<(), String> {
    match values
        .into_iter()
        .find(|v| v.is_finite() && f64::from(*v as f32) != *v)
    {
        Some(bad) => Err(format!(
            "key_precision_insufficient: {name} is binary32 and its supplied data holds {bad}, \
             which binary32 cannot represent (it would round to {}); {} (esm-spec §11.3.3 P8)",
            f64::from(bad as f32),
            PRECISION_REMEDY
        )),
        None => Ok(()),
    }
}

/// The per-variable element types a document declared.
///
/// Keyed by variable name under EVERY spelling a later stage may use: the bare
/// authored name and, once flattening has namespaced it, `Model.name`. Lookup
/// additionally falls back to the last dotted segment, so a consumer holding a
/// namespaced name still resolves a bare registration.
#[derive(Debug, Default, Clone)]
pub struct VarPrecisions {
    by_name: HashMap<String, Precision>,
    /// The names that DECLARED an `element_type`, for diagnostics: `Model.name`
    /// from [`Self::from_declarations`], the bare name from [`Self::insert`]. The
    /// table itself also records every other variable at the document's
    /// precision (see [`Self::from_declarations`]), and those are not
    /// overrides.
    declared: std::collections::BTreeSet<String>,
    /// Model-local subsystem spellings (`Sub.var`) the models disagree on.
    /// [`Self::get`] answers `None` for these rather than falling back to the
    /// bare last segment, which would name some other, top-level variable.
    disputed: std::collections::HashSet<String>,
}

/// One model's variables as [`VarPrecisions::from_declarations`] reads them:
/// the model name, each top-level variable's name and declared
/// `element_type` spelling, and each variable of each of its subsystems (at
/// any depth) under its dotted path below the model.
#[derive(Debug, Default)]
pub struct ModelDeclarations<'a> {
    /// The model's key in the document.
    pub model: &'a str,
    /// `(variable, declared element_type)` for the model's own variables.
    pub variables: Vec<(&'a str, Option<&'a str>)>,
    /// `(Sub.path.variable, declared element_type)` for its subsystems'.
    pub subsystem_variables: Vec<(String, Option<String>)>,
}

impl VarPrecisions {
    /// The per-variable table for a document (esm-spec §11.3.1).
    ///
    /// EMPTY — the inert fast path — when no variable declares an
    /// `element_type`, a subsystem's included. Otherwise every model variable
    /// is recorded under its `Model.name` spelling at its EFFECTIVE precision
    /// (its declaration, else `document`), so a qualified lookup never falls
    /// through to a bare name another model registered. Bare names are recorded
    /// for `selected` (the model being built) when there is one, for the only
    /// model when there is one, and otherwise only where every model that has
    /// the name agrees on its precision: two models may both declare an `x`,
    /// and a mount makes that the ordinary case (a Float32 leaf beside a
    /// Float64 assembly).
    ///
    /// A SUBSYSTEM variable is recorded the same way under the two spellings
    /// the build uses for it: the full `Model.Sub.path.var` (a provider key, a
    /// flattened name) and the model-local `Sub.path.var` (a mounted rule's
    /// name, which is what per-rule arming looks up). Without the latter a
    /// lookup of `Sub.var` would fall back to its last segment and find a
    /// top-level `var` of another precision, or the document's. The model-local
    /// spelling follows the same selection rule as a bare name, with two
    /// refinements. The SELECTED model's spelling replaces a full spelling it
    /// collides with (a top-level model named `Sub` with its own `var`):
    /// building `selected`, `Sub.var` names the mounted variable. Without a
    /// selection the full spelling is kept, since a flattened build names the
    /// mounted variable `Model.Sub.var`, and a spelling the models disagree on
    /// is recorded as disputed, so [`Self::get`] does not answer it with an
    /// unrelated top-level `var`.
    ///
    /// # Errors
    ///
    /// [`CompileError::UnsupportedElementType`] for a spelling that is neither
    /// `"Float64"` nor `"Float32"`.
    pub fn from_declarations(
        models: &[ModelDeclarations<'_>],
        document: Precision,
        selected: Option<&str>,
    ) -> Result<Self, CompileError> {
        let mut out = VarPrecisions::default();
        let mut any = false;
        // `(model, model-local spelling, effective precision)`, top-level
        // variables and subsystem variables alike.
        let mut effective: Vec<(&str, &str, Precision)> = Vec::new();
        for m in models {
            let subs = m
                .subsystem_variables
                .iter()
                .map(|(path, et)| (path.as_str(), et.as_deref()));
            for (v, et) in m.variables.iter().copied().chain(subs) {
                // Absent means the document's — NOT `from_element_type(None)`,
                // which is the built-in default Float64.
                let p = match et {
                    Some(_) => Precision::from_element_type(et)?,
                    None => document,
                };
                if et.is_some() {
                    any = true;
                    out.declared.insert(format!("{}.{v}", m.model));
                }
                effective.push((m.model, v, p));
            }
        }
        if !any {
            return Ok(VarPrecisions::default());
        }
        let bare_from = selected.or(if models.len() == 1 {
            Some(models[0].model)
        } else {
            None
        });
        let mut bare: HashMap<&str, Option<Precision>> = HashMap::new();
        for (m, v, p) in &effective {
            out.by_name.insert(format!("{m}.{v}"), *p);
            match bare_from {
                Some(sel) if sel == *m => {
                    bare.insert(v, Some(*p));
                }
                Some(_) => {}
                None => {
                    let e = bare.entry(v).or_insert(Some(*p));
                    if *e != Some(*p) {
                        *e = None;
                    }
                }
            }
        }
        for (v, p) in bare {
            match p {
                Some(p) if bare_from.is_some() => {
                    out.by_name.insert(v.to_string(), p);
                }
                Some(p) => {
                    out.by_name.entry(v.to_string()).or_insert(p);
                }
                None if v.contains('.') && !out.by_name.contains_key(v) => {
                    out.disputed.insert(v.to_string());
                }
                // A bare name the models disagree on is recorded under no
                // spelling, as before.
                None => {}
            }
        }
        Ok(out)
    }

    /// Record `name`'s declared precision (also under `Model.name` when
    /// `model` is given).
    pub fn insert(&mut self, model: Option<&str>, name: &str, p: Precision) {
        self.declared.insert(name.to_string());
        self.by_name.insert(name.to_string(), p);
        if let Some(m) = model {
            self.by_name.insert(format!("{m}.{name}"), p);
        }
    }

    /// The declared precision of `name`, or `None` if it declared none.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Precision> {
        if let Some(p) = self.by_name.get(name) {
            return Some(*p);
        }
        // A consumer may hold a namespaced spelling of a bare registration
        // (flattening prefixes) or the reverse.
        let tail = name.rsplit('.').next()?;
        if tail == name || self.disputed.contains(name) {
            return None;
        }
        self.by_name.get(tail).copied()
    }

    /// Every name that declared an element type (spelled as `declared` records
    /// it), in sort order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.declared.iter().map(String::as_str)
    }

    /// Does this document declare any per-variable element type at all?
    ///
    /// False is the fast path every existing document takes: no inference pass
    /// runs, no boundary marker is inserted, and every ingress site rounds
    /// exactly as it did before.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// Every variable of every subsystem under `subsystems` (a raw
/// `Model.subsystems` map), at any depth, as `(Sub.path.variable, declared
/// element_type)` — the input [`VarPrecisions::from_declarations`] reads.
#[must_use]
pub fn subsystem_declarations(
    subsystems: Option<&serde_json::Value>,
) -> Vec<(String, Option<String>)> {
    subsystems
        .and_then(serde_json::Value::as_object)
        .map(subsystem_declarations_in)
        .unwrap_or_default()
}

/// [`subsystem_declarations`] over a raw `(name, component)` sequence.
#[must_use]
pub fn subsystem_declarations_in<'a>(
    subsystems: impl IntoIterator<Item = (&'a String, &'a serde_json::Value)>,
) -> Vec<(String, Option<String>)> {
    fn walk<'a>(
        subs: impl IntoIterator<Item = (&'a String, &'a serde_json::Value)>,
        prefix: &str,
        out: &mut Vec<(String, Option<String>)>,
    ) {
        for (name, sub) in subs {
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            if let Some(vars) = sub.get("variables").and_then(serde_json::Value::as_object) {
                for (v, d) in vars {
                    out.push((
                        format!("{path}.{v}"),
                        d.get("element_type")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string),
                    ));
                }
            }
            if let Some(nested) = sub.get("subsystems").and_then(serde_json::Value::as_object) {
                walk(nested, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(subsystems, "", &mut out);
    out
}

/// The precision the current thread is evaluating in.
#[inline(always)]
#[must_use]
pub fn active() -> Precision {
    ACTIVE.with(Cell::get)
}

/// Shorthand for `active().is_f32()`.
#[inline(always)]
#[must_use]
pub fn is_f32() -> bool {
    active().is_f32()
}

/// Round `v` to the active precision (identity under Float64).
#[inline(always)]
#[must_use]
pub fn round(v: f64) -> f64 {
    active().round(v)
}

/// The precision the current DOCUMENT declared.
///
/// This is what the build-time gates ask (index-set extents, the operators with
/// no binary32 form): they are properties of the document, not of the node
/// under the cursor. Use [`active()`] for anything that computes a value.
#[inline(always)]
#[must_use]
pub fn document() -> Precision {
    DOCUMENT.with(Cell::get)
}

/// The element type declared for `name`, or the document's if it declared none.
///
/// The ingress sites — a host-supplied parameter, a provider-fetched column, a
/// caller `const_array` — round to THIS rather than to [`active()`]: they fill
/// a named variable, and an exempt variable's data must arrive unrounded or the
/// first read of it is already wrong. Expression evaluation does not need it:
/// the inference pass has already marked the boundaries and [`active()`] is
/// correct at every node.
#[inline]
#[must_use]
pub fn of_variable(name: &str) -> Precision {
    VARS.with(|v| v.borrow().get(name)).unwrap_or_else(document)
}

/// Does the current document declare any per-variable element type?
#[inline]
#[must_use]
pub fn has_variable_overrides() -> bool {
    VARS.with(|v| !v.borrow().is_empty())
}

/// One variable that declares its own element type, or `None` when the
/// document declares no override at all.
///
/// The name is what a refusal has to carry: `has_variable_overrides` answers
/// "is there one" and a diagnostic that cannot say WHICH variable made the
/// document unlowerable sends the author looking through the whole file.
/// Lowest name in sort order, so the diagnostic is deterministic rather than
/// hash-order.
#[must_use]
pub fn first_variable_override() -> Option<String> {
    VARS.with(|v| v.borrow().names().min().map(str::to_string))
}

/// The current document's per-variable element types.
#[must_use]
pub fn variable_precisions() -> Arc<VarPrecisions> {
    VARS.with(|v| Arc::clone(&v.borrow()))
}

/// A document's whole precision environment: what it declared, and the
/// per-variable overrides that refine it.
///
/// Carried on the compiled artifacts ([`crate::problem::EsmProblem`] and the two
/// backends) and re-armed at every run entry, for the same reason the document
/// precision alone already was: a solve happens long after the build's guard has
/// been dropped, so an artifact that remembered only "Float32" would evaluate
/// its binary64 key columns in binary32 at run time — and get exactly the
/// corruption the declaration exists to prevent. Cheap to clone: the table is
/// behind an [`Arc`] and is shared, never copied.
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// The document's `domain.element_type`.
    pub document: Precision,
    /// The per-variable `element_type` overrides it declared.
    pub variables: Arc<VarPrecisions>,
}

impl Env {
    /// Snapshot the environment currently armed on this thread.
    #[must_use]
    pub fn capture() -> Env {
        Env {
            document: document(),
            variables: variable_precisions(),
        }
    }

    /// Arm this environment until the returned guard is dropped.
    pub fn enter(&self) -> EnvGuard {
        enter_env(self.document, Arc::clone(&self.variables))
    }

    /// The effective precision of a variable in this document.
    pub fn variable(&self, name: &str) -> Precision {
        self.variables.get(name).unwrap_or(self.document)
    }

    /// Is the DOCUMENT's declared precision binary32?
    #[inline(always)]
    #[must_use]
    pub fn is_f32(&self) -> bool {
        self.document.is_f32()
    }
}

/// Restores the enclosing document precision and per-variable table when
/// dropped. Held for the lifetime of one build/solve.
#[must_use = "the precision environment is restored as soon as the guard is dropped"]
pub struct EnvGuard {
    prev_doc: Precision,
    prev_active: Precision,
    prev_vars: Arc<VarPrecisions>,
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        DOCUMENT.with(|c| c.set(self.prev_doc));
        ACTIVE.with(|c| c.set(self.prev_active));
        VARS.with(|v| *v.borrow_mut() = Arc::clone(&self.prev_vars));
    }
}

/// Arm the whole precision environment for one document: its declared
/// precision (which [`active()`] also starts at) and its per-variable
/// overrides.
pub fn enter_env(doc: Precision, vars: Arc<VarPrecisions>) -> EnvGuard {
    let prev_doc = DOCUMENT.with(|c| c.replace(doc));
    let prev_active = ACTIVE.with(|c| c.replace(doc));
    let prev_vars = VARS.with(|v| std::mem::replace(&mut *v.borrow_mut(), vars));
    EnvGuard {
        prev_doc,
        prev_active,
        prev_vars,
    }
}

/// Restores the enclosing [`Precision`] when dropped.
#[must_use = "the precision is restored as soon as the guard is dropped"]
pub struct PrecisionGuard {
    prev: Precision,
}

impl Drop for PrecisionGuard {
    fn drop(&mut self) {
        ACTIVE.with(|c| c.set(self.prev));
    }
}

/// Evaluate in `p` until the returned guard is dropped.
pub fn enter(p: Precision) -> PrecisionGuard {
    let prev = ACTIVE.with(|c| c.replace(p));
    PrecisionGuard { prev }
}

/// Evaluate at `name`'s effective precision until the returned guard is
/// dropped: the working precision of an equation that stores into `name`
/// (esm-spec §11.3.1).
///
/// `None` — no guard at all — unless the document declares a per-variable
/// `element_type`; without one every equation runs at the document's
/// precision, which is already in force.
#[must_use]
pub fn enter_variable(name: &str) -> Option<PrecisionGuard> {
    has_variable_overrides().then(|| enter(of_variable(name)))
}

/// Largest integer every binary32 value below it represents exactly.
///
/// Index arithmetic shares the value kernels (there is no integer type in the
/// expression language), so a subscript above this would round.
pub const F32_EXACT_INT_LIMIT: i64 = 1 << 24;

/// Reject an index-set extent a Float32 subscript could not address exactly.
///
/// # Errors
///
/// [`CompileError::Float32Unsupported`] naming the index set.
pub fn check_index_set_extent(name: &str, size: i64) -> Result<(), CompileError> {
    if size > F32_EXACT_INT_LIMIT {
        return Err(CompileError::Float32Unsupported {
            construct: format!("index set `{name}` of size {size}"),
            reason: format!(
                "index expressions share the value kernels, so a subscript above \
                 2^24 ({F32_EXACT_INT_LIMIT}) would round under \
                 `domain.element_type: \"Float32\"`"
            ),
        });
    }
    Ok(())
}

/// Refuse an index expression evaluated in binary32 whose statically computed
/// range reaches past `2^24` in magnitude (CONFORMANCE_SPEC §5.18.1).
///
/// Index arithmetic shares the value kernels, so a subscript is exact only
/// while every value it produces stays within `2^24`. Capping each index-set
/// extent ([`check_index_set_extent`]) does not keep a compound subscript
/// exact: the flat offset `layer * 200000 + c` over two small extents reaches
/// twenty million. The range of each `index` subscript, and of each of its
/// subexpressions, is computed by interval arithmetic over the loop ranges the
/// build knows (a `faq` range written as an interval or drawn from a sized
/// index set). A subexpression that reads anything else — a parameter, a
/// state — has no static range and is not bounded here.
///
/// A subscript is checked where it is evaluated in binary32, which is where
/// the evaluator computes it: the precision of the variable its equation
/// defines ([`of_variable`], the document's for an equation that defines
/// none), re-armed by every precision boundary the inference pass marked
/// ([`crate::precision_infer::MARKER_OP`]). So a binary32 variable's equation
/// in a binary64 document is checked, and a binary64 subtree of a binary32
/// document is not.
///
/// # Errors
///
/// [`CompileError::Float32Unsupported`] naming the first such subscript.
pub fn check_subscript_ranges(
    equations: &[crate::types::Equation],
    index_sets: &HashMap<String, crate::types::IndexSet>,
) -> Result<(), CompileError> {
    check_subscript_ranges_with_instances(equations, index_sets, None, false)
}

pub(crate) fn check_subscript_ranges_with_instances<'a>(
    equations: impl IntoIterator<Item = &'a crate::types::Equation>,
    index_sets: &HashMap<String, crate::types::IndexSet>,
    ops: Option<&Instances>,
    defer_derived_ranges: bool,
) -> Result<(), CompileError> {
    use crate::classification::{LhsFormRef, lhs_form_ref};
    if !document().is_f32() && !has_variable_overrides() {
        return Ok(());
    }
    for eq in equations {
        let prec = match lhs_form_ref(&eq.lhs) {
            LhsFormRef::Derivative(v) | LhsFormRef::Bare(v) => of_variable(v),
            LhsFormRef::Expression => document(),
        };
        for side in [&eq.lhs, &eq.rhs] {
            check_expr_subscript_ranges(side, prec, index_sets, ops, defer_derived_ranges)?;
        }
    }
    Ok(())
}

pub(crate) fn check_expr_subscript_ranges(
    expr: &crate::types::Expr,
    prec: Precision,
    index_sets: &HashMap<String, crate::types::IndexSet>,
    ops: Option<&Instances>,
    defer_derived_ranges: bool,
) -> Result<(), CompileError> {
    if (prec.is_f32() || has_variable_overrides())
        && let Some(bad) = (SubscriptRanges {
            index_sets,
            ops,
            defer_derived_ranges,
        })
        .first_over(expr, prec, &mut Vec::new())
    {
        return Err(CompileError::Float32Unsupported {
            construct: format!("index expression `{bad}`"),
            reason: format!(
                "it is evaluated in binary32 and its range, over the loop ranges \
                 known at build, reaches past 2^24 ({F32_EXACT_INT_LIMIT}), so binary32 \
                 subscript arithmetic would round and read the wrong cell"
            ),
        });
    }
    Ok(())
}

/// The walk of [`check_subscript_ranges`].
struct SubscriptRanges<'a> {
    index_sets: &'a HashMap<String, crate::types::IndexSet>,
    ops: Option<&'a Instances>,
    defer_derived_ranges: bool,
}

impl SubscriptRanges<'_> {
    /// The loop range `spec` binds, when the build knows it.
    fn loop_range(&self, spec: &crate::types::RangeSpec) -> Option<(f64, f64)> {
        use crate::types::RangeSpec;
        match spec {
            // Value invention can resolve an empty set to [1, 0].
            RangeSpec::Interval([lo, hi]) if lo > hi => None,
            RangeSpec::Interval([lo, hi]) => Some((*lo as f64, *hi as f64)),
            RangeSpec::Strided(r) => crate::types::SteppedRange::from(*r)
                .hull()
                .map(|[lo, hi]| (lo as f64, hi as f64)),
            RangeSpec::IndexSetRef { from, of: None } => {
                let set = self.index_sets.get(from)?;
                let n = match set.kind.as_str() {
                    "interval" => set.size?,
                    "categorical" => i64::try_from(set.members.as_ref()?.len()).ok()?,
                    _ => return None,
                };
                Some((1.0, n as f64))
            }
            _ => None,
        }
    }

    /// The first `index` subscript at or below `e` with a subexpression
    /// evaluated in binary32 whose range exceeds `2^24` in magnitude. `prec`
    /// is the precision `e` is evaluated in; `loops` holds the enclosing loop
    /// symbols' ranges, innermost last.
    fn first_over<'e>(
        &self,
        e: &'e crate::types::Expr,
        prec: Precision,
        loops: &mut Vec<(&'e str, Option<(f64, f64)>)>,
    ) -> Option<crate::types::Expr> {
        use crate::types::RangeSpec;
        let crate::types::Expr::Operator(node) = e else {
            return None;
        };
        let prec = crate::precision_infer::marker_precision(node).unwrap_or(prec);
        if let Some(ops) = self.ops
            && let Some(call) = reference(e)
        {
            // Substitute at the body's reads so unused bindings are skipped
            // and live ones inherit the precision and loops at their reads.
            let body = ops.instance(&call).ok()?.bound_body(&call);
            return self.first_over(&body, prec, &mut loops.clone());
        }
        let outer = loops.len();
        for (sym, spec) in node.ranges.iter().flatten() {
            // A resolved empty interval leaves no tuple at which to evaluate
            // the FAQ. An unresolved derived range may become empty, so wait
            // for value invention. The literal singleton output always has size one.
            let skip = match spec {
                RangeSpec::Interval([lo, hi]) => lo > hi,
                RangeSpec::Strided(_) => spec.count() == Some(0),
                RangeSpec::IndexSetRef { from, .. } if self.defer_derived_ranges => self
                    .index_sets
                    .get(from)
                    .is_some_and(|set| set.kind == "derived" && set.from_faq.is_some()),
                _ => false,
            };
            if skip
                && crate::faq::is_faq_op(&node.op)
                && !(sym == "1"
                    && node
                        .output_idx
                        .as_ref()
                        .is_some_and(|out| out.contains(sym)))
            {
                loops.truncate(outer);
                return None;
            }
            loops.push((sym.as_str(), self.loop_range(spec)));
        }
        let mut found = None;
        if node.op == "index" {
            for sub in node.args.iter().skip(1) {
                let mut over = false;
                range_of(sub, prec, loops, self.ops, &mut over);
                if over {
                    found = Some(sub.clone());
                    break;
                }
            }
        }
        if found.is_none() {
            node.for_each_child(&mut |child| {
                if found.is_none() {
                    found = self.first_over(child, prec, loops);
                }
            });
        }
        loops.truncate(outer);
        found
    }
}

/// The range of `e` over `loops` by interval arithmetic, or `None` when `e`
/// reads something without a static range. Sets `over` when `e` or any of its
/// subexpressions is evaluated in binary32 and ranges past `2^24` in magnitude.
fn range_of(
    e: &crate::types::Expr,
    prec: Precision,
    loops: &[(&str, Option<(f64, f64)>)],
    ops: Option<&Instances>,
    over: &mut bool,
) -> Option<(f64, f64)> {
    use crate::types::Expr;
    let r = match e {
        Expr::Integer(n) => Some((*n as f64, *n as f64)),
        Expr::Number(v) => Some((*v, *v)),
        Expr::Variable(name) => loops
            .iter()
            .rev()
            .find(|(s, _)| *s == name)
            .and_then(|(_, r)| *r),
        Expr::Operator(node) => {
            if let Some(inner) = crate::precision_infer::marker_precision(node) {
                return range_of(node.args.first()?, inner, loops, ops, over);
            }
            if let Some(ops) = ops
                && let Some(call) = reference(e)
            {
                let body = ops.instance(&call).ok()?.bound_body(&call);
                return range_of(&body, prec, loops, Some(ops), over);
            }
            let args: Vec<Option<(f64, f64)>> = node
                .args
                .iter()
                .map(|a| range_of(a, prec, loops, ops, over))
                .collect();
            let all = || args.iter().copied().collect::<Option<Vec<_>>>();
            let hull = |pts: &[f64]| {
                pts.iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| {
                        (lo.min(x), hi.max(x))
                    })
            };
            match (node.op.as_str(), args.len()) {
                ("-", 1) => args[0].map(|a| (-a.1, -a.0)),
                ("+" | "-" | "*", _) => {
                    let mut args = args.into_iter();
                    let first = args.next()??;
                    args.try_fold(first, |a, b| {
                        let b = b?;
                        let acc = match node.op.as_str() {
                            "+" => (a.0 + b.0, a.1 + b.1),
                            "-" => (a.0 - b.1, a.1 - b.0),
                            _ => hull(&[a.0 * b.0, a.0 * b.1, a.1 * b.0, a.1 * b.1]),
                        };
                        *over |= prec.is_f32() && range_over_limit(acc);
                        Some(acc)
                    })
                }
                ("/", 2) => {
                    let (a, b) = (args[0]?, args[1]?);
                    (b.0 > 0.0 || b.1 < 0.0)
                        .then(|| hull(&[a.0 / b.0, a.0 / b.1, a.1 / b.0, a.1 / b.1]))
                }
                ("floor", 1) => args[0].map(|a| (a.0.floor(), a.1.floor())),
                ("ceil", 1) => args[0].map(|a| (a.0.ceil(), a.1.ceil())),
                ("abs", 1) => args[0].map(|a| {
                    let m = a.0.abs().max(a.1.abs());
                    if a.0 <= 0.0 && a.1 >= 0.0 {
                        (0.0, m)
                    } else {
                        (a.0.abs().min(a.1.abs()), m)
                    }
                }),
                ("min", _) => all()?
                    .into_iter()
                    .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1))),
                ("max", _) => all()?
                    .into_iter()
                    .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1))),
                ("ifelse", 3) => {
                    let (a, b) = (args[1]?, args[2]?);
                    Some((a.0.min(b.0), a.1.max(b.1)))
                }
                _ => None,
            }
        }
    };
    *over |= prec.is_f32() && r.is_some_and(range_over_limit);
    r
}

fn range_over_limit((lo, hi): (f64, f64)) -> bool {
    lo.abs().max(hi.abs()) > F32_EXACT_INT_LIMIT as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscript_range_checks_each_left_fold_accumulator() {
        let expr = serde_json::from_value(serde_json::json!({
            "op": "+", "args": ["i", 10000000, 7000000, -10000000, -7000000]
        }))
        .unwrap();
        let mut over = false;
        let range = range_of(
            &expr,
            Precision::Float32,
            &[("i", Some((1.0, 2.0)))],
            None,
            &mut over,
        );
        assert_eq!(range, Some((1.0, 2.0)));
        assert!(over);
    }

    #[test]
    fn external_precision_record_serializes_with_sorted_keys() {
        let mut record = PrecisionRecord::default();
        record.variables.insert(
            "Z".into(),
            VariablePrecisionRecord::Unspecified {
                between_groups: Precision::Float32,
            },
        );
        record.variables.insert(
            "A".into(),
            VariablePrecisionRecord::Declared {
                element_type: Precision::Float64,
            },
        );
        record.groups.insert(
            "evaluation".into(),
            GroupPrecisionRecord {
                evaluation: Precision::Float32,
                state: BTreeMap::new(),
            },
        );
        assert_eq!(
            record.canonical_json().unwrap(),
            concat!(
                r#"{"esm_precision_record":"1.0","groups":{"evaluation":{"evaluation":"Float32"}},"integrator":{},"variables":{"A":{"element_type":"Float64","precision":"declared"},"#,
                r#""Z":{"between_groups":"Float32","precision":"unspecified"}}}"#,
            )
        );
    }

    #[test]
    fn default_is_float64_and_round_is_identity() {
        assert_eq!(active(), Precision::Float64);
        // A value with no binary32 representation survives untouched.
        let v = 0.1_f64;
        assert_eq!(round(v).to_bits(), v.to_bits());
    }

    #[test]
    fn guard_sets_and_restores() {
        assert!(!is_f32());
        {
            let _g = enter(Precision::Float32);
            assert!(is_f32());
            assert_eq!(round(0.1_f64), 0.1_f32 as f64);
            {
                let _inner = enter(Precision::Float64);
                assert!(!is_f32());
            }
            assert!(
                is_f32(),
                "the inner guard restores Float32, not the default"
            );
        }
        assert!(!is_f32());
    }

    #[test]
    fn element_type_parsing() {
        assert_eq!(
            Precision::from_element_type(None).unwrap(),
            Precision::Float64
        );
        assert_eq!(
            Precision::from_element_type(Some("Float64")).unwrap(),
            Precision::Float64
        );
        assert_eq!(
            Precision::from_element_type(Some("Float32")).unwrap(),
            Precision::Float32
        );
        // Not a silent fallback to f64.
        assert!(Precision::from_element_type(Some("Float16")).is_err());
        assert!(Precision::from_element_type(Some("float32")).is_err());
    }

    #[test]
    fn index_set_extent_gate() {
        assert!(check_index_set_extent("rows", F32_EXACT_INT_LIMIT).is_ok());
        let err = check_index_set_extent("rows", F32_EXACT_INT_LIMIT + 1).unwrap_err();
        assert!(format!("{err}").contains("rows"), "{err}");
    }

    /// Source data rounded into a binary32 key column is refused when binary32
    /// cannot hold it, matched by fully scoped name only: a same-named
    /// variable of another model, a non-key column, a representable key and a
    /// binary64 document pass.
    #[test]
    fn inexact_source_key_is_refused() {
        let codes = [2_265_007_010.0, 2_265_007_015.0];
        let keys = HashSet::from(["K.scc".to_string()]);
        {
            let _env = enter_env(Precision::Float32, Arc::default());
            let _keys = enter_key_columns(keys.clone());
            let err = refuse_inexact_key("K.scc", codes).unwrap_err();
            assert!(err.starts_with("key_precision_insufficient"), "{err}");
            assert!(err.contains("K.scc") && err.contains("2265007010"), "{err}");
            assert!(refuse_inexact_key("Other.scc", codes).is_ok());
            assert!(refuse_inexact_key("scc", codes).is_ok());
            assert!(refuse_inexact_key("K.other", codes).is_ok());
            assert!(refuse_inexact_key("K.scc", [1.0, 16_777_216.0]).is_ok());
        }
        let _env = enter_env(Precision::Float64, Arc::default());
        let _keys = enter_key_columns(keys);
        assert!(refuse_inexact_key("K.scc", codes).is_ok());
    }
}
