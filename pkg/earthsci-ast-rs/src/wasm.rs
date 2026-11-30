//! WASM bindings for earthsci-ast
//!
//! This module provides WebAssembly bindings for use with TypeScript/JavaScript.
//!
//! The whole module is gated on `feature = "wasm"` at its `mod` declaration in
//! `lib.rs`, so items here carry no per-item `wasm` gate; the ODE-solver
//! exports are additionally gated on `feature = "solve"` alone.

use crate::{
    EsmFile, graph::component_graph as rust_component_graph, load_string as rust_load_string,
    stoichiometric_matrix, substitute_in_model, substitute_in_reaction_system,
    to_json as rust_to_json, validate as rust_validate,
};
use wasm_bindgen::prelude::*;

/// The string `JsValue` every fallible export throws: `"{context}: {error}"`.
/// One constructor so the per-site `map_err(|e| JsValue::from_str(...))`
/// closures cannot drift in shape.
fn js_err<E: std::fmt::Display>(context: &str) -> impl Fn(E) -> JsValue + '_ {
    move |e| JsValue::from_str(&format!("{context}: {e}"))
}

/// Serialize any `Serialize` value to a plain JS object (never an ES `Map`),
/// so JS callers get uniform dot-access across every export. All exports go
/// through this one helper — previously some returned `Map`s and some plain
/// objects depending on which serializer they used.
fn to_js<T: serde::Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true);
    value
        .serialize(&serializer)
        .map_err(js_err("Serialization error"))
}

/// Load an ESM file from JSON string (WASM version)
#[wasm_bindgen]
pub fn load_string(json_str: &str) -> Result<JsValue, JsValue> {
    let esm_file = rust_load_string(json_str).map_err(js_err("Load error"))?;
    to_js(&esm_file)
}

/// Serialize an ESM file to a JSON string (WASM version)
#[wasm_bindgen]
pub fn to_json(esm_file_js: &JsValue) -> Result<String, JsValue> {
    let esm_file: EsmFile = serde_wasm_bindgen::from_value(esm_file_js.clone())
        .map_err(js_err("Deserialization error"))?;

    rust_to_json(&esm_file).map_err(js_err("Save error"))
}

/// Validate an ESM file (WASM version)
#[wasm_bindgen]
pub fn validate(json_str: &str) -> Result<JsValue, JsValue> {
    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;

    let result = rust_validate(&esm_file);
    to_js(&result)
}

/// The document format a math export names: `"markdown"` (LaTeX math) or
/// `"typst"`.
fn math_format(format: &str) -> Result<crate::DocumentFormat, JsValue> {
    match format {
        "markdown" => Ok(crate::DocumentFormat::Markdown),
        "typst" => Ok(crate::DocumentFormat::Typst),
        other => Err(JsValue::from_str(&format!(
            "Format error: `{other}` is not `markdown` or `typst`"
        ))),
    }
}

/// Print one expression or equation (JSON text) as math, with its own names
/// declared ([`crate::print_math`] under [`crate::expression_names`]).
/// `format` is `"markdown"` (LaTeX) or `"typst"`.
#[wasm_bindgen]
pub fn print_math(expr_json: &str, format: &str) -> Result<String, JsValue> {
    let expr: serde_json::Value = serde_json::from_str(expr_json).map_err(js_err("Parse error"))?;
    Ok(crate::print_math(
        &expr,
        &crate::expression_names(&expr),
        math_format(format)?,
    ))
}

/// Read one expression or equation written as math under the declared names
/// (`names_json`, a JSON array of strings) and return it as canonical JSON
/// text ([`crate::parse_math`]). `format` is `"markdown"` (LaTeX) or
/// `"typst"`.
#[wasm_bindgen]
pub fn parse_math(text: &str, names_json: &str, format: &str) -> Result<String, JsValue> {
    let names: Vec<String> = serde_json::from_str(names_json).map_err(js_err("Parse error"))?;
    let expr =
        crate::parse_math(text, &names, math_format(format)?).map_err(js_err("Parse error"))?;
    serde_json::to_string(&expr).map_err(js_err("Serialization error"))
}

/// Print a whole document (JSON text) as a Markdown or Typst source document
/// ([`crate::print_document`]). `format` is `"markdown"` or `"typst"`.
/// Throws when `json` is not a JSON object.
#[wasm_bindgen]
pub fn print_document(json: &str, format: &str) -> Result<String, JsValue> {
    let doc: serde_json::Value = serde_json::from_str(json).map_err(js_err("Parse error"))?;
    let serde_json::Value::Object(doc) = doc else {
        return Err(JsValue::from_str(
            "Parse error: a document is a JSON object",
        ));
    };
    Ok(crate::print_document(&doc, math_format(format)?))
}

/// Read a whole document written in `format` — `"markdown"`, `"typst"` or
/// `"json"` — without throwing on what the text says: an editor calls this on
/// every keystroke, and a text that does not read is the normal case there.
///
/// Returns `{ document: string | null, diagnostics: Diagnostic[] }`, where
/// `document` is the document as JSON text (canonical form for Markdown and
/// Typst, the text itself for JSON) or `null` when it does not read, and
/// `Diagnostic = { severity: "error", code: string, message: string,
/// line?: number, column?: number }` (1-based). The Markdown and Typst readers
/// refuse a text as a whole and report no position; JSON does. Throws only for
/// an unknown `format`.
#[wasm_bindgen]
pub fn parse_document(text: &str, format: &str) -> Result<JsValue, JsValue> {
    let report = document_read_report(text, format).map_err(|m| JsValue::from_str(&m))?;
    // `document: null` must arrive as `null`, not as a missing key.
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_maps_as_objects(true)
        .serialize_missing_as_null(true);
    serde::Serialize::serialize(&report, &serializer).map_err(js_err("Serialization error"))
}

