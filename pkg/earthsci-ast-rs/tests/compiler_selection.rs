//! Choosing the compiler (API_SPEC §5.8, esm-libraries-spec §2.5.10).
//!
//! `ProblemOptions::compiler` names WHICH strategy builds a Problem's
//! right-hand side, over a closed vocabulary, and every Problem reports what
//! ran. What is pinned here is the part a caller can observe:
//!
//!   1. a member this binding does not provide is REFUSED, naming what would
//!      provide it — never answered by building a different one;
//!   2. a value outside the vocabulary is a different failure
//!      (`compiler_unknown`), raised by the entry points that take the
//!      compiler as TEXT, since an unknown value cannot exist in the enum;
//!   3. `native` is STRICT: a rule the tape cannot lower is a CONSTRUCTION
//!      error naming the compiler, the rule and the reason;
//!   4. the same document builds under `interpreter`, which is the reference
//!      and refuses nothing it can evaluate;
//!   5. `native` and `interpreter` agree BIT FOR BIT over a spread of document
//!      shapes — a scalar ODE, a reaction-systems-only chemistry document, a
//!      discretized PDE and an aggregate/contraction document. This is the
//!      whole reason `interpreter` exists: it shares no fast tier with the
//!      compiler it checks;
//!   6. the report names EVERY rule, not only the ones that declined;
//!   7. a document with CONST-tier observeds builds and solves under `native`
//!      with those observeds served from the tape — the pass that used to run
//!      off it, once per solve, through the whole-array overlay.
//!
//! Not pinned here: that `native` refuses nothing in scope. It may refuse
//! only out-of-scope constructs (API_SPEC §5.8), and the compiler-driven
//! conformance tiers (`CONFORMANCE_SPEC.md` §5.44, §5.45, §5.44.6) are where
//! any other refusal turns red.

#![cfg(all(feature = "solve", not(target_arch = "wasm32")))]

use std::path::{Path, PathBuf};

use earthsci_ast::{
    CompileError, Compiler, EsmProblem, ProblemOptions, Rhs, SimulateError, Solution, SolveOptions,
    esm_problem, solve,
};
use serde_json::{Value, json};

use crate::common;

fn fixture(rel: &str) -> PathBuf {
    let p = common::repo_root().join(rel);
    assert!(p.exists(), "fixture {} is missing", p.display());
    p
}

fn build(path: &Path, compiler: Compiler) -> Result<EsmProblem, SimulateError> {
    build_rhs(path, compiler, Rhs::Auto)
}

/// `Rhs::Always` for the fixtures a harness integrates as the conformance
/// adapters do, forcing a right-hand side rather than letting the routing
/// decide.
fn build_rhs(path: &Path, compiler: Compiler, rhs: Rhs) -> Result<EsmProblem, SimulateError> {
    build_with_u0(path, compiler, rhs, &[])
}

/// [`build_rhs`] with initial-condition overrides.
fn build_with_u0(
    path: &Path,
    compiler: Compiler,
    rhs: Rhs,
    u0: &[(&str, f64)],
) -> Result<EsmProblem, SimulateError> {
    esm_problem(
        path,
        (0.0, 1.0),
        ProblemOptions {
            rhs,
            compiler: Some(compiler),
            u0: u0.iter().map(|&(k, v)| (k.to_string(), v)).collect(),
            ..Default::default()
        },
    )
}

// ---------------------------------------------------------------------------
// 1 + 2: availability, and the vocabulary's edge
// ---------------------------------------------------------------------------

/// The members this binding never provides, whatever it was built with:
/// `mtk` is Julia's, and `sympy` and `jax` are Python's.
///
/// `xla` is NOT in this list. It is the one member whose availability is a
/// property of the BUILD — the `xla` Cargo feature plus a usable runtime — so
/// it has its own pair of tests, one per side of that feature.
#[test]
fn a_compiler_this_binding_does_not_provide_is_refused_not_substituted() {
    let path = fixture("tests/simulation/simple_ode.esm");
    for (compiler, provider) in [
        (Compiler::Mtk, "Julia binding"),
        (Compiler::Sympy, "Python binding"),
        (Compiler::Jax, "Python binding"),
    ] {
        let err = match build(&path, compiler) {
            Err(e) => e,
            Ok(_) => panic!("{compiler} must be refused, not built"),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("compiler_unavailable"),
            "the registry code must be in the message: {msg}"
        );
        match err {
            SimulateError::CompilerUnavailable {
                compiler: c,
                details,
            } => {
                assert_eq!(c, compiler.as_str());
                // §2.5.10: the message names what would provide it. A refusal
                // that does not is a dead end.
                assert!(details.contains(provider), "{compiler}: {details}");
            }
            other => panic!("{compiler} must raise CompilerUnavailable, got {other:?}"),
        }
    }
}

