//! Every backend pass of the tape can be switched off ([`crate::passes`],
//! esm-libraries-spec §2.5.14): the build with the pass off writes the
//! per-cell oracle's `dy` bit for bit through every executor and layout the
//! A/B harness runs, and the build report says the pass did not run. Over the
//! fixtures together, every pass fires in the default build, so each switch is
//! measured against a build in which its pass did something.

use super::super::ArrayCompiled;
use super::ir::Cadence;
use super::test_support::{AbOptions, Scratches, ab_harness, compile, no_params, superop_cfg};
use super::unread::lane_form;
use crate::passes::{PassLevel, PassRecord, PassSwitches, optimization_passes};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The fixtures, each with the state range its harness seeds.
fn fixtures() -> Vec<(&'static str, Value, f64, f64)> {
    // The known-zero fixture is a few dozen terms: built at the limit the
    // fixtures are written for.
    super::lower::set_kept_permille(super::known_at_build_tests::FIXTURE_PERMILLE);
    use super::batch_tests::many_lookups;
    use super::lowering_limit_tests::{axis_at, count_doc, indicator, query};
    use super::narrow_tests::column_doc;
    use super::test_support::{ix, op, plus};
    let wk = ix("w", vec![json!("k")]);
    let scaled = plus(op("*", vec![json!(2.0), wk]), json!(1.0));
    let column = op("*", vec![scaled, ix("u", vec![json!("i"), json!("k")])]);
    vec![
        ("calls", many_lookups(4, true, false), 0.25, 2.5),
        ("scalar calls", many_lookups(4, false, true), 0.25, 2.5),
        (
            "count",
            count_doc(9, indicator(op("<=", vec![axis_at("zc"), query()]))),
            0.25,
            2.5,
        ),
        (
            "column",
            column_doc("passes_column", json!({}), column),
            -2.0,
            2.0,
        ),
        (
            "read axes",
            // Dropping a saves 38 * 11 * (11 - 1) = 4180 elements,
            // just above the default 4096. Only the separate chain
            // test needs enough cells to drop e from [c, e] as well.
            super::narrow_work_tests::mixing_doc(38),
            0.5,
            2.0,
        ),
        (
            "recurrence",
            super::sweep_rows_tests::two_axis_state_doc(),
            -2.0,
            2.0,
        ),
        (
            "scan",
            super::tests::makearray_scan_doc(7, 3, "from_bottom"),
            -2.0,
            2.0,
        ),
        (
            "shifted scan",
            super::tests::makearray_scan_doc(7, 0, "shifted"),
            -2.0,
            2.0,
        ),
        (
            "branches",
            super::taken_branch_tests::branches_doc(),
            -2.0,
            2.0,
        ),
        (
            "a select on indices",
            super::known_at_build_tests::fixture("select_uniform"),
            -2.0,
            2.0,
        ),
        (
            "sums",
            super::lane_lists_tests::doc(super::lane_lists_tests::pair(), "a"),
            -2.0,
            2.0,
        ),
        (
            "a covered region",
            super::covered_regions_tests::jacobian_entry_doc(),
            -2.0,
            2.0,
        ),
        (
            "a sum over a table's reads",
            super::table_sum_tests::doc(8, ["l", "e"], false),
            -1.0,
            6.0,
        ),
        (
            "selects by position",
            super::decided_tests::doc(40),
            -2.0,
            2.0,
        ),
        (
            "rows nothing reads",
            super::unread_tests::chain(40),
            -2.0,
            2.0,
        ),
        (
            "known zeros",
            super::known_at_build_tests::fixture("sparse_zero_inside"),
            0.25,
            2.5,
        ),
    ]
}

pub(super) fn harness(compiled: &ArrayCompiled, lo: f64, hi: f64) {
    let opts = AbOptions {
        params: &no_params(),
        seeds: 3,
        lo,
        hi,
        times: &[0.0, 0.37, 2.5],
        scratches: Scratches::Warm,
        row_major_and_split: true,
    };
    ab_harness(compiled, &opts);
}

