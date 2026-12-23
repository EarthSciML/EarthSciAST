//! Causal self-reference along one index axis — esm-spec §4.3.1.1.
//!
//! A recurrence's output cells are **not independent**, which is what separates
//! this construct from everything else in the array runtime and what these
//! tests exist to pin. Three things follow, and each is asserted here on a
//! specific value rather than within a tolerance:
//!
//! * the **value** is a fully determined function of the document (the sweep
//!   order is fixed and each cell is published before the axis advances), so a
//!   cancellation ladder separates the normative left fold from every
//!   reassociation and reordering — CONFORMANCE_SPEC §5.19.1;
//! * an **unavailable** self-read — out of range, or a cell the sweep has not
//!   published — is a fault, never a number. §5.19.4 is emphatic about this and
//!   the reason is specific to a recurrence: it feeds itself, so one substituted
//!   zero propagates along the whole axis, and a `max(x, 0)` in the body
//!   launders even a NaN sentinel into something plausible;
//! * a shape that is **not** a well-founded causal read is rejected with a
//!   code, not evaluated to something. The pre-feature behaviour for every one
//!   of these was a document that validated and then produced a wrong answer or
//!   no answer at all, which is exactly the failure this toolchain is prone to.
//!
//! Every assertion below names an expected value or an expected code. None
//! asserts a bound, and none asserts merely that a run completed.

use earthsci_ast::{
    AssertionResult, Compiler, InlineTestOptions, SolveOptions, load_path, load_string,
    run_inline_tests_with_options,
};
use serde_json::{Value, json};

use crate::common;

/// The REFERENCE compiler, for every fixture in this file.
///
/// What this file is about is the SEMANTICS of the sequential sweep, which is
/// the interpreter's to define. `native` lowers the same documents as an
/// ordered sweep on the tape and is held to these values bit for bit in
/// `recurrence_native_agreement.rs`.
fn interpreter_options(base_dir: Option<&std::path::Path>) -> InlineTestOptions {
    InlineTestOptions {
        compiler: Some(Compiler::Interpreter),
        solve: SolveOptions::default(),
        base_dir: base_dir.map(std::path::Path::to_path_buf),
        ..Default::default()
    }
}

#[test]
fn shelled_recurrence_refuses_a_frame_shorter_than_its_declaration() {
    let source = include_str!(
        "../../../tests/conformance/pde_inline_observed_indexed_lhs/fixtures/refuse_shelled_extent_mismatch.esm"
    );
    let mut doc: Value = serde_json::from_str(source).unwrap();
    doc["models"]["M"]["equations"][0]["rhs"] = json!({
        "op": "ifelse",
        "args": [
            {"op": "==", "args": ["k", 1]},
            5,
            {"op": "index", "args": ["w_short", {"op": "-", "args": ["k", 1]}]}
        ]
    });
    let file = load_string(&doc.to_string()).unwrap();
    let compiled = earthsci_ast::esm_problem(
        &file,
        (0.0, 1.0),
        earthsci_ast::ProblemOptions {
            compiler: Some(Compiler::Interpreter),
            rhs: earthsci_ast::Rhs::Always,
            ..Default::default()
        },
    );
    let Err(error) = compiled else {
        panic!("the sweep must refuse a short frame");
    };
    assert!(
        error.to_string().contains("array_shape_mismatch"),
        "{error}"
    );
}

fn fixture(name: &str) -> std::path::PathBuf {
    common::repo_fixture("fixtures/recurrence").join(name)
}

fn run_fixture(name: &str) -> Vec<AssertionResult> {
    let file = load_path(fixture(name)).expect("fixture parses");
    let results = run_inline_tests_with_options(&file, &interpreter_options(None));
    assert!(!results.is_empty(), "{name}: the fixture asserts nothing");
    results
}

/// Every inline assertion of a fixture must pass, and each must have produced a
/// real number. A missing `actual` is the interesting failure — it is what a
/// variable that never materialized looks like — so it is reported separately
/// from a value mismatch.
fn assert_fixture_passes(name: &str) {
    for r in run_fixture(name) {
        let actual = r.actual.unwrap_or_else(|| {
            panic!(
                "{name}: {}[{}] on '{}' produced NO value — {}",
                r.test_id, r.assertion_idx, r.variable, r.message
            )
        });
        assert!(
            r.passed,
            "{name}: {}[{}] on '{}' expected {:?} (bits {:#018x}), got {actual:?} \
             (bits {:#018x}) at rtol={} atol={}",
            r.test_id,
            r.assertion_idx,
            r.variable,
            r.expected,
            r.expected.to_bits(),
            actual.to_bits(),
            r.rtol,
            r.atol,
        );
    }
}

// ---------------------------------------------------------------------------
// 1. The six pinned fixtures
// ---------------------------------------------------------------------------

/// `s[1] = 1`, `s[k] = 2·s[k−1]` → `[1, 2, 4, 8]`. The construct's minimal
/// case, and the one that had no spelling at all: written this way the document
/// used to validate and then leave `s` unmaterialized.
#[test]
fn doubling_recurrence_evaluates() {
    assert_fixture_passes("01_recurrence_doubling.esm");
}

/// **The order pin.** `s[k] = s[k−1] + u[k]` over `u = [1e16, 1, −1e16, 1]`.
/// The ascending sweep is the left fold, `[1e16, 1e16, 0, 1]`; a reassociating
/// or reordered evaluation reaches `[1e16, 1e16, 1, 2]`. Both are asserted
/// below — the second as a value that must NOT come back — because "passes at
/// some tolerance" would accept either.
#[test]
fn cancellation_ladder_is_the_left_fold() {
    assert_fixture_passes("02_recurrence_cancellation_ladder.esm");
    let cell3 = run_fixture("02_recurrence_cancellation_ladder.esm")
        .into_iter()
        .find(|r| r.assertion_idx == 3)
        .expect("the third assertion");
    let actual = cell3.actual.expect("a value");
    assert_eq!(
        actual.to_bits(),
        0.0f64.to_bits(),
        "the left fold gives exactly 0 at cell 3; got {actual:?}"
    );
    assert_ne!(
        actual, 1.0,
        "1.0 at cell 3 is the signature of a reassociated window"
    );
}

