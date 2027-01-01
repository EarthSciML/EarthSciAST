//! Selects decided when the program is built ([`super::decided`]), against the
//! per-cell oracle, in both storage orders and at every executor.

use super::decided::forced;
use super::ir::{FusedSpec, MicroOp, TapeProgram};
use super::test_support::{
    AbOptions, Scratches, ab_harness, compile, d_eq_over, document, faq, idx, minus, no_params, op,
    plus, superop_cfg,
};
use crate::passes::PassSwitches;
use crate::simulate_array::{ArrayCompiled, take_const_array_oob};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Rows of the fixture.
pub(super) const ROWS: i64 = 6;

pub(super) fn choose(cond: Value, yes: Value, no: Value) -> Value {
    op("ifelse", vec![cond, yes, no])
}

pub(super) fn is(e: i64) -> Value {
    op("==", vec![json!("e"), json!(e)])
}

/// A model over `e` and `l` with the extra `vars` and `eqs`, each state
/// decaying towards what `y` and `s` are given.
pub(super) fn model(lanes: i64, vars: Value, mut eqs: Vec<Value>, y: Value, s: Value) -> Value {
    let sets = json!({
        "e": {"kind": "interval", "size": ROWS},
        "l": {"kind": "interval", "size": lanes}
    });
    let state = json!({"type": "unknown", "units": "1", "default": 1.0, "shape": ["l", "e"]});
    let lane = json!({"type": "unknown", "units": "1", "default": 1.0, "shape": ["l"]});
    let mut all = json!({"a": lane, "b": lane, "s": lane, "c": state, "y": state});
    for (k, v) in vars.as_object().unwrap() {
        all[k] = v.clone();
    }
    let own = |name: &str, at: &[Value]| minus(json!(0.1), idx(json!(name), at));
    let (l, e) = (json!("l"), json!("e"));
    let box_l = json!({"l": [1, lanes]});
    let box_le = json!({"l": [1, lanes], "e": [1, ROWS]});
    for name in ["a", "b"] {
        let rhs = own(name, std::slice::from_ref(&l));
        eqs.push(d_eq_over(name, &["l"], box_l.clone(), rhs));
    }
    let at = [l.clone(), e];
    eqs.push(d_eq_over("c", &["l", "e"], box_le.clone(), own("c", &at)));
    eqs.push(d_eq_over("y", &["l", "e"], box_le, plus(y, own("y", &at))));
    eqs.push(d_eq_over("s", &["l"], box_l, plus(s, own("s", &[l]))));
    document("decided", sets, json!({"variables": all, "equations": eqs}))
}

pub(super) fn lane(name: &str) -> Value {
    idx(json!(name), &[json!("l")])
}

pub(super) fn cell(name: &str) -> Value {
    idx(json!(name), &[json!("l"), json!("e")])
}

/// Cases by the row's number and by a table over the rows, one inside the
/// other and around a case only the state decides, whose thrown sides are
/// not-a-number for some lanes; and a sum over the rows that leaves one out.
pub(super) fn doc(lanes: i64) -> Value {
    let kept = op("*", vec![cell("c"), choose(is(5), lane("a"), cell("y"))]);
    let sum = faq(
        &[],
        json!({"e": [1, ROWS]}),
        choose(is(3), json!(0.0), kept),
    );
    cases(lanes, sum)
}

/// The cases of [`doc`], with `s` given `s`.
fn cases(lanes: i64, s: Value) -> Value {
    let kind = json!({"type": "unknown", "shape": ["e"]});
    let table = json!({"lhs": "kind", "rhs":
        {"op": "const", "args": [], "value": [1.0, 0.0, 2.0, 0.0, 2.0, 1.0]}});
    let of_kind = |k: f64| op("==", vec![idx(json!("kind"), &[json!("e")]), json!(k)]);
    let root = op("sqrt", vec![lane("a")]);
    let by_state = choose(
        op(">", vec![cell("c"), json!(0.0)]),
        op("*", vec![cell("c"), root.clone()]),
        lane("b"),
    );
    let y = choose(
        is(1),
        lane("a"),
        choose(
            of_kind(2.0),
            op("*", vec![by_state, op("log", vec![cell("c")])]),
            choose(
                op("or", vec![is(2), of_kind(1.0)]),
                json!(-0.0),
                plus(root, op("/", vec![lane("b"), cell("c")])),
            ),
        ),
    );
    model(lanes, json!({"kind": kind}), vec![table], y, s)
}