/// Without the `xla` feature, `xla` is `compiler_unavailable` and the message
/// says how to get it — never a fallback to `native`, and never `unknown`,
/// which is a different failure about a different thing.
#[cfg(not(feature = "xla"))]
#[test]
fn xla_is_unavailable_in_a_build_without_the_feature() {
    let path = fixture("tests/simulation/simple_ode.esm");
    match build(&path, Compiler::Xla) {
        Err(SimulateError::CompilerUnavailable { compiler, details }) => {
            assert_eq!(compiler, "xla");
            // §2.5.10: the message names what would have to be built.
            assert!(details.contains("feature"), "{details}");
            assert!(details.contains("XLA_EXTENSION_DIR"), "{details}");
        }
        other => panic!("xla must raise CompilerUnavailable here, got {other:?}"),
    }
}

#[test]
fn a_value_outside_the_vocabulary_is_compiler_unknown() {
    // The enum cannot hold one, so the failure lives where the compiler
    // arrives as TEXT — the CLI flag and the wasm handle both go through here.
    let err = Compiler::parse_named("numba").expect_err("numba is not in the vocabulary");
    assert!(err.contains("compiler_unknown"), "{err}");
    for c in Compiler::vocabulary() {
        assert!(
            err.contains(c.as_str()),
            "the refusal lists the whole vocabulary: {err}"
        );
        assert_eq!(Compiler::parse_named(c.as_str()), Ok(*c));
    }
}

// ---------------------------------------------------------------------------
// 3 + 4: a strict `native`, and the reference that takes the same document
// ---------------------------------------------------------------------------

/// The document `native` refuses, and the reason it refuses for.
///
/// What stays refused is a recurrence whose self-read sits inside an ARRAY-VALUED
/// part of its cell body — here a nested `faq` over `j` — which the tape's
/// sweep does not lower (it evaluates a self-read one scalar cell at a time)
/// and the interpreter evaluates. Inline rather than a corpus file: a corpus
/// document native refuses would be a coverage-ledger entry.
fn refused_doc() -> Value {
    // `j ↦ s[k-1]·j`: an array-valued value holding the self-read.
    let inner = json!({"op": "faq", "args": [], "output_idx": ["j"],
        "ranges": {"j": [1, 2]},
        "expr": {"op": "*", "args": [
            {"op": "index", "args": ["s", {"op": "-", "args": ["k", 1]}]}, "j"]}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "RefusedRecurrence"},
        "index_sets": {"steps": {"kind": "interval", "size": 4}},
        "models": {"R": {
            "variables": {"s": {"type": "unknown", "units": "1", "shape": ["steps"]}},
            "equations": [{"lhs": "s", "rhs": {
                "op": "faq", "args": [], "output_idx": ["k"],
                "ranges": {"k": {"from": "steps"}},
                "expr": {"op": "ifelse", "args": [
                    {"op": "<=", "args": ["k", 1]},
                    1.0,
                    {"op": "index", "args": [inner, 2]}
                ]}}}]
        }}
    })
}

/// Build [`refused_doc`] under `compiler`.
fn build_refused(compiler: Compiler) -> Result<EsmProblem, SimulateError> {
    esm_problem(
        &refused_doc(),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            ..Default::default()
        },
    )
}

/// What the refusal's reason names.
const REFUSED_CONSTRUCT: &str = "recurrence";

/// The refusal must name the RULE, not just the document.
#[test]
fn native_refuses_a_rule_the_tape_cannot_lower_and_names_it() {
    match build_refused(Compiler::Native) {
        Err(SimulateError::Compile(CompileError::CompilerRefusedRule {
            compiler,
            kind,
            rule,
            tier,
            reason,
        })) => {
            assert_eq!(compiler, "native");
            assert!(
                kind == "observed" || kind == "state derivative",
                "the rule kind is one of the two: {kind}"
            );
            assert!(!rule.is_empty(), "the rule is named");
            assert!(
                tier == "const" || tier == "segment" || tier == "continuous",
                "the cadence tier is reported: {tier}"
            );
            assert!(
                reason.contains(REFUSED_CONSTRUCT),
                "the deepest decline reason is carried: {reason}"
            );
        }
        other => panic!("native must refuse a {REFUSED_CONSTRUCT} rule, got {other:?}"),
    }
}