/// [`parse_document`]'s result as a JSON value; `Err` only for an unknown
/// format.
pub(crate) fn document_read_report(text: &str, format: &str) -> Result<serde_json::Value, String> {
    let diagnostic = |code: &str, message: String, at: Option<(usize, usize)>| {
        let mut d = serde_json::json!({ "severity": "error", "code": code, "message": message });
        if let Some((line, column)) = at {
            d["line"] = line.into();
            d["column"] = column.into();
        }
        d
    };
    let read = match format {
        "json" => match serde_json::from_str::<serde_json::Value>(text) {
            Ok(serde_json::Value::Object(_)) => Ok(text.to_string()),
            Ok(_) => Err(diagnostic(
                crate::diagnostic::codes::PARSE_ERROR,
                "a document is a JSON object".to_string(),
                None,
            )),
            Err(e) => Err(diagnostic(
                crate::diagnostic::codes::PARSE_ERROR,
                e.to_string(),
                Some((e.line(), e.column())),
            )),
        },
        "markdown" | "typst" => {
            let format = if format == "markdown" {
                crate::DocumentFormat::Markdown
            } else {
                crate::DocumentFormat::Typst
            };
            match crate::parse_document(text, format) {
                Ok(doc) => Ok(doc.to_string()),
                Err(e) => Err(diagnostic(e.code, e.message, None)),
            }
        }
        other => {
            return Err(format!(
                "Format error: `{other}` is not `markdown`, `typst` or `json`"
            ));
        }
    };
    Ok(match read {
        Ok(doc) => serde_json::json!({ "document": doc, "diagnostics": [] }),
        Err(d) => serde_json::json!({ "document": null, "diagnostics": [d] }),
    })
}

/// In-memory sources from a `{path: text}` JSON object and a `{NAME: value}`
/// JSON object (either may be empty text).
fn parse_sources(files_json: &str, vars_json: &str) -> Result<crate::Sources, JsValue> {
    let map = |s: &str, what: &str| -> Result<indexmap::IndexMap<String, String>, JsValue> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(Default::default());
        }
        serde_json::from_str(s).map_err(js_err(&format!("{what} parse error")))
    };
    let mut sources = crate::Sources::new();
    for (path, text) in map(files_json, "Files")? {
        sources.insert_file(&path, text);
    }
    for (name, value) in map(vars_json, "Vars")? {
        sources.insert_var(name, value);
    }
    Ok(sources)
}

/// The files a document reaches by reference, transitively, that the host has
/// not supplied yet ([`crate::missing_refs`]).
///
/// `doc_text` is the document at `doc_path` (its extension picks the reader:
/// `.md` Markdown, `.typ` Typst, anything else JSON). `files_json` is a JSON
/// object `{path: text}` of the files fetched so far, and `vars_json` a JSON
/// object `{NAME: value}` that `${NAME}` in a ref expands to. Paths are
/// absolute (`/esd/grids/a.esm`; a relative one is taken as rooted at `/`) or
/// `http(s)` URLs; `.` and `..` are collapsed. Returns the missing paths in
/// that form, sorted; fetch them, add them to the files and call again until
/// the list is empty, then call [`resolve_refs`]. Never throws for what the
/// document says: an error the load would report is left to `resolve_refs`.
#[wasm_bindgen]
pub fn missing_refs(
    doc_text: &str,
    doc_path: &str,
    files_json: &str,
    vars_json: &str,
) -> Result<Vec<String>, JsValue> {
    let sources = parse_sources(files_json, vars_json)?;
    Ok(crate::missing_refs(doc_text, doc_path, &sources))
}

/// The document at `doc_path`, loaded with every reference read from the
/// supplied files and returned self-contained, as JSON text
/// ([`crate::resolve_refs`]): ready for [`validate`], [`solve`],
/// [`Problem::build`] and every other export that takes a document, with no
/// file access. Arguments as [`missing_refs`], plus `metaparameters_json`,
/// an optional JSON object `{NAME: integer}` binding the document's open
/// metaparameters (a grid's `NX`, say; esm-spec §9.7.6) — omit it or pass
/// `""` for the defaults. Throws the load's error (a file still missing is the
/// ordinary unresolved-ref error, naming it).
#[wasm_bindgen]
pub fn resolve_refs(
    doc_text: &str,
    doc_path: &str,
    files_json: &str,
    vars_json: &str,
    metaparameters_json: Option<String>,
) -> Result<String, JsValue> {
    let sources = parse_sources(files_json, vars_json)?;
    let metaparameters: std::collections::BTreeMap<String, i64> =
        match metaparameters_json.as_deref().map(str::trim) {
            None | Some("") => Default::default(),
            Some(s) => serde_json::from_str(s).map_err(js_err("Metaparameters parse error"))?,
        };
    let file = crate::resolve_refs(doc_text, doc_path, &sources, &metaparameters)
        .map_err(js_err("Load error"))?;
    rust_to_json(&file).map_err(js_err("Save error"))
}

/// Substitute expressions in ESM file (WASM version)
#[wasm_bindgen]
pub fn substitute(json_str: &str, bindings_str: &str) -> Result<String, JsValue> {
    use crate::Expr;

    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;

    // Parse bindings as JSON object
    let bindings: serde_json::Value =
        serde_json::from_str(bindings_str).map_err(js_err("Bindings parse error"))?;

    // Convert bindings to Expr objects
    let mut expr_bindings = std::collections::HashMap::new();
    if let serde_json::Value::Object(obj) = bindings {
        for (key, value) in obj {
            let expr = match value {
                serde_json::Value::Number(n) => {
                    if let Some(f) = n.as_f64() {
                        Expr::Number(f)
                    } else {
                        return Err(JsValue::from_str(&format!(
                            "Invalid number in bindings: {n}"
                        )));
                    }
                }
                serde_json::Value::String(s) => {
                    // Try to parse as number first, otherwise treat as variable
                    if let Ok(f) = s.parse::<f64>() {
                        Expr::Number(f)
                    } else {
                        Expr::Variable(s)
                    }
                }
                _ => {
                    return Err(JsValue::from_str(&format!(
                        "Unsupported binding type for key '{key}': {value:?}"
                    )));
                }
            };
            expr_bindings.insert(key, expr);
        }
    }

    let mut result_file = esm_file.clone();

    // Apply substitutions to all models
    if let Some(ref mut models) = result_file.models {
        for model in models.values_mut() {
            *model = substitute_in_model(model, &expr_bindings);
        }
    }

    // Apply substitutions to reaction systems if present
    if let Some(ref mut reactions) = result_file.reaction_systems {
        for reaction_system in reactions.values_mut() {
            *reaction_system = substitute_in_reaction_system(reaction_system, &expr_bindings);
        }
    }

    // Convert back to JSON string
    rust_to_json(&result_file).map_err(js_err("Save error"))
}