/// The program of `compiled` and what its `decided_select` pass did.
fn build(compiled: &ArrayCompiled) -> (TapeProgram, u64) {
    let (prog, report) = compiled.build_tape_opts(&HashSet::new(), Some(superop_cfg()));
    let fired = (report.passes.iter()).find(|r| r.name == "decided_select");
    (prog.unwrap(), fired.unwrap().fired)
}

fn selects(ops: &[MicroOp]) -> usize {
    let select = |m: &&MicroOp| matches!(m, MicroOp::Select { .. });
    ops.iter().filter(select).count()
}

fn with_lists(prog: &TapeProgram) -> Vec<&FusedSpec> {
    prog.fused.iter().filter(|f| f.by_row.is_some()).collect()
}

fn same_bits(compiled: &ArrayCompiled) {
    let opts = AbOptions {
        params: &no_params(),
        seeds: 4,
        lo: -2.0,
        hi: 2.0,
        times: &[0.0],
        scratches: Scratches::Warm,
        row_major_and_split: true,
    };
    ab_harness(compiled, &opts);
}

/// The rows run their own lists, and every executor gives the oracle's bits
/// with the pass on and off, whether or not a row ends with a block.
#[test]
fn each_row_runs_the_case_it_takes() {
    for lanes in [2, 3, 7, 8, 40, 131, 300] {
        let mut compiled = compile(doc(lanes));
        let (prog, fired) = build(&compiled);
        let groups = with_lists(&prog);
        assert_eq!(fired as usize, groups.len());
        // Rows of two lanes read in one go cost less than one by one.
        if lanes == 2 || lanes >= 40 {
            assert_eq!(fired > 0, lanes > 2, "{lanes} lanes");
        }
        for fs in groups {
            let by_row = fs.by_row.as_ref().unwrap();
            let covered: u32 = by_row.stretches.iter().map(|s| s.len).sum();
            assert_eq!(covered as usize, fs.n_elems());
            assert!(by_row.lists.len() <= by_row.stretches.len());
            for l in &by_row.lists {
                assert!(l.micro.len() <= fs.micro.len());
                // The one case the state decides stays a select.
                assert!(selects(&l.micro) <= 1, "{:?}", l.micro);
            }
        }
        same_bits(&compiled);
        compiled.passes = PassSwitches::new().with("decided_select", false).unwrap();
        assert!(with_lists(&build(&compiled).0).is_empty());
        same_bits(&compiled);
    }
}

/// With `taken_branch` on too, whose spans belong to a group's own list, rows
/// still run theirs and every executor gives the oracle's bits. There is no sum
/// here, since a group that holds one is given no spans.
#[test]
fn rows_keep_their_lists_beside_spans_of_taken_branches() {
    for lanes in [7, 40, 131] {
        let mut compiled = compile(cases(lanes, lane("a")));
        compiled.passes = PassSwitches::new().with("taken_branch", true).unwrap();
        let (prog, _) = build(&compiled);
        let both = |fs: &&FusedSpec| !fs.skips.is_empty();
        if lanes >= 40 {
            assert!(with_lists(&prog).iter().any(both), "{lanes} lanes");
        }
        same_bits(&compiled);
    }
}

/// The loops compiled for any processor give the same bits as those for
/// AVX2: the test above, in a process that may not use them.
#[cfg(target_arch = "x86_64")]
#[test]
fn each_row_runs_its_case_without_avx2() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(
            [
                "--exact",
                concat!(module_path!(), "::each_row_runs_the_case_it_takes"),
            ]
            .map(|a| a.trim_start_matches("earthsci_ast::")),
        )
        .env("ESS_TAPE_SIMD_DISABLE", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}