#[test]
fn the_default_compiler_is_the_strict_native() {
    // No `compiler` at all: the same refusal, because an unspecified compiler
    // IS `native` and `native` is strict (§2.5.10).
    let err = esm_problem(&refused_doc(), (0.0, 1.0), ProblemOptions::default())
        .expect_err("the default is strict");
    assert!(
        matches!(
            err,
            SimulateError::Compile(CompileError::CompilerRefusedRule { .. })
        ),
        "{err:?}"
    );
}

#[test]
fn the_interpreter_takes_the_document_native_refused() {
    let prob = build_refused(Compiler::Interpreter).expect("the reference evaluates the core");
    assert_eq!(prob.compiler(), Compiler::Interpreter);
    let report = prob.compiler_report();
    assert_eq!(report.compiler(), Compiler::Interpreter);
    assert!(!report.rules().is_empty());
    // Every rule on the oracle, by design rather than by decline: the
    // interpreter compiles no program, so nothing is "taped" and nothing is a
    // "fallback".
    assert_eq!(report.n_taped(), 0);
    for r in report.rules() {
        assert_eq!(r.tier, "oracle", "{}", r.rule);
        assert!(r.reason.is_none(), "{}", r.rule);
    }
    assert_eq!(report.fused_groups(), 0);
}

// ---------------------------------------------------------------------------
// 5: the reference's whole job
// ---------------------------------------------------------------------------

/// One fixture per document SHAPE, because the two compilers diverge by shape
/// and not by document: a 0-D system, a reaction-systems-only document (no
/// `models` map at all until flattening), a discretized PDE, an
/// aggregate/contraction document, and contractions over a tuple list.
/// Each with the initial conditions a document without state defaults needs.
const AGREEMENT_FIXTURES: &[(&str, &[(&str, f64)])] = &[
    // A 0-D ODE.
    ("tests/simulation/simple_ode.esm", &[]),
    // A `reaction_systems`-only document: no `models` map at all until
    // flattening lowers its reactions, which is the routing the `!= 1` fix
    // exists for.
    ("tests/simulation/autocatalytic_reaction.esm", &[]),
    // A gridded document, whose rows are per-cell keys.
    (
        "tests/conformance/output_derivation/fixtures/gridded.esm",
        &[],
    ),
    // An aggregate over a mounted mesh subsystem, with a CONST-tier rule
    // beside the continuous one.
    ("tests/valid/subsystem_mesh_lib.esm", &[]),
    // Contractions over a tuple list rather than a box: join gates (a
    // categorical many-to-many key, data-column keys, a self-join) and
    // ragged bounds read through a member gather.
    ("tests/valid/faq/join_disaggregation_m2m.esm", &[]),
    ("tests/valid/faq/join_disaggregation_m2m_permuted.esm", &[]),
    ("tests/valid/faq/join_on_data_columns.esm", &[]),
    ("tests/valid/faq/join_on_self_join.esm", &[]),
    ("tests/valid/faq/join_on_self_join_syms.esm", &[]),
    (
        "tests/valid/faq/ragged_member_gather.esm",
        &[
            ("perParentTotal[1]", 0.0),
            ("perParentTotal[2]", 0.0),
            ("perParentTotal[3]", 0.0),
        ],
    ),
    (
        "tests/conformance/expression_templates/import_rebind_keyed_factors/expanded.esm",
        &[("u[1]", 1.0), ("u[2]", -2.5), ("u[3]", 0.75), ("u[4]", 3.0)],
    ),
];

#[test]
fn native_and_the_interpreter_agree_bit_for_bit() {
    for &(rel, u0) in AGREEMENT_FIXTURES {
        assert_native_agrees(rel, u0);
    }
}