/// Compute stoichiometric matrix (WASM version)
#[wasm_bindgen]
pub fn compute_stoichiometric_matrix(reaction_system_str: &str) -> Result<JsValue, JsValue> {
    let reaction_system: crate::ReactionSystem =
        serde_json::from_str(reaction_system_str).map_err(js_err("Parse error"))?;

    let matrix = stoichiometric_matrix(&reaction_system);
    to_js(&matrix)
}

/// Introspect the **flattened** simulation inputs of an `.esm` file (gt-5ws).
///
/// Runs the same `flatten` pass [`solve`] uses, then reports the exact
/// parameter and state names it will accept — already namespaced — together
/// with their defaults and units, plus the system's independent variables. Use
/// this to build a Run UI without guessing the flattened names: the keys
/// returned here are exactly the keys to pass back in `params` / `ic`.
///
/// Returns `{ parameters: Var[], states: Var[], independentVariables: string[] }`
/// where `Var = { name: string, default: number | null, units: string | null }`.
/// A system whose `independentVariables` is not `["t"]` still has an
/// undiscretized spatial operator; discretized (array-op) PDEs report `["t"]`
/// here and run in the browser like any other file (EarthSciAST-akz).
#[wasm_bindgen]
pub fn simulate_inputs(json_str: &str) -> Result<JsValue, JsValue> {
    use crate::types::ModelVariable;
    use indexmap::IndexMap;

    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;
    let flat = crate::flatten(&esm_file).map_err(js_err("Flatten error"))?;

    let to_vars = |vars: &IndexMap<String, ModelVariable>| -> Vec<serde_json::Value> {
        vars.iter()
            .map(|(name, mv)| {
                serde_json::json!({ "name": name, "default": mv.default, "units": mv.units })
            })
            .collect()
    };

    // Each state's `kind`, so a host can tell a settable initial condition from
    // one the solver is going to overwrite. Without it every Run UI re-derives
    // the distinction by walking the raw `.esm` itself — the same rule written
    // twice, in a language that cannot see what flattening already resolved.
    let algebraic: std::collections::HashSet<String> =
        crate::simulate::algebraic_state_names(&flat)
            .into_iter()
            .collect();
    let mut states = to_vars(&flat.state_variables);
    for state in &mut states {
        let kind = match state.get("name").and_then(|n| n.as_str()) {
            Some(name) if algebraic.contains(name) => "algebraic",
            _ => "differential",
        };
        state["kind"] = serde_json::Value::from(kind);
    }

    let out = serde_json::json!({
        "parameters": to_vars(&flat.parameters),
        "states": states,
        "independentVariables": flat.independent_variables,
    });

    to_js(&out)
}

/// Run a simulation in the browser (WASM version, gt-5ws / spike S1).
///
/// Flattens and solves the `.esm` file through diffsol's Faer backend, entirely
/// client-side. Pure-ODE / 0-D box models and — since the `simulate_array` wasm
/// gate was lifted (EarthSciAST-akz) — array-op and discretized-PDE
/// files both run here through the same dispatch the native backend uses.
///
/// Arguments:
/// - `json_str`: the `.esm` file as a JSON string.
/// - `t0`, `t_end`: the integration interval.
/// - `params_str`: JSON object mapping parameter name → value (`{}` for none).
/// - `ic_str`: JSON object mapping state name → initial value (`{}` to use the
///   model's `default`s).
/// - `opts_str`: JSON object, all fields optional —
///   `{ "alg": "bdf"|"sdirk"|"erk", "abstol": f64, "reltol": f64,
///      "maxiters": u32, "outputPoints": u32, "outputObserved": string[] }`.
///   `outputObserved` names observed variables (bare or qualified) whose
///   values the solve records at every output time; an ARRAY-valued observed
///   is only readable (`Solution.field`, `Solution.observed`) when named here,
///   and its cells are appended to the state rows as `name[i,j,…]`. `maxiters` caps accepted
///   integrator steps and leaves the run uncapped when omitted. `outputPoints` samples the
///   solution at that many evenly spaced times in `[t0, t_end]` (nice for
///   plotting); omit it to get the solver's natural step grid. The names are
///   the canonical SciML ones (`API_SPEC.md` §4); the pre-harmonization
///   `solver` / `maxSteps` spellings are still accepted as aliases so an
///   existing host keeps working.
/// - `progress`: optional observer, called as `progress(fraction, t, step)`
///   once before the first step and then after **every** accepted step.
///   `fraction` is the covered share of `[t0, t_end]`, clamped to `[0, 1]`.
///   Return **`false`** to cancel the run. A cancel is NOT an error: the call
///   resolves with the trajectory computed so far and `metadata.retcode ===
///   "Terminated"`. Any other return value — including `undefined`, which is
///   what a callback with no `return` gives — continues. A callback that throws
///   is treated as a cancel.
///
///   It is called on every step and is **not throttled here**: the integrator
///   has no portable clock (`Instant::now()` panics on `wasm32-unknown-unknown`),
///   so a host that wants to rate-limit should do it in JS, where
///   `performance.now()` works. Keep it cheap — a 0-D model can accept
///   thousands of steps in a fraction of a second.
///
/// Returns a JS object `{ time: number[], state: number[][],
/// stateVariableNames: string[], retcode: string, metadata: {...} }` where
/// `state[i][k]` is variable `stateVariableNames[i]` at `time[k]`, and
/// `retcode` is the SciML return code — `"Success"` means the run reached
/// `t_end`, anything else means it stopped early and the trajectory ends there.
///
/// Named `solve`, not `simulate`: `simulate` is deleted in every binding
/// (`esm-libraries-spec.md` §2.5.1). This export builds the EsmProblem and solves
/// it in one call because a `wasm_bindgen` boundary cannot hand a host a
/// `EsmProblem` handle without a lifetime story JS has no way to honour.
#[cfg(feature = "solve")]
#[wasm_bindgen]
pub fn solve(
    json_str: &str,
    t0: f64,
    t_end: f64,
    params_str: &str,
    ic_str: &str,
    opts_str: &str,
    progress: Option<js_sys::Function>,
) -> Result<JsValue, JsValue> {
    use crate::problem::{ProblemOptions, esm_problem, solve as rust_solve};

    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;

    let opts = parse_solve_options(opts_str, t0, t_end, progress)?;

    // Build once, then solve — the same two steps every native caller takes,
    // collapsed here for a host that runs a document ONCE. A host that runs the
    // same document repeatedly should hold a [`Problem`] instead and pay for the
    // build once.
    let prob = esm_problem(
        &esm_file,
        (t0, t_end),
        ProblemOptions {
            p: parse_binding_map(params_str, "Params")?,
            u0: parse_binding_map(ic_str, "Initial-conditions")?,
            rhs: crate::problem::Rhs::Always,
            ..Default::default()
        },
    )
    .map_err(js_err("EsmProblem build error"))?;
    let sol = rust_solve(&prob, &opts).map_err(js_err("Solve error"))?;

    to_js(&solution_json(&sol))
}