/// Two literal lags in one body — `s[k] = s[k−1] + s[k−2]`. A single-step
/// accumulator (`acc[i] = f(acc[i−1], body[i])`) cannot express this, which is
/// why the primitive is a bounded-lag read rather than a widened prefix scan.
#[test]
fn two_literal_lags_evaluate() {
    assert_fixture_passes("03_recurrence_multi_lag.esm");
}

/// A **symbol-valued** lag: one node covering every lag in a contracted index's
/// range, under a banded `filter`, with a clamp inside the fold. This is the
/// shape a real bounded-lag fold has — the alternative is one hand-written term
/// per lag — and its `lag = a` straddles zero, which is admitted because the
/// `a = 0` cell is guarded and an unpublished cell could not be read anyway.
/// The fixture also pins the IN-BODY reduction order to the bit.
#[test]
fn symbol_valued_banded_lag_evaluates_in_ascending_order() {
    assert_fixture_passes("04_recurrence_banded_lag_fold.esm");
    let cell3 = run_fixture("04_recurrence_banded_lag_fold.esm")
        .into_iter()
        .find(|r| r.assertion_idx == 3)
        .expect("the third assertion");
    let actual = cell3.actual.expect("a value");
    assert_eq!(
        actual.to_bits(),
        (-1.0f64).to_bits(),
        "ascending-in-`a` gives exactly −1.0 at r[3]; got {actual:?}. \
         −1.0000000000000002 is the same window folded from its high end."
    );
}

/// A rank-2 variable folding along ONE axis and free in the other: the carried
/// state is a whole column, so the construct serves an array-valued accumulator
/// with no extra machinery. Also pins the sweep order — recurrence axis
/// outermost, free axis inside it.
#[test]
fn recurrence_on_one_of_two_axes_evaluates() {
    assert_fixture_passes("05_recurrence_two_axes.esm");
}

/// The carried value is rounded to the variable's `element_type` at EVERY cell
/// (§5.19.3a). A binding that folds in binary64 and narrows once at the end
/// gets `0.9999999999999999` — a *better* answer than the `real*4` reference
/// this construct exists to reproduce, and the hardest kind of wrong to notice.
#[test]
fn float32_recurrence_carries_binary32_state_at_every_step() {
    assert_fixture_passes("06_recurrence_float32_state.esm");
    let last = run_fixture("06_recurrence_float32_state.esm")
        .into_iter()
        .find(|r| r.assertion_idx == 3)
        .expect("the s[10] assertion");
    let actual = last.actual.expect("a value");
    assert_eq!(
        actual.to_bits(),
        (1.0000001_f32 as f64).to_bits(),
        "expected the binary32 fold {:?}, got {actual:?}; \
         0.9999999999999999 means the fold ran in binary64 and narrowed at the end",
        1.0000001_f32 as f64,
    );
}

/// **The real lag scale.** Thirty-eight distinct lags with thirty-eight
/// distinct weights, in ONE node, with a clamp inside the fold that fires at 19
/// of the 40 cells and alters 38 of the 40 values.
///
/// This is the fixture that answers the three design questions at once. The lag
/// is symbol-valued, so thirty-eight lags are one `index(r, y − a)` rather than
/// thirty-eight authored terms. The per-lag weights all differ, so no single
/// carried value summarizes the history — which is exactly why §4.3.1's prefix
/// scan, whose entire optimization is one accumulator, declines a body that
/// reads its own output, and why widening it would not have been enough. And
/// the clamp makes the recurrence non-linear, so no linear closed form
/// reproduces these numbers.
///
/// The expected values come from an independent ascending fold in Python, not
/// from running the document.
#[test]
fn thirty_eight_distinct_lags_in_one_node_evaluate() {
    assert_fixture_passes("07_recurrence_thirty_eight_lags.esm");
}

/// A lag no static analysis can bound: `s[k] = 3·s[k−n]` with `n` a parameter.
///
/// Admitted, not rejected — and the reason is the design's load-bearing
/// observation. The COEFFICIENT of the frame symbol must be provable, or the
/// read names no position relative to the cell being written. The lag's SIGN
/// need not be, because a self-read resolves only against published cells, so
/// an ill-founded read faults rather than returning a number.
///
/// This also keeps the validator and the evaluator from disagreeing. The
/// validator necessarily proves less — it sees ranges before they are resolved
/// against the registry — so a validator that treated "unproven" as "illegal"
/// would reject documents its own evaluator accepts.
#[test]
fn a_parameter_valued_lag_is_admitted_and_evaluates() {
    assert_fixture_passes("08_recurrence_parameter_valued_lag.esm");
    let path = common::repo_fixture("fixtures/recurrence/08_recurrence_parameter_valued_lag.esm");
    let file = load_path(&path).expect("fixture parses");
    let recurrence: Vec<_> = earthsci_ast::validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| e.code.to_string().starts_with("recurrence_"))
        .collect();
    assert!(
        recurrence.is_empty(),
        "the validator must admit what the evaluator accepts, got {recurrence:?}"
    );
}

/// A self-read reached through an `apply_expression_template` **binding**.
///
/// This test exists to close a hole rather than to show off composition. The
/// cell-restriction blocking list deliberately omits
/// `apply_expression_template`, and every binding's self-read walk visits
/// `args` and the expression sidecars but NOT `bindings`. Read on its own that
/// is alarming: it sounds as though a self-read could hide inside a template
/// binding, be seen by neither the validator nor the recurrence lowering, and
/// be evaluated as an ordinary gather on a name nothing binds — the
/// plausible-wrong-number failure this whole construct exists to eliminate.
///
/// It cannot, and this is the proof rather than the argument: a template
/// application is expanded AT LOAD (esm-spec §9.6.4), so by the time anything
/// looks at the document the application is gone and the self-read is an
/// ordinary one in the expanded body. If a binding ever defers template
/// expansion past recognition, this test is what fails.
#[test]
fn a_self_read_through_a_template_binding_is_still_recognized() {
    assert_fixture_passes("09_recurrence_through_expression_template.esm");
}