/// A document declaring per-variable element types (esm-spec §11.3.1) runs on
/// the tape under `native`, and lands where the interpreter does. It is not in
/// [`AGREEMENT_FIXTURES`] because the `xla` lane below refuses such documents.
#[test]
fn native_runs_per_variable_element_types_bit_for_bit() {
    let rel = "tests/fixtures/element_type/float32_state_float64_neighbour.esm";
    let native = build_rhs(&fixture(rel), Compiler::Native, Rhs::Always)
        .unwrap_or_else(|e| panic!("{rel} must build under native: {e}"));
    let report = native.compiler_report();
    assert_eq!(report.n_oracle(), 0, "{report}");
    assert_eq!(report.n_taped(), report.rules().len(), "{report}");
    let interpreter = build_rhs(&fixture(rel), Compiler::Interpreter, Rhs::Always).unwrap();
    let eval = |problem| {
        let rhs = earthsci_ast::rhs_program(problem).unwrap();
        let (u, aux) = rhs.default_state();
        let p = rhs.parameter_vector(&Default::default()).unwrap();
        let mut du = vec![0.0; u.len()];
        rhs.eval_into(
            &u,
            &aux,
            &p,
            0.0,
            &rhs.default_forcing(),
            &mut du,
            &mut rhs.new_workspace(),
        )
        .unwrap();
        du.into_iter().map(f64::to_bits).collect::<Vec<_>>()
    };
    assert_eq!(eval(&native), eval(&interpreter));
    for problem in [&native, &interpreter] {
        let error = solve(problem, &SolveOptions::default()).unwrap_err();
        assert_eq!(error.code(), Some("float32_unsupported"));
        assert!(error.to_string().contains("mixing Float32 and Float64"));
    }
}

/// The probe fixtures for constructs the tape used to refuse and the corpus
/// does not reach: more than four contracted indices, a periodic wrap that is
/// not a full roll, a derivative left-hand side that is not a constant shift,
/// the calendar templates for Float32 variables, an array observed whose
/// ranges start past 1, the interpolation templates on an array-valued
/// query (#660), a per-cell makearray read inside an faq over more
/// indices than it has (#709), and one whose region values read shaped
/// parameters at the cell. Each builds under
/// `native` with every rule on the tape, with the routing decided
/// (`Rhs::Auto`) and forced, and lands where the interpreter does.
#[test]
fn native_runs_the_lowering_limit_probes_bit_for_bit() {
    for f in [
        "five_contracted_indices.esm",
        "periodic_partial_roll.esm",
        "permuted_derivative_lhs.esm",
        "datetime_float32.esm",
        "offset_origin_observed.esm",
        "interp_array_query.esm",
        "makearray_in_multi_index_faq.esm",
        "makearray_region_reads_array_parameter.esm",
    ] {
        let rel = format!("tests/fixtures/native_probes/{f}");
        for rhs in [Rhs::Auto, Rhs::Always] {
            let native = build_rhs(&fixture(&rel), Compiler::Native, rhs)
                .unwrap_or_else(|e| panic!("{rel} must build under native ({rhs:?}): {e}"));
            let report = native.compiler_report();
            assert_eq!(report.n_oracle(), 0, "{rel} ({rhs:?}): {report}");
            assert_eq!(
                report.n_taped(),
                report.rules().len(),
                "{rel} ({rhs:?}): {report}"
            );
        }
        assert_native_agrees(&rel, &[]);
    }
}

/// esm-libraries-spec §4.7.1 step 4: when `operator_compose` bare-name-matches
/// an observed's defining equation with a state's tendency, the merged
/// equation is the tendency (`D(Sink.O3) = …`), not a bare definition of the
/// state in terms of itself. Both argument orders build under both compilers
/// and integrate the same state from the same initial condition.
#[test]
fn operator_compose_observed_meets_tendency_builds_as_the_tendency() {
    let dir = "tests/conformance/operator_compose_merge/fixtures";
    for f in [
        "owner_rename_state_wins_observed_first.esm",
        "owner_rename_state_wins_state_first.esm",
    ] {
        assert_native_agrees(&format!("{dir}/{f}"), &[]);
    }
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 1.0]),
        ..Default::default()
    };
    let end = |f: &str| {
        let p = build_rhs(
            &fixture(&format!("{dir}/{f}")),
            Compiler::Native,
            Rhs::Always,
        )
        .expect("builds");
        let s = solve(&p, &opts).expect("solves");
        assert_eq!(s.state_variable_names, vec!["Sink.O3".to_string()]);
        (s.state[0][0], *s.state[0].last().expect("a final value"))
    };
    let (a0, a1) = end("owner_rename_state_wins_observed_first.esm");
    let (b0, b1) = end("owner_rename_state_wins_state_first.esm");
    assert_eq!(a0, 40.0, "the state's own initial condition");
    assert_eq!(b0, 40.0);
    assert!((a1 - b1).abs() <= 1e-9 * b1.abs(), "{a1} vs {b1}");
}