#[test]
fn lists_are_keyed_by_decisions() {
    // Only row one reads the inner choice, but its decision differs on row two.
    let y = choose(is(1), choose(is(2), lane("a"), lane("b")), cell("c"));
    let compiled = compile(model(40, json!({}), vec![], y, lane("b")));
    let (prog, _) = forced::with(Some(true), || build(&compiled).0);
    assert!(with_lists(&prog).iter().any(|fs| {
        let rows = fs.by_row.as_ref().unwrap();
        rows.lists.len() == 3 && rows.lists[1] == rows.lists[2]
    }));
}

#[test]
fn oversized_groups_skip_schedule_expansion() {
    use super::decided::{BuildTime, decide_selects};

    let (mut prog, _) = build(&compile(doc(40)));
    let known = BuildTime::of(&prog);
    let fs = prog.fused.iter_mut().find(|f| f.by_row.is_some()).unwrap();
    fs.shape = [1025, 40].into_iter().collect();
    // Make expanded() fail on its initial reservation if the limit comes too late.
    fs.schedule.n_runs = usize::MAX;
    decide_selects(&mut prog, &known);
}

/// A condition on a parameter is not decided when the program is built, since
/// a run may set another value.
#[test]
fn a_parameter_is_not_known() {
    let chosen = op("==", vec![json!("e"), json!("row")]);
    let y = choose(chosen, lane("a"), cell("c"));
    let row = json!({"type": "parameter", "default": 2.0});
    let compiled = compile(model(40, json!({"row": row}), vec![], y, lane("b")));
    let (prog, asked) = forced::with(Some(true), || build(&compiled).0);
    assert_eq!((asked, with_lists(&prog).len()), (0, 0));
}

/// The fault a call latches at a state of ones, with lists wherever the pass
/// can give them. `decided` says whether it has something to decide.
fn fault(doc: Value, pass: bool, decided: bool) -> Option<String> {
    let mut compiled = compile(doc);
    compiled.passes = PassSwitches::new().with("decided_select", pass).unwrap();
    forced::with(Some(true), || {
        assert_eq!(build(&compiled).1 > 0, pass && decided);
        take_const_array_oob();
        let state = vec![1.0; compiled.state_variable_names().len()];
        let _ = compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
        take_const_array_oob()
    })
    .0
}

/// `tbl[e]`, out of range in the last row.
pub(super) fn short_table() -> (Value, Value, Value) {
    (
        json!({"type": "unknown", "shape": ["short"]}),
        json!({"lhs": "tbl", "rhs": {"op": "const", "args": [], "value": [1.0, 2.0, 3.0, 4.0, 5.0]}}),
        idx(json!("tbl"), &[json!("e")]),
    )
}

pub(super) fn with_short_set(mut doc: Value) -> Value {
    doc["index_sets"]["short"] = json!({"kind": "interval", "size": ROWS - 1});
    doc
}

/// A read only the side not taken makes never faults (esm-spec §4.3.3), with
/// the pass on or off; the same read on the side taken faults both times.
#[test]
fn a_side_not_taken_raises_no_fault() {
    let (var, table, read) = short_table();
    for (last, faults) in [(ROWS - 1, false), (ROWS, true)] {
        let inside = op("<=", vec![json!("e"), json!(last)]);
        let y = choose(inside, op("*", vec![read.clone(), cell("c")]), lane("a"));
        let doc = with_short_set(model(
            40,
            json!({"tbl": var}),
            vec![table.clone()],
            y,
            lane("b"),
        ));
        for pass in [true, false] {
            // A condition true in every row is `static_select`'s.
            let got = fault(doc.clone(), pass, !faults);
            assert_eq!(got.is_some(), faults, "pass {pass}, to {last}: {got:?}");
        }
    }
}