/// The pass records of the tape build (`fused`) or the XLA emitter's input.
fn records(compiled: &ArrayCompiled, fused: bool) -> Vec<PassRecord> {
    let cfg = fused.then(superop_cfg);
    compiled.build_tape_opts(&HashSet::new(), cfg).1.passes
}

fn record<'a>(recs: &'a [PassRecord], name: &str) -> Option<&'a PassRecord> {
    recs.iter().find(|r| r.name == name)
}

fn backend_passes() -> impl Iterator<Item = &'static str> {
    optimization_passes()
        .iter()
        .filter(|p| p.level == PassLevel::Backend)
        .map(|p| p.name)
}

#[test]
fn the_report_lists_each_backend_pass_of_its_backend_in_order() {
    let compiled = compile(fixtures().remove(0).1);
    for (fused, backend) in [(true, "tape"), (false, "xla")] {
        let recs = records(&compiled, fused);
        let want: Vec<_> = optimization_passes()
            .iter()
            .filter(|p| p.level == PassLevel::Backend && p.backends.contains(&backend))
            .map(|p| p.name)
            .collect();
        let got: Vec<_> = recs.iter().map(|r| r.name).collect();
        assert_eq!(got, want, "{backend}");
        for r in &recs {
            assert_eq!(r.level, PassLevel::Backend);
            assert_eq!(r.backend, Some(backend), "{}", r.name);
            let default_on = optimization_passes()
                .iter()
                .find(|p| p.name == r.name)
                .unwrap()
                .default_on;
            assert_eq!(
                r.ran, default_on,
                "{backend}: {} runs by its default",
                r.name
            );
        }
    }
}

#[test]
fn call_batching_is_only_built_for_the_tape_executor() {
    let compiled = compile(super::batch_tests::many_lookups(4, true, false));
    let native = records(&compiled, true);
    assert!(record(&native, "call_batching").unwrap().fired > 0);
    let (prog, report) = compiled.build_tape_opts(&HashSet::new(), None);
    assert!(prog.unwrap().call_batches.is_empty());
    assert!(record(&report.passes, "call_batching").is_none());
}

#[test]
fn callable_operator_bodies_are_not_counted_as_pruned() {
    let compiled = compile(super::batch_tests::many_lookups(1, true, false));
    let (prog, report) = compiled.build_tape(&HashSet::new());
    let prog = prog.unwrap();
    assert!(!prog.funcs.is_empty());
    let output_only = prog.section_range(Cadence::Continuous).len() - prog.n_rhs as usize;
    let prune = record(&report.passes, "prune").unwrap();
    assert!(prune.ran);
    assert_eq!(prune.fired, output_only as u64);
}

#[test]
fn every_backend_pass_fires_on_some_fixture() {
    let mut fired: HashMap<&str, u64> = HashMap::new();
    for (_, doc, _, _) in fixtures() {
        // Every backend pass switched on, those off by default included.
        let mut compiled = compile(doc);
        compiled.passes = all_backend_on();
        // As a Problem's program, and as a lane program, which publishes no
        // observed and so may leave rows of one out.
        let lane = lane_form::with(|| records(&compiled, true));
        for r in records(&compiled, true).into_iter().chain(lane) {
            *fired.entry(r.name).or_default() += r.fired;
        }
    }
    // `smaller_batches` acts at a cell program's batches, not in a tape:
    // `tests/cell_program.rs` checks it fires and keeps the bits.
    for name in backend_passes().filter(|&n| n != "smaller_batches") {
        assert!(
            fired.get(name).copied().unwrap_or(0) > 0,
            "{name} fired on no fixture: {fired:?}"
        );
    }
}