/// A makearray read per cell whose region values read shaped parameters at
/// the cell, with every shaped parameter a run-time input
/// (`runtime_array_parameters`), so each such read is a forcing load: native
/// lowers it per cell (it used to refuse it, the region value "not one
/// number per cell"), lands where the interpreter does, and gives what the
/// same quantity written with `ifelse` gives.
#[test]
fn a_makearray_region_reads_a_runtime_array_parameter() {
    let rel = "tests/fixtures/native_probes/makearray_region_reads_array_parameter.esm";
    let path = fixture(rel);
    let sol = assert_native_agrees_on(rel, |compiler| {
        esm_problem(
            path.as_path(),
            (0.0, 1.0),
            ProblemOptions {
                rhs: Rhs::Always,
                compiler: Some(compiler),
                runtime_array_parameters: true.into(),
                ..Default::default()
            },
        )
    });
    let names = &sol.state_variable_names;
    let bits = |row: &[f64]| row.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    let mut compared = 0;
    for (r, name) in names.iter().enumerate() {
        if !name.contains("yq[") {
            continue;
        }
        let twin = name.replace("yq[", "yg[");
        let g = names
            .iter()
            .position(|n| *n == twin)
            .unwrap_or_else(|| panic!("{twin} is a state"));
        assert_eq!(bits(&sol.state[r]), bits(&sol.state[g]), "{name} vs {twin}");
        assert!(
            sol.state[r].last().is_some_and(|&x| x != 0.0),
            "{name} moves"
        );
        compared += 1;
    }
    assert_eq!(compared, 3 * 2 * 4, "every cell of yq is compared");
}

/// Solve `rel` under `native` and under `interpreter` and require the same
/// trajectory, bit for bit.
fn assert_native_agrees(rel: &str, u0: &[(&str, f64)]) {
    let path = fixture(rel);
    assert_native_agrees_on(rel, |compiler| {
        build_with_u0(&path, compiler, Rhs::Always, u0)
    });
}

/// [`assert_native_agrees`] over the problems `build` makes for each
/// compiler. Returns the native solution.
fn assert_native_agrees_on(
    rel: &str,
    build: impl Fn(Compiler) -> Result<EsmProblem, SimulateError>,
) -> Solution {
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.25, 0.5, 0.75, 1.0]),
        ..Default::default()
    };
    let native =
        build(Compiler::Native).unwrap_or_else(|e| panic!("{rel} must build under native: {e}"));
    assert_eq!(native.compiler(), Compiler::Native);
    // §5.8: `native` is the array runtime for EVERY document, whatever its
    // shape — a 0-D one included. Nothing here may land on the scalar
    // interpreter.
    assert_eq!(native.backend_kind(), "array", "{rel}");
    let reference = build(Compiler::Interpreter)
        .unwrap_or_else(|e| panic!("{rel} must build under the interpreter: {e}"));

    let a = solve(&native, &opts).unwrap_or_else(|e| panic!("{rel} native solve: {e}"));
    let b = solve(&reference, &opts).unwrap_or_else(|e| panic!("{rel} interpreter solve: {e}"));

    assert_eq!(a.state_variable_names, b.state_variable_names, "{rel}");
    assert_eq!(a.time.len(), b.time.len(), "{rel}");
    for (i, (x, y)) in a.time.iter().zip(b.time.iter()).enumerate() {
        assert_eq!(x.to_bits(), y.to_bits(), "{rel}: time[{i}]");
    }
    for (r, (row_a, row_b)) in a.state.iter().zip(b.state.iter()).enumerate() {
        assert_eq!(row_a.len(), row_b.len(), "{rel}: row {r}");
        for (k, (x, y)) in row_a.iter().zip(row_b.iter()).enumerate() {
            assert_eq!(
                x.to_bits(),
                y.to_bits(),
                "{rel}: {} at t index {k}: native {x:e} vs interpreter {y:e}",
                a.state_variable_names[r]
            );
        }
    }
    a
}

// ---------------------------------------------------------------------------
// 6: the report
// ---------------------------------------------------------------------------

#[test]
fn the_report_names_every_rule_not_only_the_declines() {
    // A document with no declines solves, and the solve says nothing about
    // the rules that DID lower, nor at which cadence they run.
    let path = fixture("tests/conformance/output_derivation/fixtures/gridded.esm");
    let prob = build_rhs(&path, Compiler::Native, Rhs::Always).expect("builds");
    let report = prob.compiler_report();
    assert!(!report.rules().is_empty());
    assert_eq!(
        report.n_oracle(),
        0,
        "a native build has no rule off the tape"
    );
    assert_eq!(report.n_taped(), report.rules().len());
    let mut derivatives = 0;
    for r in report.rules() {
        assert!(!r.rule.is_empty());
        assert!(
            matches!(r.cadence, "const" | "segment" | "continuous"),
            "{}: {}",
            r.rule,
            r.cadence
        );
        assert!(
            matches!(r.kind, "observed" | "state derivative"),
            "{}",
            r.kind
        );
        if r.kind == "state derivative" {
            derivatives += 1;
        }
    }
    assert!(derivatives > 0, "a gridded document has state derivatives");
    // The summary line `esm simulate` prints.
    let line = report.to_string();
    assert!(line.contains("compiler native"), "{line}");
}