/// A JSON `{name: number}` map, empty when the string is.
///
/// Shared by [`solve`], [`observed_fields`] and [`Problem`] so the three cannot
/// disagree about what an empty binding map means.
fn parse_binding_map(
    s: &str,
    what: &str,
) -> Result<std::collections::HashMap<String, f64>, JsValue> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    serde_json::from_str(s).map_err(js_err(&format!("{what} parse error")))
}

/// [`solve`]'s options object, including the progress observer.
///
/// Factored out so the free function and [`Problem::solve`] read the SAME
/// spelling of `alg` / `solver`, the same `outputPoints`, and the same cancel
/// convention. Two parsers for one options object is two behaviours waiting to
/// diverge.
#[cfg(feature = "solve")]
fn parse_solve_options(
    opts_str: &str,
    t0: f64,
    t_end: f64,
    progress: Option<js_sys::Function>,
) -> Result<crate::simulate::SolveOptions, JsValue> {
    use crate::simulate::{Alg, Flow, Progress, ProgressFn, SolveOptions};

    let opts_json: serde_json::Value = {
        let s = opts_str.trim();
        if s.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(s).map_err(js_err("Options parse error"))?
        }
    };

    let mut opts = SolveOptions::default();
    // Canonical `alg` first, the pre-harmonization `solver` as an alias.
    let alg_name = opts_json
        .get("alg")
        .or_else(|| opts_json.get("solver"))
        .and_then(|v| v.as_str());
    if let Some(s) = alg_name {
        opts.alg =
            Alg::from_name(s).ok_or_else(|| JsValue::from_str(&format!("Unknown alg '{s}'")))?;
    }
    // `Some(v)`: `SolveOptions::{abstol,reltol}` are `Option<f64>` so that "the
    // caller said nothing" stays distinguishable from "the caller asked for the
    // default value" -- esm-spec §2.2.2 puts the document's `solver` block
    // between the two. A key absent from the options JSON leaves `None` and lets
    // the document win.
    if let Some(v) = opts_json.get("abstol").and_then(|v| v.as_f64()) {
        opts.abstol = Some(v);
    }
    if let Some(v) = opts_json.get("reltol").and_then(|v| v.as_f64()) {
        opts.reltol = Some(v);
    }
    if let Some(v) = opts_json
        .get("maxiters")
        .or_else(|| opts_json.get("maxSteps"))
        .and_then(|v| v.as_u64())
    {
        opts.maxiters = Some(v as usize);
    }
    if let Some(n) = opts_json.get("outputPoints").and_then(|v| v.as_u64()) {
        opts.sample_evenly(t0, t_end, n as usize);
    }
    // Array-valued observeds are appended to the solution as per-cell rows
    // only when asked for (`SolveOptions::output_observed`); read them back
    // with `Solution.field` / `observed`. Names may be bare or qualified.
    if let Some(v) = opts_json.get("outputObserved") {
        opts.output_observed =
            serde_json::from_value(v.clone()).map_err(js_err("outputObserved parse error"))?;
    }

    // Positional `(fraction, t, step)` rather than an options object: this fires
    // on every accepted step, and allocating a JS object per step for values the
    // host already knows (it passed t0/t_end/maxSteps in) is pure overhead.
    //
    // Cancel is an explicit `=== false` and nothing else. Treating "falsy" as
    // cancel would make the most natural observer — `(f) => postMessage(f)`,
    // which returns `undefined` — abort on its first call.
    if let Some(cb) = progress {
        let observer: ProgressFn = std::sync::Arc::new(move |p: &Progress<'_>| {
            match cb.call3(
                &JsValue::NULL,
                &JsValue::from_f64(p.fraction()),
                &JsValue::from_f64(p.t),
                &JsValue::from_f64(p.step as f64),
            ) {
                Ok(v) => {
                    if v == JsValue::FALSE {
                        Flow::Cancel
                    } else {
                        Flow::Continue
                    }
                }
                // The observer threw. Stopping is the conservative reading: a
                // host whose progress reporting is broken should not be left
                // with a run it can no longer see or interrupt.
                Err(_) => Flow::Cancel,
            }
        });
        opts.progress = Some(observer);
    }
    Ok(opts)
}

/// A solution in the object shape [`solve`] has always returned.
#[cfg(feature = "solve")]
fn solution_json(sol: &crate::simulate::Solution) -> serde_json::Value {
    serde_json::json!({
        "time": sol.time,
        "state": sol.state,
        "stateVariableNames": sol.state_variable_names,
        // The SciML return code (esm-libraries-spec §2.5.3). A host tells "ran
        // to t_end" from "stopped early, here is why" by reading THIS, not by
        // comparing step counters or parsing an error string.
        "retcode": sol.retcode.name(),
        "metadata": metadata_json(sol),
    })
}

/// [`solve`]'s `metadata` object.
#[cfg(feature = "solve")]
fn metadata_json(sol: &crate::simulate::Solution) -> serde_json::Value {
    serde_json::json!({
        "alg": sol.metadata.alg,
        "nRhsCalls": sol.metadata.n_rhs_calls,
        "nJacobianCalls": sol.metadata.n_jacobian_calls,
        "nAcceptedSteps": sol.metadata.n_accepted_steps,
        "nRejectedSteps": sol.metadata.n_rejected_steps,
    })
}