/// **A recurrence GROUP** (esm-spec §4.3.1.2, issue #701): two arrays, each
/// cell of each a function of the previous cell of both. The reads between
/// them close what would otherwise be an `observed_cycle`; the group is swept
/// as the stacked single recurrence §4.3.1.2 reduces it to.
#[test]
fn a_two_member_recurrence_group_evaluates() {
    assert_fixture_passes("13_recurrence_group_two_variables.esm");
}

/// **The group order pin**: a cancellation the left fold loses and a
/// reassociation keeps, a peer read at lag 2, and an independent axis beside
/// the recurrence axis, so the member axis of the stacked reduction cannot be
/// confused with a frame axis.
#[test]
fn a_recurrence_group_is_the_left_fold_on_a_two_axis_frame() {
    assert_fixture_passes("14_recurrence_group_order_pin.esm");
}

/// **A same-cell read between members** (esm-spec §4.3.1.2 rule 1): `u[k]`
/// reads `a[k]`, `a[k]` reads `u[k-1]`, and `u` is declared first, so the
/// member order must come from the same-cell reads rather than equation order.
#[test]
fn a_recurrence_group_orders_its_members_within_the_cell() {
    assert_fixture_passes("15_recurrence_group_same_cell_order.esm");
}

/// **A member that contracts**: `a[k]` sums over `j ∈ 1..3`. That reduction
/// lives in the member's cell body, so the stacked recurrence and the slices
/// sweep the frame axes alone; carrying `j` onto either sums every member three
/// more times.
#[test]
fn a_recurrence_group_member_contracts_exactly_once() {
    assert_fixture_passes("16_recurrence_group_contracting_member.esm");
}

/// **One frame, two spellings**: `{from: lev}` and `[1, 4]` over a 4-element
/// `lev` are one frame at build exactly as at validation, and the second
/// member is written in the indexed-`faq` LHS form.
#[test]
fn a_recurrence_group_compares_resolved_frames() {
    assert_fixture_passes("17_recurrence_group_frame_spellings.esm");
}

/// **A same-cell read however it is spelled**: `k + 0` and `k + 1 - 1` order
/// the members as `k` does, with every reader declared before what it reads.
#[test]
fn a_recurrence_group_orders_same_cell_reads_by_lag() {
    assert_fixture_passes("18_recurrence_group_same_cell_spellings.esm");
}

// ---------------------------------------------------------------------------
// 2. Fail-closed reads
// ---------------------------------------------------------------------------

/// One-variable recurrence document with `body` as the aggregate's `expr`.
fn doc_with_body(body: Value) -> String {
    json!({
      "esm": "2.0.0",
      "metadata": { "name": "R", "description": "probe", "authors": ["t"] },
      "index_sets": { "steps": { "kind": "interval", "size": 4 } },
      "models": { "R": {
        "tolerance": { "rel": 0.0, "abs": 0.0 },
        "variables": { "s": { "type": "unknown", "shape": ["steps"], "units": "1" },
                       "lag": { "type": "parameter", "shape": ["steps"], "units": "1",
                                "default": 1.0 } },
        "equations": [ { "lhs": "s", "rhs": {
          "op": "faq", "args": [], "output_idx": ["k"],
          "ranges": { "k": { "from": "steps" } }, "expr": body } } ],
        "tests": [ { "id": "probe", "description": "probe",
          "time_span": { "start": 0.0, "end": 0.0 },
          "assertions": [ { "variable": "s", "time": 0.0, "expected": 1.0,
                            "coords": { "steps": 1 } } ] } ]
      } }
    })
    .to_string()
}

/// The message of the single assertion of a probe document, whether it came
/// from a compile refusal or a runtime fault.
fn probe_message(body: Value) -> String {
    let file = load_string(&doc_with_body(body)).expect("probe parses");
    let results = run_inline_tests_with_options(&file, &interpreter_options(None));
    assert_eq!(results.len(), 1, "one assertion: {results:?}");
    let r = &results[0];
    assert!(
        r.actual.is_none() && !r.passed,
        "the probe must produce NO value, got actual={:?} passed={}",
        r.actual,
        r.passed
    );
    r.message.clone()
}