#[test]
fn a_static_document_reports_its_observeds_on_the_named_compiler() {
    // A document with nothing to integrate has no right-hand side, but its
    // observed graph is still evaluated at construction, and §2.5.10 puts that
    // evaluation under the compiler the caller named (issue #484): the tape
    // under `native`, the per-cell oracle under `interpreter`.
    let path = fixture("tests/valid/nonlinear_two_component_static.esm");
    for (compiler, tier) in [
        (Compiler::Native, "taped"),
        (Compiler::Interpreter, "oracle"),
    ] {
        let prob = build(&path, compiler).expect("a static document still builds");
        assert_eq!(prob.backend_kind(), "static");
        let report = prob.compiler_report();
        assert!(!report.rules().is_empty(), "[{compiler}] {report}");
        for r in report.rules() {
            assert_eq!(r.kind, "observed", "[{compiler}] {}", r.rule);
            assert_eq!(r.tier, tier, "[{compiler}] {}", r.rule);
            assert!(r.reason.is_none(), "[{compiler}] {}", r.rule);
        }
        assert!(
            !prob.observed_field_names().is_empty(),
            "[{compiler}] the observeds were evaluated"
        );
    }
}

// ---------------------------------------------------------------------------
// 7: the CONST-tier observeds, served from the tape
// ---------------------------------------------------------------------------