/// Read back every build-time observed field of a document, evaluated once.
///
/// The counterpart to [`solve`] for a document with **no state variables**: a
/// `system_kind: "nonlinear"` file whose whole content is its observed graph has
/// nothing to integrate, `solve` refuses it with
/// [`SimulateError::NotDynamic`](crate::SimulateError::NotDynamic), and
/// `observed_field` is how such a document's results are read (API_SPEC §5.8).
/// Without this export a wasm host had no way to reach that path at all — the
/// only entry point that runs a model was `solve`, so a browser presented with a
/// state-free document could only hand it to the ODE solver and report whatever
/// the integrator said about a zero-length state vector.
///
/// Arguments mirror [`solve`]'s leading five. `t0`/`t_end` are the problem's
/// span: nothing here integrates over it, but construction takes a span and a
/// time-dependent loader is sampled against it. `params_str` and `ic_str` are
/// the same JSON `{name: number}` maps, bound as `p` and `u0`.
///
/// Returns `{ names: string[], fields: { [name]: { shape: number[], values:
/// number[] } } }`. `names` is [`EsmProblem::observed_field_names`] —
/// component-qualified, sorted, and the spelling that resolves however many
/// components the document has. `values` is the field in row-major (C) order,
/// and `shape` is empty for a rank-0 observed, whose `values` is then a single
/// number. Both are present for every name, so a host need not call twice.
///
/// A document that DOES have state variables is not an error here: it simply
/// reports whatever fields its build materialized, which for an ordinary ODE
/// model is usually none. Deciding which of the two entry points a document
/// wants is the host's job, and `names.length` is not the way to do it —
/// [`crate::classification`] answers it from the document.
#[wasm_bindgen]
pub fn observed_fields(
    json_str: &str,
    t0: f64,
    t_end: f64,
    params_str: &str,
    ic_str: &str,
) -> Result<JsValue, JsValue> {
    use crate::problem::{ProblemOptions, esm_problem, observed_field};

    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;

    let prob = esm_problem(
        &esm_file,
        (t0, t_end),
        ProblemOptions {
            p: parse_binding_map(params_str, "Params")?,
            u0: parse_binding_map(ic_str, "Initial-conditions")?,
            ..Default::default()
        },
    )
    .map_err(js_err("EsmProblem build error"))?;

    let names = prob.observed_field_names();
    let mut fields = serde_json::Map::with_capacity(names.len());
    for name in &names {
        // Every name came from `observed_field_names`, so a miss is a defect in
        // the resolver rather than a caller error — report it as one instead of
        // silently returning a short map.
        let a = observed_field(&prob, name).map_err(js_err(&format!("observed_field({name})")))?;
        fields.insert(
            name.clone(),
            serde_json::json!({
                "shape": a.shape(),
                "values": a.iter().copied().collect::<Vec<f64>>(),
            }),
        );
    }

    to_js(&serde_json::json!({ "names": names, "fields": fields }))
}

/// Compile a document's RHS onto the vectorized tape and report which rules
/// did NOT make it — WITHOUT integrating anything.
///
/// A rule the tape cannot compile makes [`solve`] refuse with
/// `compiler_refused_rule`, naming the first such rule. This runs the build
/// alone and names every one of them, without integrating anything.
///
/// Returns `{ nRules, nTaped, fallbacks: [{ rule, reason }, …] }`. A non-empty
/// `fallbacks` means the model has no tape at all: `native` (the default
/// compiler) refuses it, naming the first of them, and only the `interpreter`
/// can run it. See `esm-spec.md` §9.6.10
/// for the authoring patterns that keep rules vectorizable.
///
/// Files whose RHS is not array-compilable at all (pure scalar ODE systems)
/// report `nRules: 0` — they never build a tape and have nothing to fall back
/// from.
#[wasm_bindgen]
pub fn tape_report(json_str: &str) -> Result<JsValue, JsValue> {
    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;
    let compiled = match crate::simulate_array::ArrayCompiled::from_file(&esm_file) {
        Ok(c) => c,
        // Not an array model: no tape, nothing to report.
        Err(_) => {
            return to_js(&serde_json::json!({
                "nRules": 0, "nTaped": 0, "fallbacks": [],
            }));
        }
    };
    let report = compiled.debug_build_tape_report();
    let out = serde_json::json!({
        "nRules": report.n_rules,
        "nTaped": report.n_taped,
        "fallbacks": report.fallbacks.iter()
            .map(|(rule, reason)| serde_json::json!({"rule": rule, "reason": reason}))
            .collect::<Vec<_>>(),
    });
    to_js(&out)
}

/// Generate component graph for ESM file (WASM version)
#[wasm_bindgen]
pub fn component_graph(json_str: &str) -> Result<JsValue, JsValue> {
    let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;

    let graph = rust_component_graph(&esm_file);
    to_js(&graph)
}

/// Report the crate and supported-schema versions. (The native performance
/// feature flags were dropped from this report: they are never enabled in a
/// wasm build, so advertising them here was misleading.)
#[wasm_bindgen]
pub fn get_version_info() -> JsValue {
    let info = serde_json::json!({
        "library_version": crate::LIBRARY_VERSION,
        "schema_version": crate::SCHEMA_VERSION,
    });
    to_js(&info).unwrap_or(JsValue::NULL)
}