/// **The one that would otherwise return a number.** `s[k] = 2·s[k−1]` with no
/// base-case guard: at `k = 1` the body reads position 0. That read must fault.
/// Under the zero-ghost convention every other gather uses it would have been
/// `0`, and the whole array would then be zeros — four plausible numbers and
/// nothing to say they are wrong.
#[test]
fn unguarded_self_read_at_the_first_cell_is_a_fault() {
    let msg = probe_message(json!({
        "op": "*",
        "args": [ { "op": "index", "args": ["s", { "op": "-", "args": ["k", 1] }] }, 2.0 ]
    }));
    assert!(
        msg.contains("E_TREEWALK_RECUR_UNAVAILABLE"),
        "expected the fail-closed fault, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// 3. Rejections — the compile path
// ---------------------------------------------------------------------------

fn assert_probe_rejected_with(body: Value, code: &str, what: &str) {
    let msg = probe_message(body);
    assert!(msg.contains(code), "{what}: expected `{code}`, got: {msg}");
}

#[test]
fn forward_self_read_is_rejected() {
    assert_probe_rejected_with(
        json!({ "op": "index", "args": ["s", { "op": "+", "args": ["k", 1] }] }),
        "recurrence_not_wellfounded",
        "index(s, k+1) names a cell the sweep has not reached",
    );
}

#[test]
fn same_cell_self_read_is_rejected() {
    assert_probe_rejected_with(
        json!({ "op": "index", "args": ["s", "k"] }),
        "recurrence_not_wellfounded",
        "index(s, k) defines s in terms of itself, not of an earlier position",
    );
}

#[test]
fn bare_self_read_is_rejected() {
    assert_probe_rejected_with(
        json!({ "op": "+", "args": [
            "s",
            { "op": "index", "args": ["s", { "op": "-", "args": ["k", 1] }] }
        ] }),
        "recurrence_not_wellfounded",
        "a bare `s` names the whole array, which does not exist during the sweep",
    );
}

#[test]
fn non_affine_self_index_is_rejected() {
    assert_probe_rejected_with(
        json!({ "op": "index", "args": ["s", { "op": "*", "args": ["k", 2] }] }),
        "recurrence_not_wellfounded",
        "2*k does not name a position relative to the cell being written",
    );
}

/// `index(s, k - index(lag, k))` reads its lag from DATA: `lag[k]` is a value,
/// not a symbol with a range, so the index is not affine in `k` and the refusal
/// is correct. It is also the expression an author porting a data-chained model
/// writes, so both refusals — the compile path's and the validator's — have to
/// name the contraction that does work.
const DATA_LAG_GUIDANCE: [&str; 2] = ["If the offset is read from data", "index(s, k - a)"];

fn data_valued_lag_read() -> Value {
    json!({ "op": "index", "args": ["s", {
        "op": "-", "args": ["k", { "op": "index", "args": ["lag", "k"] }]
    }] })
}

#[test]
fn data_valued_lag_compile_refusal_names_the_contraction() {
    let msg = probe_message(data_valued_lag_read());
    assert!(
        msg.contains("recurrence_not_wellfounded"),
        "expected `recurrence_not_wellfounded`, got: {msg}"
    );
    for want in DATA_LAG_GUIDANCE {
        assert!(msg.contains(want), "message lacks {want:?}: {msg}");
    }
}

#[test]
fn data_valued_lag_validation_refusal_names_the_contraction() {
    let file = load_string(&doc_with_body(data_valued_lag_read())).expect("probe parses");
    let refusals: Vec<_> = earthsci_ast::validate(&file)
        .structural_errors
        .into_iter()
        .filter(|e| e.code.to_string() == "recurrence_not_wellfounded")
        .collect();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    for want in DATA_LAG_GUIDANCE {
        assert!(
            refusals[0].message.contains(want),
            "message lacks {want:?}: {}",
            refusals[0].message
        );
    }
}

#[test]
fn constant_self_index_is_rejected() {
    assert_probe_rejected_with(
        json!({ "op": "index", "args": ["s", 1] }),
        "recurrence_not_wellfounded",
        "a constant index does not say which axis the recurrence folds along",
    );
}

/// An UNPROVABLE lag still counts as an offset on its axis, so two of them is
/// still two axes. Admitting an unprovable lag identifies the recurrence axis;
/// it does not stop counting them. This is the one place an unprovable lag
/// still rejects, and it is easy to lose in a refactor — the Go binding's
/// author pinned the same boundary independently.
#[test]
fn two_unprovable_lags_are_still_two_axes() {
    let doc = json!({
      "esm": "2.0.0",
      "metadata": { "name": "R2", "description": "probe", "authors": ["t"] },
      "index_sets": { "rows": { "kind": "interval", "size": 3 },
                      "cols": { "kind": "interval", "size": 3 } },
      "models": { "R2": {
        "tolerance": { "rel": 1e-9 },
        "variables": {
          "n": { "type": "parameter", "units": "1", "default": 1 },
          "m": { "type": "unknown", "shape": ["rows", "cols"], "units": "1" }
        },
        "equations": [ { "lhs": "m", "rhs": {
          "op": "faq", "args": [], "output_idx": ["i", "j"],
          "ranges": { "i": { "from": "rows" }, "j": { "from": "cols" } },
          "expr": { "op": "index", "args": ["m",
                      { "op": "-", "args": ["i", "n"] },
                      { "op": "-", "args": ["j", "n"] } ] } } } ]
      } }
    })
    .to_string();
    let codes = validation_codes(&doc);
    assert!(
        codes.iter().any(|(c, _)| c == "recurrence_not_wellfounded"),
        "expected `recurrence_not_wellfounded`, got {codes:?}"
    );
}

/// A self-read on TWO axes at once. `m[i,j]` reading `m[i−1, j−1]` has no
/// single axis to fold along: the sweep would have to advance both at once.
#[test]
fn self_read_offset_on_two_axes_is_rejected() {
    let doc = json!({
      "esm": "2.0.0",
      "metadata": { "name": "R2", "description": "probe", "authors": ["t"] },
      "index_sets": { "rows": { "kind": "interval", "size": 3 },
                      "cols": { "kind": "interval", "size": 3 } },
      "models": { "R2": {
        "tolerance": { "rel": 0.0, "abs": 0.0 },
        "variables": { "m": { "type": "unknown", "shape": ["rows", "cols"], "units": "1" } },
        "equations": [ { "lhs": "m", "rhs": {
          "op": "faq", "args": [], "output_idx": ["i", "j"],
          "ranges": { "i": { "from": "rows" }, "j": { "from": "cols" } },
          "expr": { "op": "index", "args": ["m",
                      { "op": "-", "args": ["i", 1] },
                      { "op": "-", "args": ["j", 1] } ] } } } ],
        "tests": [ { "id": "probe", "description": "probe",
          "time_span": { "start": 0.0, "end": 0.0 },
          "assertions": [ { "variable": "m", "time": 0.0, "expected": 1.0,
                            "coords": { "rows": 1, "cols": 1 } } ] } ]
      } }
    })
    .to_string();
    let file = load_string(&doc).expect("probe parses");
    let results = run_inline_tests_with_options(&file, &interpreter_options(None));
    assert_eq!(results.len(), 1);
    let msg = &results[0].message;
    assert!(
        msg.contains("recurrence_not_wellfounded"),
        "expected `recurrence_not_wellfounded`, got: {msg}"
    );
}

/// The `makearray` spelling. Its regions are ORDERED and §4.3.2's overlap rule
/// is "later entries overwrite earlier ones", which reads like a licence to
/// define position `k` from position `k−1`. It is not one — the region order
/// fixes which write wins, not the order cells are evaluated in — so it is
/// refused with the code that says the READ is causal but the CARRIER cannot
/// sequence it. Before this feature it produced no value and said nothing.
#[test]
fn makearray_region_self_read_is_refused_as_unsupported_form() {
    let doc = json!({
      "esm": "2.0.0",
      "metadata": { "name": "RM", "description": "probe", "authors": ["t"] },
      "index_sets": { "steps": { "kind": "interval", "size": 4 } },
      "models": { "RM": {
        "tolerance": { "rel": 0.0, "abs": 0.0 },
        "variables": { "s": { "type": "unknown", "shape": ["steps"], "units": "1" } },
        "equations": [ { "lhs": "s", "rhs": {
          "op": "makearray", "args": [],
          "regions": [ [[1, 1]], [[2, 4]] ],
          "values": [ 1.0, {
            "op": "faq", "args": [], "output_idx": ["k"],
            "ranges": { "k": [2, 4] },
            "expr": { "op": "*", "args": [
              { "op": "index", "args": ["s", { "op": "-", "args": ["k", 1] }] }, 2.0 ] } } ] } } ],
        "tests": [ { "id": "probe", "description": "probe",
          "time_span": { "start": 0.0, "end": 0.0 },
          "assertions": [ { "variable": "s", "time": 0.0, "expected": 1.0,
                            "coords": { "steps": 1 } } ] } ]
      } }
    })
    .to_string();
    let file = load_string(&doc).expect("probe parses");
    let results = run_inline_tests_with_options(&file, &interpreter_options(None));
    assert_eq!(results.len(), 1);
    let msg = &results[0].message;
    assert!(
        msg.contains("recurrence_unsupported_form"),
        "expected `recurrence_unsupported_form`, got: {msg}"
    );
    // The code is the refusal's own, not only text in its message.
    let Err(err) = earthsci_ast::esm_problem(
        &file,
        (0.0, 0.0),
        earthsci_ast::ProblemOptions {
            compiler: Some(earthsci_ast::Compiler::Interpreter),
            ..Default::default()
        },
    ) else {
        panic!("the makearray self-read must be refused");
    };
    assert_eq!(err.code(), Some("recurrence_unsupported_form"), "{err}");
}

// ---------------------------------------------------------------------------
// 3a. The SHARED rejection corpus
// ---------------------------------------------------------------------------
//
// `tests/conformance/recurrence/rejections.json` is the cross-binding pin: the
// same malformed documents, driven by every binding, each asserted on its
// (code, path) pair. The per-binding tests above and below are the readable
// ones; this is the one that keeps five bindings from drifting apart, which is
// why the boundary case `unprovable_offset_on_two_axes` lives there rather than
// only in a unit test.
//
// What it pins is deliberately narrow — the code and the JSON pointer, never the
// prose. The same defect legitimately reads differently depending on which check
// reached it first (an unbound parameter used as a whole index is reported by the
// coefficient test in some bindings and the affinity test in others, and both are
// correct), so pinning wording would make the first reworded message a
// conformance failure.

#[test]
fn the_shared_rejection_corpus_agrees_on_code_and_path() {
    let path = common::repo_fixture("conformance/recurrence/rejections.json");
    let raw = std::fs::read_to_string(&path).expect("rejections.json is readable");
    let corpus: Value = serde_json::from_str(&raw).expect("rejections.json parses");

    // The prose exclusion is part of the contract, so assert the manifest still
    // says so: a later edit flipping `message` to true would silently start
    // requiring five bindings to agree on wording.
    assert_eq!(
        corpus["pinned"]["message"],
        Value::Bool(false),
        "this category pins (code, path) and NOT message prose"
    );

    let cases = corpus["cases"].as_array().expect("cases is an array");
    assert_eq!(cases.len(), 29, "the corpus size is itself a pin");
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let want_code = case["expected_code"].as_str().expect("expected_code");
        let want_path = case["expected_path"].as_str().expect("expected_path");
        let doc = case["document"].to_string();
        // `validate_text`, NOT `validate(&file)`. The latter takes an already-
        // loaded `EsmFile`, which can only exist by having come through a
        // schema-validating loader — its own docs say `schema_errors` is
        // "always empty for this function" — so the schema guard below would
        // have passed vacuously forever, which is exactly the failure mode the
        // guard exists to prevent. (Caught by the Go binding's author reading
        // the entry point's contract rather than its name; the first version of
        // this test had the vacuous form.)
        let report = earthsci_ast::validate_text(&doc, None);
        // Each case is illegal for exactly ONE reason — the recurrence rule. A
        // document that drifted schema-invalid would be rejected for a shape
        // error instead, satisfying an "it was rejected" check while testing
        // nothing about this construct.
        assert!(
            report.schema_errors.is_empty(),
            "{id}: the corpus document must be schema-valid so the finding under \
             test is the recurrence rule and not a shape error; got {:?}",
            report.schema_errors
        );
        let got = report
            .structural_errors
            .into_iter()
            .map(|e| (e.code.to_string(), e.path))
            .collect::<Vec<_>>();
        // The gate must not have been pre-empted by a cycle / load-level
        // failure. This states the candidacy regression (CONFORMANCE_SPEC
        // §5.19.5) directly, independently of the per-case pair below: gating
        // the self-edge exemption on well-foundedness instead of candidacy
        // collapses every one of these to a whole-document error, and without
        // this assertion that reads as "some other code came back".
        // `circular_dependency` is the code Rust could actually emit here;
        // `load_error` is the cross-binding spelling, kept so the guard keeps
        // its meaning if one is ever introduced (the Go binding names its own
        // local analogue `validation_failed` alongside both). A binding
        // asserting only on a code it cannot emit has written a comment, not a
        // check.
        assert!(
            !got.iter()
                .any(|(c, _)| c == "load_error" || c == "circular_dependency"),
            "{id}: the recurrence diagnosis was pre-empted by a whole-document / cycle \
             error — gate the self-edge exemption on CANDIDACY, not on the \
             well-foundedness verdict (CONFORMANCE_SPEC §5.19.5); got {got:?}"
        );
        assert!(
            got.iter().any(|(c, p)| c == want_code && p == want_path),
            "{id}: expected ({want_code}, {want_path}); got {got:?}. \
             Why this case is illegal: {}",
            case["why"].as_str().unwrap_or("")
        );
    }

    // The accepted neighbours are valid documents: nothing is reported.
    let accepted = corpus["accepted"].as_array().expect("accepted is an array");
    assert!(!accepted.is_empty());
    for case in accepted {
        let report = earthsci_ast::validate_text(&case["document"].to_string(), None);
        assert!(
            report.schema_errors.is_empty() && report.structural_errors.is_empty(),
            "{}: {} got {:?} {:?}",
            case["id"],
            case["why"],
            report.schema_errors,
            report.structural_errors
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Rejections — the structural validator
// ---------------------------------------------------------------------------
//
// The compile path above refuses these when a document is EVALUATED. The
// structural validator has to refuse them when a document is merely VALIDATED,
// because that is the only check the two non-evaluating bindings can run
// (CONFORMANCE_SPEC §5.19.5) — and because an author who never simulates should
// still be told.

fn validation_codes(doc: &str) -> Vec<(String, String)> {
    let file = load_string(doc).expect("probe parses");
    earthsci_ast::validate(&file)
        .structural_errors
        .into_iter()
        .map(|e| (e.code.to_string(), e.path))
        .collect()
}

#[test]
fn structural_validator_rejects_a_forward_self_read() {
    let codes = validation_codes(&doc_with_body(
        json!({ "op": "index", "args": ["s", { "op": "+", "args": ["k", 1] }] }),
    ));
    assert!(
        codes.contains(&(
            "recurrence_not_wellfounded".to_string(),
            "/models/R/equations/0/rhs".to_string()
        )),
        "expected the code at the equation's rhs pointer, got {codes:?}"
    );
}

#[test]
fn structural_validator_rejects_a_makearray_region_self_read() {
    let doc = json!({
      "esm": "2.0.0",
      "metadata": { "name": "R", "description": "probe", "authors": ["t"] },
      "index_sets": { "steps": { "kind": "interval", "size": 4 } },
      "models": { "R": {
        "tolerance": { "rel": 0.0, "abs": 0.0 },
        "variables": { "s": { "type": "unknown", "shape": ["steps"], "units": "1" } },
        "equations": [ { "lhs": "s", "rhs": {
          "op": "makearray", "args": [],
          "regions": [ [[1, 1]], [[2, 4]] ],
          "values": [ 1.0, {
            "op": "faq", "args": [], "output_idx": ["k"],
            "ranges": { "k": [2, 4] },
            "expr": { "op": "index", "args": ["s", { "op": "-", "args": ["k", 1] }] } } ] } } ]
      } }
    })
    .to_string();
    let codes = validation_codes(&doc);
    assert!(
        codes
            .iter()
            .any(|(c, _)| c == "recurrence_unsupported_form"),
        "expected `recurrence_unsupported_form`, got {codes:?}"
    );
}

/// The corpus fixture every binding must ACCEPT. Rejection parity cuts both
/// ways: a binding that treats a self-read as a cycle rejects a legal document,
/// which is the same defect as admitting an illegal one.
#[test]
fn the_valid_corpus_recurrence_validates_clean() {
    let path = common::repo_fixture("valid/recurrence_causal_self_reference.esm");
    let file = load_path(&path).expect("fixture parses");
    let report = earthsci_ast::validate(&file);
    let recurrence: Vec<_> = report
        .structural_errors
        .iter()
        .filter(|e| e.code.to_string().starts_with("recurrence_"))
        .collect();
    assert!(
        recurrence.is_empty(),
        "a well-founded recurrence must validate clean, got {recurrence:?}"
    );
}

/// Every spelling of `k - 1` that esm-spec §4.3.1.1's coefficient walk admits
/// after the canonical form validates clean AND evaluates as the read it
/// names, on both compilers: the walk decides admission, while the read is
/// evaluated as written (a three-operand `-` as its left fold).
#[test]
fn canonical_index_spellings_validate_and_evaluate() {
    let path = common::repo_fixture("valid/recurrence_index_canonical_forms.esm");
    let file = load_path(&path).expect("fixture parses");
    let report = earthsci_ast::validate(&file);
    assert!(
        report.structural_errors.is_empty(),
        "every canonical spelling must validate clean, got {:?}",
        report.structural_errors
    );
    for compiler in [
        earthsci_ast::Compiler::Interpreter,
        earthsci_ast::Compiler::Native,
    ] {
        let results = earthsci_ast::run_inline_tests_with_options(
            &file,
            &earthsci_ast::InlineTestOptions {
                compiler: Some(compiler),
                ..Default::default()
            },
        );
        assert_eq!(results.len(), 15, "{compiler:?}: one result per assertion");
        for r in &results {
            assert!(r.passed, "{compiler:?}: {}", r.message);
        }
    }
}

/// A two-variable cycle must NOT be mistaken for a recurrence, and admitting a
/// recurrence must not make one start working.
///
/// The distinction is exactly the self-edge: `V → V` through a strictly earlier
/// position is an ORDERING within one variable and is dropped from the observed
/// dependency graph, while `a → b → a` is a genuine cycle with no order that
/// satisfies it. So this document must keep producing nothing, and — the part
/// this feature could have broken — it must not be diagnosed as a recurrence
/// on the way.
///
/// Note what is NOT claimed here. Rust's `circular_dependency` code is about
/// MODEL-to-model coupling, not variable-to-variable, and the array path's
/// two-variable algebraic cycle is a pre-existing gap: it fails to materialize
/// rather than being diagnosed (`tests/conformance/simulate_cycles`'
/// `cyclic_algebraic` covers the scalar path, which does fail fast). This test
/// pins the property this change is responsible for and does not overstate the
/// one it inherited.
#[test]
fn a_two_variable_cycle_is_not_a_recurrence_and_still_produces_nothing() {
    let cyclic = json!({
      "esm": "2.0.0",
      "metadata": { "name": "C", "description": "probe", "authors": ["t"] },
      "index_sets": { "steps": { "kind": "interval", "size": 4 } },
      "models": { "C": {
        "tolerance": { "rel": 1e-9 },
        "variables": {
          "a": { "type": "unknown", "shape": ["steps"], "units": "1" },
          "b": { "type": "unknown", "shape": ["steps"], "units": "1" }
        },
        "equations": [
          { "lhs": "a", "rhs": { "op": "faq", "args": [], "output_idx": ["k"],
            "ranges": { "k": { "from": "steps" } },
            "expr": { "op": "index", "args": ["b", "k"] } } },
          { "lhs": "b", "rhs": { "op": "faq", "args": [], "output_idx": ["k"],
            "ranges": { "k": { "from": "steps" } },
            "expr": { "op": "index", "args": ["a", "k"] } } }
        ],
        "tests": [ { "id": "probe", "description": "probe",
          "time_span": { "start": 0.0, "end": 0.0 },
          "assertions": [ { "variable": "a", "time": 0.0, "expected": 1.0,
                            "coords": { "steps": 1 } } ] } ]
      } }
    })
    .to_string();
    let codes = validation_codes(&cyclic);
    assert!(
        !codes.iter().any(|(c, _)| c.starts_with("recurrence_")),
        "a two-variable cycle is not a recurrence diagnosis, got {codes:?}"
    );
    let file = load_string(&cyclic).expect("probe parses");
    let results = run_inline_tests_with_options(&file, &interpreter_options(None));
    assert_eq!(results.len(), 1);
    assert!(
        results[0].actual.is_none() && !results[0].passed,
        "a two-variable cycle must still produce no value, got actual={:?}",
        results[0].actual
    );
}

// ---------------------------------------------------------------------------
// 5. THE SECOND EVALUATION PATH — the build pipeline
// ---------------------------------------------------------------------------
//
// A recurrence has two evaluation routes, and for a while it worked on one and
// was silently dead on the other. Everything above this point drives the
// per-step observed materialization, which is what `esm test` uses. That is
// exactly the gap that let the defect through: nine fixtures and a whole
// conformance tier, all verified on one of two paths.
//
// The build pipeline is the other route, and it is not an edge case — it is
// taken by ANY document that ingests data (one column the recurrence never
// reads is enough) and by EVERY document under `esm simulate`, whose static
// branch rebuilds with `build_pipeline = true` in order to materialize array
// observeds at all. Before the fix, the self-read there fell through to an
// unbound-name NaN, and `max(NaN, 0.0)` returned `0.0` because IEEE-754 `max`
// yields the non-NaN operand — so a body containing a clamp, which the
// motivating fold's body is, produced a finite, plausible, monotone, wrong
// answer with nothing logged.
//
// These tests take that path with NO providers, which is what makes them
// runnable in any environment: `build_pipeline: true` is set directly, so no
// data reader has to be linked. Ingestion reaches the same
// `prepare::eval_observed`.

/// Materialize a fixture through the BUILD PIPELINE and return its fields.
fn pipeline_fields(name: &str) -> std::collections::HashMap<String, ndarray::ArrayD<f64>> {
    let opts = earthsci_ast::ProblemOptions {
        // The pipeline's per-cell walk is refused by a strict native (#484), so
        // these semantics are checked on the reference evaluator.
        compiler: Some(earthsci_ast::Compiler::Interpreter),
        // The two settings that make this the pipeline path rather than the
        // per-step one. `Auto` because these documents integrate nothing, so
        // asking for a compiled right-hand side would compile one with nothing
        // to integrate.
        build_pipeline: true,
        rhs: earthsci_ast::Rhs::Auto,
        ..Default::default()
    };
    problem_fields(name, opts)
}

/// Build a fixture through `esm_problem` with `opts` and return the fields its
/// construction materialized.
fn problem_fields(
    name: &str,
    opts: earthsci_ast::ProblemOptions,
) -> std::collections::HashMap<String, ndarray::ArrayD<f64>> {
    let file = load_path(fixture(name)).expect("fixture parses");
    let prob = earthsci_ast::esm_problem(&file, (0.0, 0.0), opts)
        .unwrap_or_else(|e| panic!("{name}: esm_problem failed: {e}"));
    prob.observed_fields().clone()
}

/// Every inline assertion of a fixture, re-checked against the field the BUILD
/// PIPELINE materialized rather than the one the per-step path produced. The
/// two paths must agree to the bit: they are the same construct, and §5.19.1
/// says its value is fully determined.
fn assert_pipeline_matches_assertions(name: &str) {
    assert_fields_match_assertions(name, &pipeline_fields(name));
}

/// Every coords assertion of fixture `name`'s inline tests, checked to the bit
/// against `fields`.
fn assert_fields_match_assertions(
    name: &str,
    fields: &std::collections::HashMap<String, ndarray::ArrayD<f64>>,
) {
    let file = load_path(fixture(name)).expect("fixture parses");
    let models = file.models.as_ref().expect("fixture has models");
    let (model_name, model) = models.iter().next().expect("one model");
    let mut checked = 0usize;
    for test in model.tests.as_deref().unwrap_or_default() {
        for (i, a) in test.assertions.iter().enumerate() {
            let Some(coords) = a.coords.as_ref() else {
                continue;
            };
            // Fields are keyed bare or model-qualified depending on the path.
            let field = fields
                .get(&a.variable)
                .or_else(|| fields.get(&format!("{model_name}.{}", a.variable)))
                .unwrap_or_else(|| {
                    panic!(
                        "{name}: the build materialized NO field for '{}' — \
                         keys were {:?}. An absent field is how this defect first \
                         looked, so it is a failure, not a skip.",
                        a.variable,
                        fields.keys().collect::<Vec<_>>()
                    )
                });
            // Coordinates are 1-based in document order.
            let idx: Vec<usize> = model
                .variables
                .get(&a.variable)
                .and_then(|v| v.shape.as_ref())
                .expect("asserted variable is array-shaped")
                .iter()
                .map(|ax| (coords[ax] as usize) - 1)
                .collect();
            let actual = *field
                .get(ndarray::IxDyn(&idx))
                .unwrap_or_else(|| panic!("{name}: cell {idx:?} outside the materialized field"));
            assert_eq!(
                actual.to_bits(),
                a.expected.to_bits(),
                "{name}: {}[{}] on '{}' at {coords:?} — the build gave {actual:?} \
                 where the document pins {:?}. The per-step path agrees with the pin, so a \
                 mismatch here means the two evaluation routes disagree about the same \
                 construct.",
                test.id,
                i + 1,
                a.variable,
                a.expected,
            );
            checked += 1;
        }
    }
    assert!(
        checked > 0,
        "{name}: no coords assertion was checked — this test would pass vacuously"
    );
}

macro_rules! pipeline_test {
    ($fn_name:ident, $fixture:literal) => {
        #[test]
        fn $fn_name() {
            assert_pipeline_matches_assertions($fixture);
        }
    };
}

pipeline_test!(pipeline_doubling, "01_recurrence_doubling.esm");
pipeline_test!(
    pipeline_cancellation_ladder,
    "02_recurrence_cancellation_ladder.esm"
);
pipeline_test!(pipeline_multi_lag, "03_recurrence_multi_lag.esm");
pipeline_test!(
    pipeline_banded_lag_fold,
    "04_recurrence_banded_lag_fold.esm"
);
pipeline_test!(pipeline_two_axes, "05_recurrence_two_axes.esm");
pipeline_test!(pipeline_float32_state, "06_recurrence_float32_state.esm");
pipeline_test!(
    pipeline_thirty_eight_lags,
    "07_recurrence_thirty_eight_lags.esm"
);
pipeline_test!(
    pipeline_parameter_valued_lag,
    "08_recurrence_parameter_valued_lag.esm"
);
pipeline_test!(
    pipeline_through_expression_template,
    "09_recurrence_through_expression_template.esm"
);
pipeline_test!(
    pipeline_recurrence_group,
    "13_recurrence_group_two_variables.esm"
);
pipeline_test!(
    pipeline_recurrence_group_order_pin,
    "14_recurrence_group_order_pin.esm"
);
pipeline_test!(
    pipeline_recurrence_group_same_cell_order,
    "15_recurrence_group_same_cell_order.esm"
);
pipeline_test!(
    pipeline_recurrence_group_contracting_member,
    "16_recurrence_group_contracting_member.esm"
);
pipeline_test!(
    pipeline_recurrence_group_frame_spellings,
    "17_recurrence_group_frame_spellings.esm"
);
pipeline_test!(
    pipeline_recurrence_group_same_cell_spellings,
    "18_recurrence_group_same_cell_spellings.esm"
);

/// A recurrence group built by `esm_problem` with default options. A document
/// with no state is evaluated statically from the flattened system, so this is
/// the group stacked on the flattened route rather than on the inline-test
/// runner's; both must give the values the fixtures pin.
macro_rules! default_problem_test {
    ($fn_name:ident, $fixture:literal) => {
        #[test]
        fn $fn_name() {
            let fields = problem_fields($fixture, earthsci_ast::ProblemOptions::default());
            assert_fields_match_assertions($fixture, &fields);
        }
    };
}

default_problem_test!(
    default_problem_recurrence_group,
    "13_recurrence_group_two_variables.esm"
);
default_problem_test!(
    default_problem_recurrence_group_order_pin,
    "14_recurrence_group_order_pin.esm"
);
default_problem_test!(
    default_problem_recurrence_group_same_cell_order,
    "15_recurrence_group_same_cell_order.esm"
);
default_problem_test!(
    default_problem_recurrence_group_contracting_member,
    "16_recurrence_group_contracting_member.esm"
);
default_problem_test!(
    default_problem_recurrence_group_frame_spellings,
    "17_recurrence_group_frame_spellings.esm"
);
default_problem_test!(
    default_problem_recurrence_group_same_cell_spellings,
    "18_recurrence_group_same_cell_spellings.esm"
);

/// The regression itself, stated as a value that must NOT come back.
///
/// `04`'s body is `−max(r[y−a], 0) · P[a+1]`. With the self-read resolving to
/// NaN and the clamp laundering it to zero, every recurrence term contributes
/// nothing and the field comes back as the non-recurrent `b[y]` const verbatim.
/// That is what the pipeline path returned before the fix, and it is finite,
/// plausible and monotone — so the only way to catch it is to name it.
#[test]
fn the_pipeline_does_not_return_the_non_recurrent_term_verbatim() {
    let fields = pipeline_fields("04_recurrence_banded_lag_fold.esm");
    let field = fields
        .get("r")
        .or_else(|| fields.get("RecurrenceBandedLagFold.r"))
        .expect("the pipeline materialized 'r'");
    let laundered = [1e-16, 1.0, 1e-16, 100000000.0, 3.0, -1e16];
    let got: Vec<f64> = field.iter().copied().collect();
    assert_ne!(
        got, laundered,
        "the build pipeline returned the b[y] const verbatim — every recurrence term \
         contributed zero, which is the NaN-laundered-by-max signature (esm-spec §4.3.1.1, \
         CONFORMANCE_SPEC §5.19.4)"
    );
    assert_eq!(
        got[2].to_bits(),
        (-1.0f64).to_bits(),
        "r[3] must be exactly -1.0 on this path too; got {:?}",
        got[2]
    );
}