/// 507 of the 808 documents the 2026-09-21 census built carry at least one
/// CONST-tier observed, and every one of them used to be materialized off the
/// tape — `hoist_static_observeds` ran BEFORE `build_solve_tape` and evaluated
/// them through the whole-array overlay, with the per-cell oracle beneath it
/// and no entry in any report. Under `native` the tape's own CONST section
/// computes them, so the document must build, solve, and agree with the
/// reference.
#[test]
fn a_const_tier_observed_document_is_served_from_the_tape() {
    let path = fixture(
        "tests/conformance/shaped_parameter_broadcast/fixtures/shaped_parameter_scalar_default.esm",
    );
    let prob = build_rhs(&path, Compiler::Native, Rhs::Always).expect("builds under native");
    let report = prob.compiler_report();
    let n_const = report
        .rules()
        .iter()
        .filter(|r| r.cadence == "const")
        .count();
    assert!(
        n_const > 0,
        "the fixture must carry a CONST-tier observed, or this test proves nothing"
    );
    assert_eq!(report.n_oracle(), 0);

    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.5, 1.0]),
        ..Default::default()
    };
    let native = solve(&prob, &opts).expect("solves under native");
    let reference = solve(
        &build_rhs(&path, Compiler::Interpreter, Rhs::Always)
            .expect("builds under the interpreter"),
        &opts,
    )
    .expect("solves under the interpreter");
    assert_eq!(native.state_variable_names, reference.state_variable_names);
    for (r, (a, b)) in native.state.iter().zip(reference.state.iter()).enumerate() {
        for (k, (x, y)) in a.iter().zip(b.iter()).enumerate() {
            assert_eq!(
                x.to_bits(),
                y.to_bits(),
                "{} at t index {k}",
                native.state_variable_names[r]
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 8: `xla`, the specialty compiler that needs a heavy external dependency
// ---------------------------------------------------------------------------
//
// These run only in a build that HAS the dependency (`--features xla` against
// an unpacked `xla_extension`). The other side of the feature is pinned by
// `xla_is_unavailable_in_a_build_without_the_feature` above; between them, no
// build of this crate leaves `xla` untested.

/// The trajectory band `xla` is held to against the `interpreter` reference.
///
/// NOT bit-for-bit, and that is the standing ruling rather than a slack
/// tolerance: XLA's `exp`/`log`/`pow` are not Rust's libm, and XLA's `reduce`
/// does not pin the summation order a reduction's per-cell odometer does
/// (`simulate_array::tape::xla_emit`'s module docs). Those differences enter
/// the right-hand side at the last bits and the integrator then amplifies
/// them over the run, which is what the loose end of this band pays for. The
/// per-fixture bands the compiler-agreement tier writes (CONFORMANCE_SPEC
/// §5.44) are the authority; this is a unit-test band over a few documents.
#[cfg(feature = "xla")]
const XLA_RTOL: f64 = 1e-7;
#[cfg(feature = "xla")]
const XLA_ATOL: f64 = 1e-10;

/// The whole deliverable, from the caller's side: naming `xla` builds a
/// Problem whose right-hand side IS the compiled program, it solves, it
/// reports itself as `xla`, and it lands where the reference lands.
#[cfg(feature = "xla")]
#[test]
fn xla_solves_and_agrees_with_the_interpreter() {
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.25, 0.5, 0.75, 1.0]),
        ..Default::default()
    };
    for &(rel, u0) in AGREEMENT_FIXTURES {
        let path = fixture(rel);
        let xla = build_with_u0(&path, Compiler::Xla, Rhs::Always, u0)
            .unwrap_or_else(|e| panic!("{rel} must build under xla: {e}"));
        assert_eq!(xla.compiler(), Compiler::Xla);
        assert_eq!(xla.backend_kind(), "array", "{rel}");

        // Every rule of the model is in the emitted program: `xla` is strict
        // twice over, so a rule anywhere else would have been a build refusal.
        // The setup evaluations outside the rule set — a field initial
        // condition — are reported beside them, served by the whole-array
        // overlay rather than walked per cell.
        let report = xla.compiler_report();
        assert_eq!(report.compiler(), Compiler::Xla, "{rel}");
        assert!(!report.rules().is_empty(), "{rel}");
        assert_eq!(report.n_oracle(), 0, "{rel}");
        assert_eq!(report.n_taped(), 0, "{rel}");
        assert_eq!(
            report.n_xla() + report.n_vectorized(),
            report.rules().len(),
            "{rel}"
        );
        for r in report.rules() {
            let want = match r.kind {
                "observed" | "state derivative" => "xla",
                _ => "vectorized",
            };
            assert_eq!(r.tier, want, "{rel}: {}", r.rule);
            assert!(r.reason.is_none(), "{rel}: {}", r.rule);
        }
        assert!(report.to_string().contains("compiler xla"), "{rel}");

        let reference = build_with_u0(&path, Compiler::Interpreter, Rhs::Always, u0)
            .unwrap_or_else(|e| panic!("{rel} must build under the interpreter: {e}"));
        let a = solve(&xla, &opts).unwrap_or_else(|e| panic!("{rel} xla solve: {e}"));
        let b = solve(&reference, &opts).unwrap_or_else(|e| panic!("{rel} interpreter solve: {e}"));

        assert_eq!(a.state_variable_names, b.state_variable_names, "{rel}");
        assert_eq!(a.time.len(), b.time.len(), "{rel}");
        for (r, (row_a, row_b)) in a.state.iter().zip(b.state.iter()).enumerate() {
            assert_eq!(row_a.len(), row_b.len(), "{rel}: row {r}");
            for (k, (x, y)) in row_a.iter().zip(row_b.iter()).enumerate() {
                assert!(
                    (x - y).abs() <= XLA_ATOL + XLA_RTOL * y.abs(),
                    "{rel}: {} at t index {k}: xla {x:e} vs interpreter {y:e}",
                    a.state_variable_names[r]
                );
            }
        }
    }
}

/// `xla` is strict the way `native` is, and refuses the same document for the
/// same reason — because the FIRST gate it meets is the tape's, which names
/// the rule and its cadence tier. An emitter that saw the `Instr::Fallback`
/// instead could only name the instruction.
#[cfg(feature = "xla")]
#[test]
fn xla_refuses_a_rule_the_tape_cannot_lower_and_names_it() {
    match build_refused(Compiler::Xla) {
        Err(SimulateError::Compile(CompileError::CompilerRefusedRule {
            compiler,
            rule,
            tier,
            reason,
            ..
        })) => {
            assert_eq!(compiler, "xla");
            assert!(!rule.is_empty(), "the rule is named");
            assert!(
                tier == "const" || tier == "segment" || tier == "continuous",
                "the cadence tier is reported: {tier}"
            );
            assert!(
                reason.contains(REFUSED_CONSTRUCT),
                "the deepest decline reason is carried: {reason}"
            );
        }
        other => panic!("xla must refuse a {REFUSED_CONSTRUCT} rule, got {other:?}"),
    }
}