/// Benchmark parsing performance (WASM version)
#[wasm_bindgen]
pub fn benchmark_parsing(json_str: &str, iterations: u32) -> Result<f64, JsValue> {
    let start = js_sys::Date::now();

    for _ in 0..iterations {
        rust_load_string(json_str).map_err(js_err("Parse error"))?;
    }

    let end = js_sys::Date::now();
    let total_time = end - start;

    Ok(total_time / iterations as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_wasm_exports_compile() {
        let json = r#"
            {
              "esm": "2.0.0",
              "metadata": {
                "name": "Test Model",
                "description": "A simple test model for WASM exports"
              },
              "models": {
                "SimpleModel": {
                  "variables": {
                    "x": {
                      "type": "unknown",
                      "units": "m",
                      "default": 1.0
                    },
                    "k": {
                      "type": "parameter",
                      "default": 0.5
                    }
                  },
                  "equations": [
                    {
                      "lhs": {
                        "op": "D",
                        "args": [
                          "x"
                        ]
                      },
                      "rhs": {
                        "op": "*",
                        "args": [
                          "k",
                          "x"
                        ]
                      }
                    }
                  ]
                }
              }
            }
            "#;

        // Test that the core functions work (without WASM feature for regular tests)
        let esm_file = rust_load_string(json).expect("Should load valid ESM file");
        let graph = rust_component_graph(&esm_file);

        assert_eq!(graph.nodes.len(), 1, "Should have 1 model node");
        assert_eq!(graph.edges.len(), 0, "Should have no edges");
        assert_eq!(graph.nodes[0].id, "SimpleModel");

        println!("✓ New WASM export functions compile and core functionality works");
    }

    #[cfg(feature = "solve")]
    #[test]
    fn solve_options_take_output_observed() {
        let opts =
            parse_solve_options(r#"{"outputObserved": ["flux", "Grid.c2"]}"#, 0.0, 1.0, None)
                .unwrap_or_else(|_| panic!("parses"));
        assert_eq!(opts.output_observed, vec!["flux", "Grid.c2"]);
        let none = parse_solve_options("", 0.0, 1.0, None).unwrap_or_else(|_| panic!("parses"));
        assert!(none.output_observed.is_empty());
    }

    /// `parse_document` reports a text that does not read instead of throwing,
    /// with a position where the reader has one (JSON).
    #[test]
    fn document_read_report_never_throws_on_the_text() {
        let doc = serde_json::json!({ "esm": "2.0.0", "metadata": { "name": "D" } });
        let md = crate::print_document(doc.as_object().unwrap(), crate::DocumentFormat::Markdown);
        let ok = document_read_report(&md, "markdown").unwrap();
        assert_eq!(ok["diagnostics"], serde_json::json!([]));
        let back: serde_json::Value =
            serde_json::from_str(ok["document"].as_str().unwrap()).unwrap();
        assert_eq!(back["metadata"]["name"], "D");

        let bad = document_read_report("::model[\n", "typst").unwrap();
        assert!(bad["document"].is_null());
        assert_eq!(bad["diagnostics"][0]["code"], "parse_error");

        let json = document_read_report("{\n  \"esm\": ,\n}", "json").unwrap();
        assert!(json["document"].is_null());
        assert_eq!(json["diagnostics"][0]["line"], 2);

        assert!(document_read_report("", "yaml").is_err());
    }
}

// =============================================================================
// The Problem / Solution handles
// =============================================================================
//
// [`solve`] and [`observed_fields`] each build a problem, use it once, and throw
// it away, because a `wasm_bindgen` export cannot take one as an argument. That
// is right for a host that runs a document once — the app's Run button — and
// wrong for one that runs the same document repeatedly: a parameter sweep pays
// for flatten, value invention and compile on every member, and reading an
// observed back means solving a second time.
//
// `EsmProblem` is fully owned (`Rc<JsonValue>`, `Rc<Backend>`,
// `Rc<BuildProducts>`) and carries no lifetime, so it satisfies wasm-bindgen's
// `'static` bound and can be handed over as an opaque handle. What JS owes in
// exchange is DISPOSAL: a pointer-backed wasm-bindgen class is not reachable by
// the JavaScript garbage collector, so a handle that is never `free()`d leaks
// its compiled backend and every build product with it. Both classes below are
// `try`/`finally` material.
//
//   const prob = Problem.build(json, 0, 10, '{}', '{}', '{}')
//   try {
//     const sol = prob.solve('{"alg":"bdf"}')
//     try { console.log(sol.observed('NOx')) } finally { sol.free() }
//   } finally { prob.free() }

/// A built [`crate::problem::EsmProblem`], reusable across solves.
///
/// `Rc` rather than a bare value so a [`Solution`] can hold the problem it came
/// from: an observed's trajectory is a function of both, and making the host
/// pass the problem back in would let it pass a DIFFERENT one — silently
/// producing numbers from the wrong parameter bindings.
#[cfg(feature = "solve")]
#[wasm_bindgen]
pub struct Problem {
    inner: std::rc::Rc<crate::problem::EsmProblem>,
}

#[cfg(feature = "solve")]
#[wasm_bindgen]
impl Problem {
    /// Build a problem from a document. The arguments are [`solve`]'s leading
    /// five, and mean the same things.
    ///
    /// Not a `constructor`: wasm-bindgen constructors cannot be fallible in a
    /// way that reads well from JS, and building a document is the step most
    /// likely to fail.
    pub fn build(
        json_str: &str,
        t0: f64,
        t_end: f64,
        params_str: &str,
        ic_str: &str,
    ) -> Result<Problem, JsValue> {
        Problem::build_with(json_str, t0, t_end, params_str, ic_str, None)
    }

    /// [`Problem::build`] naming WHICH compiler builds the right-hand side
    /// (API_SPEC §5.8's closed vocabulary — `native`, `interpreter`, `xla`,
    /// `mtk`, `sympy`). `undefined` is `native`, and `native` is strict.
    ///
    /// A separate entry point rather than a sixth argument on `build`, because
    /// `build`'s five arguments are `solve`'s leading five and a host calls
    /// them positionally.
    #[wasm_bindgen(js_name = buildWith)]
    pub fn build_with(
        json_str: &str,
        t0: f64,
        t_end: f64,
        params_str: &str,
        ic_str: &str,
        compiler: Option<String>,
    ) -> Result<Problem, JsValue> {
        use crate::problem::{Compiler, ProblemOptions, Rhs, esm_problem};

        let compiler = match compiler.as_deref() {
            None | Some("") => None,
            Some(name) => Some(Compiler::parse_named(name).map_err(|m| JsValue::from_str(&m))?),
        };
        let esm_file = rust_load_string(json_str).map_err(js_err("Parse error"))?;
        let prob = esm_problem(
            &esm_file,
            (t0, t_end),
            ProblemOptions {
                p: parse_binding_map(params_str, "Params")?,
                u0: parse_binding_map(ic_str, "Initial-conditions")?,
                // `Auto`, not `Always`: a handle is also how a host inspects a
                // STATIC document, and `Always` would fail to build the very
                // documents `observed_field` exists to answer for. A host that
                // means to integrate calls `solve`, which says so with its own
                // error if there is nothing to integrate.
                rhs: Rhs::Auto,
                compiler,
                ..Default::default()
            },
        )
        .map_err(js_err("EsmProblem build error"))?;
        Ok(Problem {
            inner: std::rc::Rc::new(prob),
        })
    }

    /// The compiler that built this problem — API_SPEC §5.8's vocabulary
    /// spelling, e.g. `"native"`.
    pub fn compiler(&self) -> String {
        self.inner.compiler().as_str().to_string()
    }

    /// Where every rule landed:
    /// `{ compiler, nTaped, nOracle, fusedGroups, rules: [{ rule, kind,
    /// cadence, tier, reason }, …] }`.
    ///
    /// The host's only window into the build, and the one that answers the
    /// question `tapeReport` answers only half of: a rule that DID lower is
    /// named here too, with the cadence tier that says what it costs.
    #[wasm_bindgen(js_name = compilerReport)]
    pub fn compiler_report(&self) -> Result<JsValue, JsValue> {
        let report = self.inner.compiler_report();
        to_js(&serde_json::json!({
            "compiler": report.compiler().as_str(),
            "nTaped": report.n_taped(),
            "nOracle": report.n_oracle(),
            "fusedGroups": report.fused_groups(),
            "fusedInstructions": report.fused_instructions(),
            "rules": report.rules().iter().map(|r| serde_json::json!({
                "rule": r.rule,
                "kind": r.kind,
                "cadence": r.cadence,
                "tier": r.tier,
                "reason": r.reason,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Integrate, returning a [`Solution`] handle.
    ///
    /// `opts_str` and `progress` are [`solve`]'s, unchanged — including the
    /// `alg` / `solver` alias and the `=== false` cancel convention.
    pub fn solve(
        &self,
        opts_str: &str,
        progress: Option<js_sys::Function>,
    ) -> Result<Solution, JsValue> {
        let (t0, t_end) = self.inner.tspan();
        let opts = parse_solve_options(opts_str, t0, t_end, progress)?;
        let sol = crate::problem::solve(&self.inner, &opts).map_err(js_err("Solve error"))?;
        Ok(Solution {
            inner: sol,
            problem: self.inner.clone(),
        })
    }

    /// A NEW problem with different bindings, sharing this one's compiled
    /// right-hand side and build products (§2.5.5) — the point of holding a
    /// handle at all.
    ///
    /// Empty JSON leaves that half unchanged; `tspan_str` is `[t0, t_end]` or
    /// empty. The original is untouched, so a sweep keeps one problem and
    /// derives a member per point.
    pub fn remake(
        &self,
        params_str: &str,
        ic_str: &str,
        tspan_str: &str,
    ) -> Result<Problem, JsValue> {
        let tspan = {
            let s = tspan_str.trim();
            if s.is_empty() {
                None
            } else {
                let v: Vec<f64> = serde_json::from_str(s).map_err(js_err("Tspan parse error"))?;
                if v.len() != 2 {
                    return Err(JsValue::from_str("Tspan must be [t0, t_end]"));
                }
                Some((v[0], v[1]))
            }
        };
        let next = crate::problem::remake(
            &self.inner,
            &crate::problem::Remake {
                p: parse_binding_map(params_str, "Params")?,
                u0: parse_binding_map(ic_str, "Initial-conditions")?,
                tspan,
                callbacks: None,
            },
        )
        .map_err(js_err("Remake error"))?;
        Ok(Problem {
            inner: std::rc::Rc::new(next),
        })
    }

    /// One BUILD-time observed field, as `{ shape, values }` (API_SPEC §5.8).
    ///
    /// The handle form of [`observed_fields`]. For an observed of a document
    /// that integrates, ask the [`Solution`]: a build-time field is a constant
    /// and a trajectory is not.
    pub fn observed_field(&self, name: &str) -> Result<JsValue, JsValue> {
        let a = crate::problem::observed_field(&self.inner, name)
            .map_err(js_err(&format!("observed_field({name})")))?;
        to_js(&serde_json::json!({
            "shape": a.shape(),
            "values": a.iter().copied().collect::<Vec<f64>>(),
        }))
    }

    /// Every name [`Problem::observed_field`] can answer for, sorted.
    #[wasm_bindgen(js_name = observedFieldNames)]
    pub fn observed_field_names(&self) -> Vec<String> {
        self.inner.observed_field_names()
    }

    /// Flattened state-variable names, in solver order.
    #[wasm_bindgen(js_name = stateVariableNames)]
    pub fn state_variable_names(&self) -> Vec<String> {
        self.inner.state_variable_names()
    }

    /// Flattened parameter names.
    #[wasm_bindgen(js_name = parameterNames)]
    pub fn parameter_names(&self) -> Vec<String> {
        self.inner.parameter_names()
    }

    /// Whether there is anything to integrate. `false` means [`Problem::solve`]
    /// will refuse, and the results are read with
    /// [`Problem::observed_field`].
    #[wasm_bindgen(js_name = isDynamic)]
    pub fn is_dynamic(&self) -> bool {
        self.inner.is_dynamic()
    }

    /// The integration interval, as `[t0, t_end]`.
    pub fn tspan(&self) -> Vec<f64> {
        let (a, b) = self.inner.tspan();
        vec![a, b]
    }
}

/// A trajectory, plus the problem that produced it.
///
/// Holding the problem is what lets [`Solution::observed`] answer at all: an
/// observed is a pure function of `(state, params, t)`, the problem holds the
/// function and this holds the arguments.
#[cfg(feature = "solve")]
#[wasm_bindgen]
pub struct Solution {
    inner: crate::simulate::Solution,
    problem: std::rc::Rc<crate::problem::EsmProblem>,
}

#[cfg(feature = "solve")]
#[wasm_bindgen]
impl Solution {
    /// The whole trajectory in [`solve`]'s object shape, so a host can move
    /// between the two APIs without a second decoder.
    #[wasm_bindgen(js_name = toJSON)]
    pub fn to_json(&self) -> Result<JsValue, JsValue> {
        to_js(&solution_json(&self.inner))
    }

    /// Output times.
    pub fn time(&self) -> Vec<f64> {
        self.inner.time.clone()
    }

    /// Flattened state-variable names, parallel to the rows of the state.
    #[wasm_bindgen(js_name = stateVariableNames)]
    pub fn state_variable_names(&self) -> Vec<String> {
        self.inner.state_variable_names.clone()
    }

    /// One state variable's trajectory, by name (esm-libraries-spec §2.5.7).
    ///
    /// Resolves the exact flattened name, then a unique bare tail. Returns an
    /// error rather than an empty array for a name it does not have, so a typo
    /// is not a row of zeros.
    pub fn get(&self, name: &str) -> Result<Vec<f64>, JsValue> {
        self.inner
            .get(name)
            .map(|v| v.to_vec())
            .ok_or_else(|| JsValue::from_str(&format!("no state variable named '{name}'")))
    }

    /// One ARRAY variable's whole trajectory, for drawing it frame by frame:
    /// `{ name: string, shape: number[], lower: number[], time: Float64Array,
    /// data: Float64Array }`.
    ///
    /// `data` is row-major (C order) over `[time.length, ...shape]`: frame `k`
    /// is `data.subarray(k * cells, (k + 1) * cells)` with `cells` the product
    /// of `shape`, and within a frame the LAST axis varies fastest. The axes
    /// are the variable's axes, in its declared order (`u` with shape `["x",
    /// "y"]` gives `shape = [nx, ny]`, element `u[i, j]` at
    /// `(i - lower[0]) * ny + (j - lower[1])`); `lower` is each axis's first
    /// index, 1 for an index set counted from 1. Both are read from the
    /// solution's rows (`u[i,j]`): each axis spans the smallest to the largest
    /// index a row holds, which is the declared extent whenever every cell
    /// has a row; a cell inside that span with no row is `NaN`. `name`
    /// resolves like
    /// [`Solution::get`]: a state, or an array observed the solve recorded —
    /// an array observed must be named in the solve's `outputObserved` option.
    /// Throws for a name that is not an array variable of this solution (read
    /// a scalar with `get` or `observed`).
    pub fn field(&self, name: &str) -> Result<JsValue, JsValue> {
        let (field_name, shape, lower, data) = match self.inner.field(name) {
            Some(f) => (f.name, f.shape, f.lower, f.data),
            None => self.observed_field_block(name)?,
        };
        let out = js_sys::Object::new();
        let set = |k: &str, v: &JsValue| js_sys::Reflect::set(&out, &JsValue::from_str(k), v);
        set("name", &JsValue::from_str(&field_name))?;
        set("shape", &to_js(&shape)?)?;
        set("lower", &to_js(&lower)?)?;
        set(
            "time",
            &js_sys::Float64Array::from(self.inner.time.as_slice()).into(),
        )?;
        set("data", &js_sys::Float64Array::from(data.as_slice()).into())?;
        Ok(out.into())
    }

    /// One OBSERVED variable's trajectory over the output grid.
    ///
    /// The reason this class holds its problem. A `Solution` carries state rows
    /// only — in every binding — so before this there was no way to read back
    /// an observed of a model that integrates. Name resolution is API_SPEC
    /// §5.8's rule.
    pub fn observed(&self, name: &str) -> Result<Vec<f64>, JsValue> {
        crate::problem::observed_trajectory(&self.problem, &self.inner, name)
            .map_err(js_err(&format!("observed({name})")))
    }

    /// Several observeds in ONE pass over the output grid.
    ///
    /// `names_str` is a JSON array; the result is an object keyed by the names
    /// that were ASKED FOR. The graph is walked once per output time however
    /// many names are given, so this is materially cheaper than a loop over
    /// [`Solution::observed`].
    ///
    /// **Tolerant, where [`Solution::observed`] is strict.** A name that is not
    /// an observed variable is simply ABSENT from the result rather than an
    /// error — most often because it is a STATE, which the caller already has.
    /// That is what a host reading a model's authored assertions needs: it
    /// knows the variable names and not which kind each is, and one state in
    /// the list must not cost it the other answers. A caller that wants "this
    /// specific name or an explanation" asks [`Solution::observed`].
    #[wasm_bindgen(js_name = observedMany)]
    pub fn observed_many(&self, names_str: &str) -> Result<JsValue, JsValue> {
        let names: Vec<String> =
            serde_json::from_str(names_str).map_err(js_err("Names parse error"))?;
        let rows = crate::problem::observed_trajectories(&self.problem, &self.inner, &names)
            .map_err(js_err("observedMany"))?;
        let out: serde_json::Map<String, serde_json::Value> = rows
            .into_iter()
            .map(|(n, row)| (n, serde_json::json!(row)))
            .collect();
        to_js(&out)
    }

    /// Every observed variable this solution can report a trajectory for.
    #[wasm_bindgen(js_name = observedNames)]
    pub fn observed_names(&self) -> Vec<String> {
        self.problem.observed_variable_names()
    }

    /// The SciML return code. `"Success"` means the run reached `t_end`.
    pub fn retcode(&self) -> String {
        self.inner.retcode.name().to_string()
    }

    /// Solver provenance and step counters.
    pub fn metadata(&self) -> Result<JsValue, JsValue> {
        to_js(&metadata_json(&self.inner))
    }
}

#[cfg(feature = "solve")]
impl Solution {
    /// [`Solution::field`] for an observed array: its per-cell observed names
    /// gathered the way [`crate::Solution::field`] gathers state rows.
    #[allow(clippy::type_complexity)]
    fn observed_field_block(
        &self,
        name: &str,
    ) -> Result<(String, Vec<usize>, Vec<i64>, Vec<f64>), JsValue> {
        let names = self.problem.observed_variable_names();
        let layout = crate::simulate::FieldLayout::of(
            &names,
            name,
            self.inner.metadata.namespace.as_deref(),
            None,
        )
        .ok_or_else(|| {
            JsValue::from_str(&format!("field({name}): no array variable named '{name}'"))
        })?;
        let wanted: Vec<String> = layout.rows.iter().map(|&(r, _)| names[r].clone()).collect();
        let rows = crate::problem::observed_trajectories(&self.problem, &self.inner, &wanted)
            .map_err(js_err(&format!("field({name})")))?;
        let by_name: std::collections::HashMap<String, Vec<f64>> = rows.into_iter().collect();
        let nt = self.inner.time.len();
        let cells = layout.n_cells();
        let mut data = vec![f64::NAN; nt * cells];
        for (&(_, offset), n) in layout.rows.iter().zip(&wanted) {
            if let Some(row) = by_name.get(n) {
                for (k, v) in row.iter().enumerate().take(nt) {
                    data[k * cells + offset] = *v;
                }
            }
        }
        Ok((layout.name, layout.shape, layout.lower, data))
    }
}