/// An observed is evaluated over its whole range, so its out-of-range read
/// faults although no consumer's case reads that element, pass on or off.
#[test]
fn an_observed_no_case_reads_still_faults() {
    let (var, table, read) = short_table();
    let whole = json!({"l": [1, 40], "e": [1, ROWS]});
    let obs = json!({"lhs": "obs", "rhs":
        faq(&["l", "e"], whole, op("*", vec![read, cell("c")]))});
    let inside = op("<", vec![json!("e"), json!(ROWS)]);
    let y = choose(inside, cell("obs"), lane("a"));
    let vars = json!({"tbl": var, "obs": {"type": "unknown", "shape": ["l", "e"]}});
    let doc = with_short_set(model(40, vars, vec![table, obs], y, lane("b")));
    for pass in [true, false] {
        let got = fault(doc.clone(), pass, true);
        let code = "E_TREEWALK_CONSTARRAY_OOB";
        assert!(got.as_ref().is_some_and(|m| m.contains(code)), "{got:?}");
    }
}

/// The instructions this thread runs in user mode, where the processor's
/// counters may be read.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn instructions() -> Option<impl FnMut() -> u64> {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    // `perf_event_attr`, first version: the type (hardware) and the size, the
    // event (instructions), then at byte 40 the flags `exclude_kernel` and
    // `exclude_hv`.
    let attr: [u64; 8] = [64 << 32, 1, 0, 0, 0, 1 << 5 | 1 << 6, 0, 0];
    let fd: i64;
    // SAFETY: `perf_event_open(&attr, this thread, any processor, no group,
    // no flags)` reads the 64 bytes of `attr` and writes no memory.
    unsafe {
        std::arch::asm!("syscall", inlateout("rax") 298_i64 => fd,
            in("rdi") attr.as_ptr(), in("rsi") 0, in("rdx") -1_i64, in("r10") -1_i64, in("r8") 0,
            out("rcx") _, out("r11") _, options(nostack));
    }
    if fd < 0 {
        return None;
    }
    // SAFETY: the call returned a descriptor that nothing else owns.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd as i32) };
    Some(move || {
        let mut n = [0; 8];
        file.read_exact(&mut n).expect("a counter");
        u64::from_ne_bytes(n)
    })
}

/// The share the pass chooses by, against instructions counted: with the pass a
/// call takes at most a tenth more than without lists, and from 8 lanes up at
/// most a tenth more than the cheaper form. At 4 lanes the share keeps the box
/// whole although its rows are somewhat cheaper here: on the groups of whole
/// documents a larger share makes more programs of few lanes dearer.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[ignore = "counts instructions: needs an optimized build and readable hardware counters \
            (cargo test --release --lib lists_are_taken_where_they_save -- --ignored --nocapture)"]
fn lists_are_taken_where_they_save() {
    if cfg!(debug_assertions) {
        panic!("needs an optimized build: --release");
    }
    let mut count = instructions().expect("the processor's instruction counter cannot be read");
    let mut dearer = Vec::new();
    println!("lanes, document: counted per call with lists/without; as chosen");
    for lanes in [2, 4, 8, 16, 32, 64, 128, 256, 320] {
        for (name, doc) in [("sum", doc(lanes)), ("cases", cases(lanes, lane("a")))] {
            let compiled = compile(doc);
            let n = compiled.state_variable_names().len();
            let state = vec![1.5; n];
            let params = compiled.debug_resolve_params(&HashMap::new());
            let mut run = |split: Option<bool>| {
                let (prog, asked) = forced::with(split, || build(&compiled).0);
                assert!(asked > 0, "a group has something to decide");
                let mut scratch = compiled.new_scratch();
                scratch.install_tape(Arc::new(prog));
                let (mut dy, mut stats) = (vec![0.0; n], Default::default());
                let mut least = u64::MAX;
                for _ in 0..20 {
                    let before = count();
                    compiled.debug_eval_rhs_into(
                        &state,
                        0.0,
                        &params,
                        &mut dy,
                        &mut scratch,
                        &mut stats,
                    );
                    least = least.min(count() - before);
                }
                least
            };
            let (split, whole) = (run(Some(true)), run(Some(false)));
            let chosen = run(None);
            println!("{lanes}, {name}: {split}/{whole}; {chosen}");
            let least = if lanes < 8 { whole } else { split.min(whole) };
            if chosen * 10 > least * 11 {
                dearer.push((lanes, name, chosen, split, whole));
            }
        }
    }
    assert!(dearer.is_empty(), "{dearer:?}");
}