/// Two documents the XLA lane has no lowering for — a derivative written
/// through a per-cell position table, and the calendar probe, which declares
/// per-variable element types — are refused by name, never approximated.
#[cfg(feature = "xla")]
#[test]
fn xla_refuses_the_scatter_and_calendar_forms_by_name() {
    for (f, construct) in [
        ("permuted_derivative_lhs.esm", "not a constant shift"),
        ("datetime_float32.esm", "per-variable element types"),
    ] {
        let path = fixture(&format!("tests/fixtures/native_probes/{f}"));
        match build_rhs(&path, Compiler::Xla, Rhs::Always) {
            Err(SimulateError::Compile(CompileError::CompilerRefusedRule {
                compiler,
                rule,
                reason,
                ..
            })) => {
                assert_eq!(compiler, "xla");
                assert!(!rule.is_empty(), "{f}: the rule is named");
                assert!(reason.contains(construct), "{f}: {reason}");
            }
            other => panic!("xla must refuse {f} by name, got {other:?}"),
        }
    }
}

/// The observed passes under `xla`. The emitted program's only output is `du`,
/// so the observeds reported at output times are served from the same tape the
/// emitter was built from — and must still agree with the reference, or the
/// two halves of the build have drifted apart.
///
/// Read through `output_observed`, which makes the array-valued CONST
/// observeds appear as per-cell rows beside the states: that is the pass
/// esm-libraries-spec §2.5.10 names ("the observeds reported at output
/// times"), and the one that runs most often.
#[cfg(feature = "xla")]
#[test]
fn xla_reports_observeds_from_the_tape_the_emitter_was_built_from() {
    // The fixture the `native` arm above uses for the same question: two
    // CONST-tier observeds, which is the pass that used to run off the tape.
    let path = fixture(
        "tests/conformance/shaped_parameter_broadcast/fixtures/shaped_parameter_scalar_default.esm",
    );
    let xla = build_rhs(&path, Compiler::Xla, Rhs::Always).expect("builds under xla");
    let reference =
        build_rhs(&path, Compiler::Interpreter, Rhs::Always).expect("builds under the interpreter");
    let names = xla.observed_variable_names();
    assert!(!names.is_empty(), "the fixture must carry observeds");
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.5, 1.0]),
        output_observed: names.clone(),
        ..Default::default()
    };

    let a = solve(&xla, &opts).expect("xla solves");
    let b = solve(&reference, &opts).expect("the interpreter solves");
    assert_eq!(a.state_variable_names, b.state_variable_names);
    // The observed rows are the ones the states do not account for; without
    // them this compares nothing the state comparison did not already.
    assert!(
        a.state_variable_names.len() > xla.state_variable_names().len(),
        "the observeds must reach the solution as rows beside the states, got {:?}",
        a.state_variable_names
    );
    for (r, (row_a, row_b)) in a.state.iter().zip(b.state.iter()).enumerate() {
        for (k, (x, y)) in row_a.iter().zip(row_b.iter()).enumerate() {
            assert!(
                (x - y).abs() <= XLA_ATOL + XLA_RTOL * y.abs(),
                "{} at t index {k}: xla {x:e} vs interpreter {y:e}",
                a.state_variable_names[r]
            );
        }
    }
}

/// `ProblemOptions::passes` reaches the build: the counted bracket of the
/// `bench/interp_bracket` composition is one count with the rewrite on and
/// the general fold with it off, and the two right-hand sides agree bit for
/// bit.
#[test]
fn the_count_rewrite_is_a_problem_option() {
    let path = fixture("bench/interp_bracket/interp_bracket_const_compose_N59.esm");
    let build = |count_fold: bool| {
        let passes = earthsci_ast::PassSwitches::new()
            .with("count_fold", count_fold)
            .expect("a pass of this binding");
        esm_problem(
            path.as_path(),
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                passes,
                rhs: Rhs::Always,
                ..Default::default()
            },
        )
        .expect("builds under native")
    };
    let counts = |p: &EsmProblem| {
        p.debug_solve_rhs()
            .expect("a taped right-hand side")
            .tape_listing()
            .lines()
            .filter(|l| l.contains(" Count {"))
            .count()
    };
    let (on, off) = (build(true), build(false));
    assert_eq!(counts(&on), 1);
    assert_eq!(counts(&off), 0);
    let opts = SolveOptions {
        saveat: Some(vec![0.0, 0.5, 1.0]),
        ..Default::default()
    };
    let (a, b) = (
        solve(&on, &opts).expect("solves"),
        solve(&off, &opts).expect("solves"),
    );
    let bits = |s: &earthsci_ast::Solution| -> Vec<Vec<u64>> {
        s.state
            .iter()
            .map(|r| r.iter().map(|x| x.to_bits()).collect())
            .collect()
    };
    assert_eq!(bits(&a), bits(&b));
}