#[test]
fn each_backend_pass_off_keeps_the_oracle_bits() {
    // Every (pass, fixture) pair is checked, and the failures are reported
    // together.
    let mut failed = Vec::new();
    for name in backend_passes() {
        for (label, doc, lo, hi) in fixtures() {
            let run = std::panic::catch_unwind(|| {
                let mut compiled = compile(doc);
                compiled.passes = PassSwitches::new().with(name, false).expect("a pass");
                harness(&compiled, lo, hi);
                for fused in [true, false] {
                    let recs = records(&compiled, fused);
                    if let Some(r) = record(&recs, name) {
                        assert!(!r.ran, "{label}: {name} is off");
                        assert_eq!(r.fired, 0, "{label}: {name} is off");
                    }
                }
            });
            if run.is_err() {
                failed.push(format!("{name} off on {label}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The passes that are a part of another one and so do not run without it, each
/// with that pass; its summary in the registry says so. A later pass over what
/// another one makes is none of them ([`AFTER_FUSION`]).
const NEEDS: [(&str, &str); 3] = [
    ("taken_branch", "fuse"),
    ("sum_layout", "state_layout"),
    ("sweep_layout", "state_layout"),
];

#[test]
fn a_pass_switched_off_leaves_every_other_pass_running() {
    for (needing, needed) in NEEDS {
        let p = optimization_passes().iter().find(|p| p.name == needing);
        let says = format!("needs `{needed}`");
        assert!(p.is_some_and(|p| p.summary.contains(&says)), "{needing}");
    }
    for (label, doc, _, _) in fixtures() {
        let mut compiled = compile(doc);
        for base in [PassSwitches::new(), all_backend_on()] {
            compiled.passes = base;
            let with_all = records(&compiled, true);
            for off in backend_passes() {
                compiled.passes = base.with(off, false).expect("a pass");
                for (a, b) in with_all.iter().zip(&records(&compiled, true)) {
                    assert_eq!(a.name, b.name);
                    let without = b.name == off || NEEDS.contains(&(b.name, off));
                    assert_eq!(
                        b.ran,
                        a.ran && !without,
                        "{label}: {} with {off} off",
                        b.name
                    );
                }
            }
        }
    }
}

/// The passes that work on fused groups after `fuse` made them.
const AFTER_FUSION: [&str; 2] = ["decided_select", "unread_rows"];

/// Without fusion such a pass still runs in every build, and finds nothing.
#[test]
fn a_pass_over_fused_groups_runs_without_fusion() {
    for name in AFTER_FUSION {
        let mut fired = 0;
        for (label, doc, _, _) in fixtures() {
            let mut compiled = compile(doc);
            let of = |compiled: &ArrayCompiled| {
                let all = lane_form::with(|| records(compiled, true));
                let r = all.into_iter().find(|r| r.name == name);
                r.unwrap()
            };
            fired += of(&compiled).fired;
            compiled.passes = PassSwitches::new().with("fuse", false).expect("a pass");
            let off = of(&compiled);
            assert_eq!((off.ran, off.fired), (true, 0), "{label}: {name}");
        }
        assert!(fired > 0, "{name}");
    }
}

/// Every backend pass switched on, those off by default included.
fn all_backend_on() -> PassSwitches {
    backend_passes().fold(PassSwitches::new(), |s, name| {
        s.with(name, true).expect("a pass")
    })
}

#[test]
fn each_backend_pass_on_keeps_the_oracle_bits() {
    // The combined configuration is identical for every pass.
    let alone = backend_passes().map(|name| {
        let switches = PassSwitches::new()
            .all_off(PassLevel::Backend)
            .with(name, true)
            .expect("a pass");
        (name, switches)
    });
    let mut failed = Vec::new();
    for (name, switches) in alone.chain([("all backend passes", all_backend_on())]) {
        for (label, doc, lo, hi) in fixtures() {
            let run = std::panic::catch_unwind(|| {
                let mut compiled = compile(doc);
                compiled.passes = switches;
                harness(&compiled, lo, hi);
            });
            if run.is_err() {
                failed.push(format!("{name} on with {label}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn every_backend_pass_off_keeps_the_oracle_bits() {
    for (label, doc, lo, hi) in fixtures() {
        let mut compiled = compile(doc);
        compiled.passes = PassSwitches::new().all_off(PassLevel::Backend);
        harness(&compiled, lo, hi);
        for r in records(&compiled, true) {
            assert!(!r.ran, "{label}: {}", r.name);
        }
    }
}
