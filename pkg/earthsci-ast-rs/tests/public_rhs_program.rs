//! The public right-hand side (API_SPEC §5.8, CONFORMANCE_SPEC §5.51): a
//! program built once, shared across threads, evaluated with one workspace
//! per thread, reading its forcing from an epoch-stamped forcing set.
//!
//! * the static thread-safety contract;
//! * equivalence with the right-hand side the solve integrates (and,
//!   under `interpreter`, with the per-cell oracle);
//! * 16 threads x 1000 calls at seeded random inputs, bitwise equal to the
//!   serial results;
//! * history independence, the stale-forcing negative control, fault
//!   isolation across threads, and zero allocation on a warm call;
//! * the parameter vector, the state layout and the array-parameter opt-in.

#![cfg(not(target_arch = "wasm32"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use earthsci_ast::{
    AxisCut, Compiler, Decomposition, ForcingSet, LaneProgram, ProblemOptions, Rhs, RhsError,
    RhsProgram, RhsSelection, RhsWorkspace, RuntimeArrayParameters, SlotKind, TileBox, TileProgram,
    esm_problem, rhs_program,
};
use serde_json::json;

struct Counting;

thread_local! {
    /// Allocations made by this thread (tests run on several threads).
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

// ---------------------------------------------------------------------------
// The static contract (RFC test 1).
// ---------------------------------------------------------------------------

const _: () = {
    const fn shared<T: Send + Sync + Clone>() {}
    const fn sendable<T: Send>() {}
    shared::<RhsProgram>();
    shared::<TileProgram>();
    shared::<LaneProgram>();
    shared::<ForcingSet>();
    sendable::<RhsWorkspace>();
    sendable::<earthsci_ast::LaneInputs>();
};

/// Resolves only when `T` is not `Sync`: with a `Sync` `T` both impls apply
/// and the call below is ambiguous.
trait AmbiguousIfSync<A> {
    fn check() {}
}
impl<T: ?Sized> AmbiguousIfSync<()> for T {}
impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}
const _: fn() = || <RhsWorkspace as AmbiguousIfSync<_>>::check();

// ---------------------------------------------------------------------------
// Fixtures.
// ---------------------------------------------------------------------------

fn idx1(v: &str, e: serde_json::Value) -> serde_json::Value {
    json!({"op": "index", "args": [v, e]})
}

/// A 1-D stencil on `n` cells forced by a field `F[x]` and a scalar `s`, both
/// refreshed from outside the model (with defaults until data arrives).
fn forced_1d(n: i64) -> serde_json::Value {
    let i = || json!("i");
    let im1 = json!({"op": "-", "args": ["i", 1]});
    let ip1 = json!({"op": "+", "args": ["i", 1]});
    let refresh =
        json!({"kind": "schedule", "interval": 60.0, "handler": {"handler_id": "reload"}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "forced_1d", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                "kappa": {"type": "parameter", "units": "1", "default": 0.5},
                "decay": {"type": "parameter", "units": "1", "default": 0.1},
                "F": {"type": "parameter", "units": "1", "shape": ["x"], "default": 0.25,
                      "update": refresh},
                "s": {"type": "parameter", "units": "1", "shape": [], "default": 2.0,
                      "update": refresh}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "D", "args": [idx1("u", i())], "wrt": "t"}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "+", "args": [
                            {"op": "*", "args": ["kappa", {"op": "+", "args": [
                                idx1("u", im1), {"op": "*", "args": [-2, idx1("u", i())]}, idx1("u", ip1)]}]},
                            {"op": "*", "args": ["s", idx1("F", i())]},
                            {"op": "*", "args": [-1, "decay", idx1("u", i())]}
                        ]}}
            }]
        }}
    })
}

/// A 2-D field `u[x, y]` forced by `G[x, y]`, with a shift along `x`.
fn forced_2d(nx: i64, ny: i64) -> serde_json::Value {
    let ix = |v: &str, a: serde_json::Value, b: serde_json::Value| json!({"op": "index", "args": [v, a, b]});
    let refresh =
        json!({"kind": "schedule", "interval": 60.0, "handler": {"handler_id": "reload"}});
    let ranges = json!({"i": {"from": "x"}, "j": {"from": "y"}});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "forced_2d", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": nx}, "y": {"kind": "interval", "size": ny}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
                "k": {"type": "parameter", "units": "1", "default": 0.3},
                "G": {"type": "parameter", "units": "1", "shape": ["x", "y"], "default": 1.5,
                      "update": refresh}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges,
                        "expr": {"op": "D", "args": [ix("u", json!("i"), json!("j"))], "wrt": "t"}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges,
                        "expr": {"op": "+", "args": [
                            ix("G", json!("i"), json!("j")),
                            {"op": "*", "args": [-1, "k", ix("u", json!("i"), json!("j"))]},
                            ix("u", json!({"op": "-", "args": ["i", 1]}), json!("j"))
                        ]}}
            }]
        }}
    })
}

/// `D(u[i]) = w[i] * u[i] + index(w, k)`: a shaped parameter with a default
/// (array data), and a gather of it at a parameter-chosen index, which is a
/// fail-closed fault when `k` is outside `1..n`.
fn weighted(n: i64) -> serde_json::Value {
    let w: Vec<f64> = (1..=n).map(|i| 0.5 + 0.125 * i as f64).collect();
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "weighted", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": n}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                "w": {"type": "parameter", "units": "1", "shape": ["x"], "default": w},
                "k": {"type": "parameter", "units": "1", "default": 1.0}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "D", "args": [idx1("u", json!("i"))], "wrt": "t"}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "+", "args": [
                            {"op": "*", "args": [idx1("w", json!("i")), idx1("u", json!("i"))]},
                            idx1("w", json!("k"))
                        ]}}
            }]
        }}
    })
}

fn problem(doc: &serde_json::Value, compiler: Compiler, runtime: bool) -> earthsci_ast::EsmProblem {
    esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            runtime_array_parameters: runtime.into(),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("builds: {e}"))
}

fn program(doc: &serde_json::Value, compiler: Compiler) -> RhsProgram {
    rhs_program(&problem(doc, compiler, false)).expect("program")
}

#[test]
fn a_whole_faq_tendency_preserves_its_singleton_output_axis() {
    let doc = serde_json::from_str(include_str!(
        "../../../tests/fixtures/faq/32_faq_singleton_output.esm"
    ))
    .unwrap();
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&doc, compiler);
        let params = prog.parameter_vector(&HashMap::new()).unwrap();
        assert_eq!(
            eval(&prog, &[2.0, 3.0], &params, 0.0, &prog.default_forcing()),
            [4.0, 6.0],
            "{compiler}",
        );
    }
}

/// SplitMix64: a fixed-seed stream with no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[lo, hi)`.
    fn f(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The index of the slot named `name` (or ending `.name`).
fn slot(prog: &RhsProgram, name: &str) -> usize {
    prog.forcing_slots()
        .iter()
        .position(|s| s.name == name || s.name.ends_with(&format!(".{name}")))
        .unwrap_or_else(|| panic!("no forcing slot {name}: {:?}", prog.forcing_slots()))
}

fn eval(prog: &RhsProgram, u: &[f64], p: &[f64], t: f64, fs: &ForcingSet) -> Vec<f64> {
    let mut ws = prog.new_workspace();
    let mut du = vec![f64::NAN; prog.n_states()];
    prog.eval_into(u, &[], p, t, fs, &mut du, &mut ws)
        .expect("eval");
    du
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

// ---------------------------------------------------------------------------
// Equivalence (RFC test 2).
// ---------------------------------------------------------------------------

/// `eval_into` on the Problem's own forcing equals the right-hand side the
/// Problem's solve integrates (its taped scratch), bit for bit; under
/// `interpreter` it equals the per-cell oracle.
#[test]
fn eval_into_equals_the_solve_rhs() {
    for doc in [forced_1d(24), forced_2d(6, 5), weighted(9)] {
        for compiler in [Compiler::Native, Compiler::Interpreter] {
            let prob = problem(&doc, compiler, false);
            let prog = rhs_program(&prob).expect("program");
            assert_eq!(
                prog.n_states(),
                prob.debug_solve_rhs().expect("array backend").n_states()
            );
            let mut rng = Rng(7);
            let fs = prog.default_forcing();
            for _ in 0..5 {
                let u: Vec<f64> = (0..prog.n_states()).map(|_| rng.f(-1.0, 2.0)).collect();
                let t = rng.f(0.0, 10.0);
                let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
                let got = eval(&prog, &u, &p, t, &fs);
                let named: HashMap<String, f64> = prog
                    .parameters()
                    .iter()
                    .zip(&p)
                    .map(|(s, v)| (s.name.rsplit('.').next().unwrap().to_string(), *v))
                    .collect();
                // A fresh handle per draw: the tape under `native`, the
                // per-cell oracle under `interpreter`.
                let mut solve = prob.debug_solve_rhs().expect("array backend");
                solve.set_params(&named);
                let want = solve.eval(&u, t);
                assert_eq!(bits(&got), bits(&want), "{compiler}: {doc}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Concurrency (RFC test 3).
// ---------------------------------------------------------------------------

struct Call {
    u: Vec<f64>,
    p: Vec<f64>,
    t: f64,
    set: usize,
}

fn draws(prog: &RhsProgram, n: usize, seed: u64) -> Vec<Call> {
    let mut rng = Rng(seed);
    let base = prog.parameter_vector(&HashMap::new()).expect("defaults");
    (0..n)
        .map(|_| Call {
            u: (0..prog.n_states()).map(|_| rng.f(-1.0, 2.0)).collect(),
            p: base.iter().map(|&d| d * rng.f(0.5, 1.5)).collect(),
            t: rng.f(0.0, 100.0),
            set: (rng.next() % 3) as usize,
        })
        .collect()
}

/// Three forcing sets: the Problem's, and two that differ in one buffer.
fn three_sets(prog: &RhsProgram, name: &str) -> Vec<ForcingSet> {
    let fs = prog.default_forcing();
    let k = slot(prog, name);
    let n = prog.forcing_slots()[k].len();
    let a: Arc<[f64]> = (0..n).map(|i| 0.1 * i as f64 - 0.4).collect();
    let b: Arc<[f64]> = (0..n).map(|i| 1.0 / (1.0 + i as f64)).collect();
    vec![
        fs.clone(),
        fs.replace(k, a).expect("replace"),
        fs.replace(k, b).expect("replace"),
    ]
}

/// `threads` threads evaluate a shuffled deal of `calls`, each with its own
/// workspace, and every result equals the serial one bit for bit.
fn concurrent_matches_serial(
    prog: &RhsProgram,
    sets: &[ForcingSet],
    calls: &[Call],
    threads: usize,
) {
    let mut ws = prog.new_workspace();
    let serial: Vec<Vec<f64>> = calls
        .iter()
        .map(|c| {
            let mut du = vec![f64::NAN; prog.n_states()];
            prog.eval_into(&c.u, &[], &c.p, c.t, &sets[c.set], &mut du, &mut ws)
                .expect("serial eval");
            du
        })
        .collect();
    let mut order: Vec<usize> = (0..calls.len()).collect();
    let mut rng = Rng(0xC0FFEE);
    for i in (1..order.len()).rev() {
        order.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
    let deal: Vec<Vec<usize>> = (0..threads)
        .map(|w| order.iter().skip(w).step_by(threads).copied().collect())
        .collect();
    let results: Vec<Vec<(usize, Vec<f64>)>> = std::thread::scope(|s| {
        let handles: Vec<_> = deal
            .iter()
            .map(|mine| {
                let prog = prog.clone();
                s.spawn(move || {
                    let mut ws = prog.new_workspace();
                    mine.iter()
                        .map(|&k| {
                            let c = &calls[k];
                            let mut du = vec![f64::NAN; prog.n_states()];
                            prog.eval_into(&c.u, &[], &c.p, c.t, &sets[c.set], &mut du, &mut ws)
                                .expect("threaded eval");
                            (k, du)
                        })
                        .collect()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect()
    });
    let mut seen = 0;
    for (k, du) in results.into_iter().flatten() {
        assert_eq!(bits(&du), bits(&serial[k]), "call {k}");
        seen += 1;
    }
    assert_eq!(seen, calls.len());
}

#[test]
fn sixteen_threads_by_a_thousand_calls_equal_the_serial_results() {
    let prog = program(&forced_1d(48), Compiler::Native);
    let sets = three_sets(&prog, "F");
    let calls = draws(&prog, 16 * 1000, 11);
    concurrent_matches_serial(&prog, &sets, &calls, 16);
}

#[test]
fn threaded_two_d_and_interpreter_programs_equal_the_serial_results() {
    let prog = program(&forced_2d(8, 6), Compiler::Native);
    let sets = three_sets(&prog, "G");
    concurrent_matches_serial(&prog, &sets, &draws(&prog, 8 * 200, 12), 8);
    let prog = program(&forced_1d(12), Compiler::Interpreter);
    let sets = three_sets(&prog, "F");
    concurrent_matches_serial(&prog, &sets, &draws(&prog, 4 * 50, 13), 4);
}

/// A tile and a selected program share the whole program's forcing sets
/// and are as thread-safe.
#[test]
fn threaded_tiles_equal_the_serial_results() {
    let prog = program(&forced_1d(32), Compiler::Native);
    let sets = three_sets(&prog, "F");
    let op = prog.select(&RhsSelection::default()).expect("select");
    assert_eq!(op.forcing_slots(), prog.forcing_slots());
    let dec = Decomposition {
        axes: vec![AxisCut {
            index_set: "x".to_string(),
            period: None,
        }],
        faces: Vec::new(),
    };
    let tile = op
        .tile(
            &dec,
            &TileBox {
                owned: vec![("x".to_string(), 9..=16)],
                storage: vec![("x".to_string(), 8..=17)],
            },
        )
        .expect("tile");
    let calls = draws(&prog, 400, 21);
    let lay = tile.layout().clone();
    let run = |ws: &mut RhsWorkspace, c: &Call| {
        let mut du = vec![f64::NAN; lay.u_len];
        tile.eval_into(&c.u[7..17], &[], &c.p, c.t, &sets[c.set], &mut du, ws)
            .expect("tile eval");
        du
    };
    let mut ws = tile.new_workspace();
    let serial: Vec<Vec<f64>> = calls.iter().map(|c| run(&mut ws, c)).collect();
    // The tile's owned rows equal the whole program's.
    for (c, du) in calls.iter().zip(&serial) {
        let g = eval(&op, &c.u, &c.p, c.t, &sets[c.set]);
        assert_eq!(bits(&du[1..9]), bits(&g[8..16]));
    }
    std::thread::scope(|s| {
        for w in 0..4 {
            let (calls, serial, run, tile) = (&calls, &serial, &run, &tile);
            s.spawn(move || {
                let mut ws = tile.new_workspace();
                for (k, c) in calls.iter().enumerate().skip(w).step_by(4) {
                    assert_eq!(bits(&run(&mut ws, c)[1..9]), bits(&serial[k][1..9]));
                }
            });
        }
    });
}

// ---------------------------------------------------------------------------
// History independence (RFC test 4) and the stale-forcing control (test 5).
// ---------------------------------------------------------------------------

#[test]
fn a_used_workspace_gives_the_bits_of_a_fresh_one() {
    let prog = program(&forced_1d(20), Compiler::Native);
    let sets = three_sets(&prog, "F");
    let calls = draws(&prog, 60, 31);
    let mut ws = prog.new_workspace();
    for c in &calls {
        let mut du = vec![f64::NAN; prog.n_states()];
        prog.eval_into(&c.u, &[], &c.p, c.t, &sets[c.set], &mut du, &mut ws)
            .expect("eval");
        let fresh = eval(&prog, &c.u, &c.p, c.t, &sets[c.set]);
        assert_eq!(bits(&du), bits(&fresh));
    }
}

/// Change one forcing buffer and keep `p`: the result changes. The same
/// change through today's taped debug scratch (forcing loads in the CONST
/// section, re-run only on a new `p`) reproduces the stale result, which is
/// what shows the check can fail.
#[test]
fn a_new_forcing_set_is_never_served_stale() {
    let doc = forced_1d(16);
    let prob = problem(&doc, Compiler::Native, false);
    let prog = rhs_program(&prob).expect("program");
    let u: Vec<f64> = (0..16).map(|i| 1.0 + 0.1 * f64::from(i)).collect();
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let k = slot(&prog, "F");
    let fs = prog.default_forcing();
    let fresh: Arc<[f64]> = (0..16).map(|i| 3.0 + f64::from(i)).collect();
    let fs2 = fs.replace(k, Arc::clone(&fresh)).expect("replace");
    assert_ne!(fs.epoch(), fs2.epoch());

    let mut ws = prog.new_workspace();
    let mut before = vec![0.0; 16];
    let mut after = vec![0.0; 16];
    prog.eval_into(&u, &[], &p, 0.0, &fs, &mut before, &mut ws)
        .expect("eval");
    prog.eval_into(&u, &[], &p, 0.0, &fs2, &mut after, &mut ws)
        .expect("eval");
    assert_ne!(bits(&before), bits(&after), "the new buffer was not read");
    assert_eq!(bits(&after), bits(&eval(&prog, &u, &p, 0.0, &fs2)));

    // The control: refresh the solve's forcing buffer in place.
    let mut solve = prob.debug_solve_rhs().expect("array backend");
    solve.set_params(&HashMap::new());
    let mut d1 = vec![0.0; 16];
    let mut d2 = vec![0.0; 16];
    solve.eval_into(&u, 0.0, &mut d1);
    assert_eq!(bits(&d1), bits(&before));
    let handle = solve.model().forcing_handle();
    let key = handle
        .borrow()
        .keys()
        .find(|n| *n == "F" || n.ends_with(".F"))
        .cloned()
        .expect("F in the forcing buffer");
    handle.borrow_mut().insert(
        key,
        ndarray::ArrayD::from_shape_vec(ndarray::IxDyn(&[16]), fresh.to_vec()).unwrap(),
    );
    solve.eval_into(&u, 0.0, &mut d2);
    assert_eq!(
        bits(&d2),
        bits(&d1),
        "the solve's taped scratch served the stale forcing"
    );
}

// ---------------------------------------------------------------------------
// Faults (RFC test 6).
// ---------------------------------------------------------------------------

/// `k` outside `1..n` gathers `w` out of range: every such call returns the
/// fault (the same `p` again included), on its own thread, while a call on
/// another thread at an in-range `k` is unaffected.
#[test]
fn a_fault_is_returned_on_its_own_thread_only() {
    let prog = program(&weighted(6), Compiler::Native);
    let fs = prog.default_forcing();
    let k_at = prog
        .parameters()
        .iter()
        .position(|s| s.name.ends_with('k'))
        .expect("k");
    let mut good = prog.parameter_vector(&HashMap::new()).expect("defaults");
    good[k_at] = 3.0;
    let mut bad = good.clone();
    bad[k_at] = 9.0;
    let u = vec![1.5; 6];
    let want = eval(&prog, &u, &good, 0.0, &fs);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut ws = prog.new_workspace();
            let mut du = vec![0.0; 6];
            for _ in 0..200 {
                match prog.eval_into(&u, &[], &bad, 0.0, &fs, &mut du, &mut ws) {
                    Err(RhsError::Fault { code, .. }) => {
                        assert_eq!(code, "E_TREEWALK_CONSTARRAY_OOB")
                    }
                    other => panic!("expected the fault, got {other:?}"),
                }
            }
        });
        s.spawn(|| {
            let mut ws = prog.new_workspace();
            let mut du = vec![0.0; 6];
            for _ in 0..200 {
                prog.eval_into(&u, &[], &good, 0.0, &fs, &mut du, &mut ws)
                    .expect("an in-range call does not fault");
                assert_eq!(bits(&du), bits(&want));
            }
        });
    });
    // The faulted workspace recovers on an in-range call.
    let mut ws = prog.new_workspace();
    let mut du = vec![0.0; 6];
    assert!(
        prog.eval_into(&u, &[], &bad, 0.0, &fs, &mut du, &mut ws)
            .is_err()
    );
    prog.eval_into(&u, &[], &good, 0.0, &fs, &mut du, &mut ws)
        .expect("recovers");
    assert_eq!(bits(&du), bits(&want));
}

// ---------------------------------------------------------------------------
// Allocation (RFC test 7).
// ---------------------------------------------------------------------------

#[test]
fn a_warm_call_allocates_nothing() {
    for doc in [forced_1d(64), forced_2d(8, 8)] {
        let prog = program(&doc, Compiler::Native);
        let sets = three_sets(
            &prog,
            if doc["metadata"]["name"] == "forced_1d" {
                "F"
            } else {
                "G"
            },
        );
        let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
        let u = vec![1.25; prog.n_states()];
        let mut du = vec![0.0; prog.n_states()];
        let mut ws = prog.new_workspace();
        for fs in &sets {
            prog.eval_into(&u, &[], &p, 0.0, fs, &mut du, &mut ws)
                .expect("eval");
        }
        let before = allocs();
        for k in 0..30 {
            // Switching sets re-runs the SEGMENT section, still allocation-free.
            prog.eval_into(
                &u,
                &[],
                &p,
                f64::from(k),
                &sets[k as usize % 3],
                &mut du,
                &mut ws,
            )
            .expect("eval");
        }
        assert_eq!(allocs() - before, 0, "a warm call allocated");
    }
}

/// [`forced_1d`] with `a`, `b` and `c` added to its tendency. Calls give all
/// three, each through another call: `a` reads a parameter, `b` reads `a`, and
/// `c` reads the forcing value `s`. So the calls of `a` and `b` are in the
/// CONST section and that of `c` in the SEGMENT section.
fn called_while_priming(n: i64) -> serde_json::Value {
    let apply = |name: &str, x: serde_json::Value| json!({"op": "apply_operator", "args": [], "name": name, "bindings": {"x": x}});
    // Small values, as `b` looks up the sum of two of them.
    let table: Vec<i64> = (0..32).map(|k| k % 7 + 1).collect();
    let mut doc = forced_1d(n);
    let model = &mut doc["models"]["M"];
    model["operators"] = json!({
        "lookup": {"params": ["x"], "body":
            idx1_of(json!({"op": "const", "args": [], "value": table}), json!("x"))},
        "twice": {"params": ["x"], "body": {"op": "+", "args": [
            apply("lookup", json!("x")), apply("lookup", json!({"op": "+", "args": ["x", 1]}))]}}
    });
    model["variables"]["k"] = json!({"type": "parameter", "units": "1", "default": 3.0});
    model["variables"]["a"] = json!({"type": "unknown", "units": "1"});
    model["variables"]["b"] = json!({"type": "unknown", "units": "1"});
    model["variables"]["c"] = json!({"type": "unknown", "units": "1"});
    let equations = model["equations"].as_array_mut().unwrap();
    let rhs = equations[0]["rhs"]["expr"]["args"].as_array_mut().unwrap();
    rhs.extend([json!("a"), json!("b"), json!("c")]);
    equations.push(json!({"lhs": "a", "rhs": apply("twice", json!("k"))}));
    equations.push(json!({"lhs": "b", "rhs": apply("twice", json!("a"))}));
    equations.push(json!({"lhs": "c", "rhs": apply("twice", json!("s"))}));
    doc
}

fn idx1_of(source: serde_json::Value, e: serde_json::Value) -> serde_json::Value {
    json!({"op": "index", "args": [source, e]})
}

/// No step after the first allocates. A step here is eight runs, between which
/// the parameters, the forcing or both change. Other parameters run the CONST
/// section again and another forcing set the SEGMENT section, each with the
/// calls in it, and every result has the bits of a fresh workspace. (Within
/// the first step, the second run decodes the program's instructions into a
/// stream, and the first change of each kind chooses what to run again.)
#[test]
fn no_step_after_the_first_allocates() {
    let prog = program(&called_while_priming(16), Compiler::Native);
    let k = (prog.parameters().iter())
        .position(|s| s.name.ends_with(".k") || s.name == "k")
        .expect("k");
    let base = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let ps: Vec<Vec<f64>> = (1..=3)
        .map(|v| {
            let mut p = base.clone();
            p[k] = f64::from(v);
            p
        })
        .collect();
    let s = slot(&prog, "s");
    let sets: Vec<ForcingSet> = (4..=6)
        .map(|v| {
            let buf: Arc<[f64]> = Arc::from([f64::from(v)]);
            prog.default_forcing().replace(s, buf).expect("replace")
        })
        .collect();
    let u = vec![1.25; prog.n_states()];
    let runs = [
        (0, 0),
        (1, 0),
        (1, 1),
        (2, 2),
        (2, 0),
        (0, 1),
        (1, 2),
        (1, 0),
    ];
    let want: Vec<Vec<f64>> = runs
        .iter()
        .map(|&(p, f)| eval(&prog, &u, &ps[p], 0.0, &sets[f]))
        .collect();
    assert_ne!(bits(&want[0]), bits(&want[1]), "`k` is read");
    assert_ne!(bits(&want[1]), bits(&want[2]), "`s` is read");
    let mut du = vec![0.0; prog.n_states()];
    let mut ws = prog.new_workspace();
    for step in 0..4 {
        let before = allocs();
        for (&(p, f), want) in runs.iter().zip(&want) {
            prog.eval_into(&u, &[], &ps[p], 0.0, &sets[f], &mut du, &mut ws)
                .expect("eval");
            assert!(du.iter().zip(want).all(|(a, b)| a.to_bits() == b.to_bits()));
        }
        let n = allocs() - before;
        assert!(step == 0 || n == 0, "step {step} made {n} allocations");
    }
}

/// As [`no_step_after_the_first_allocates`], for a program whose changed
/// inputs vary more than the last few choices of what to run again can hold:
/// every set of five parameters changes in turn.
#[test]
fn choosing_what_to_run_again_allocates_nothing() {
    let mut doc = called_while_priming(16);
    let model = &mut doc["models"]["M"];
    for j in 0..4 {
        let (k, d) = (format!("k{j}"), format!("d{j}"));
        model["variables"][&k] = json!({"type": "parameter", "units": "1", "default": 3.0});
        model["variables"][&d] = json!({"type": "unknown", "units": "1"});
        let call =
            json!({"op": "apply_operator", "args": [], "name": "twice", "bindings": {"x": k}});
        let equations = model["equations"].as_array_mut().unwrap();
        equations.push(json!({"lhs": d, "rhs": call}));
        let rhs = equations[0]["rhs"]["expr"]["args"].as_array_mut().unwrap();
        rhs.push(json!(d));
    }
    let prog = program(&doc, Compiler::Native);
    let at: Vec<usize> = (prog.parameters().iter().enumerate())
        .filter(|(_, s)| {
            s.name.rsplit('.').next().unwrap().starts_with('k') && !s.name.ends_with("kappa")
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(at.len(), 5);
    let fs = prog.default_forcing();
    let u = vec![1.25; prog.n_states()];
    let mut p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let mut du = vec![0.0; prog.n_states()];
    let mut ws = prog.new_workspace();
    for step in 0..4 {
        let mut made = 0;
        for set in 1..32_u32 {
            for (j, &i) in at.iter().enumerate() {
                if set >> j & 1 == 1 {
                    // Each parameter goes between 2 and 3.
                    p[i] = 5.0 - p[i];
                }
            }
            let before = allocs();
            prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
                .expect("eval");
            made += allocs() - before;
            assert_eq!(bits(&du), bits(&eval(&prog, &u, &p, 0.0, &fs)));
        }
        assert!(
            step == 0 || made == 0,
            "step {step} made {made} allocations"
        );
    }
}

/// A read outside a constant table in cells a condition leaves out: no fault,
/// and the search that finds so allocates nothing.
#[test]
fn a_search_for_an_out_of_range_read_allocates_nothing() {
    let mut doc = forced_1d(16);
    let rhs = doc["models"]["M"]["equations"][0]["rhs"]["expr"]["args"]
        .as_array_mut()
        .unwrap();
    let table = json!({"op": "const", "args": [], "value": (0..20).collect::<Vec<_>>()});
    rhs.push(json!({"op": "ifelse", "args": [
        {"op": "<", "args": [idx1("u", json!("i")), 100.0]}, 0.5,
        idx1_of(table, json!({"op": "+", "args": ["i", 8]}))]}));
    let prog = program(&doc, Compiler::Native);
    let fs = prog.default_forcing();
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let mut u = vec![1.25; prog.n_states()];
    let mut du = vec![0.0; prog.n_states()];
    let mut ws = prog.new_workspace();
    for step in 0..4 {
        let before = allocs();
        for k in 0..4 {
            prog.eval_into(&u, &[], &p, f64::from(k), &fs, &mut du, &mut ws)
                .expect("no cell reads the table");
        }
        let n = allocs() - before;
        assert!(step == 0 || n == 0, "step {step} made {n} allocations");
    }
    u[15] = 200.0;
    prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
        .expect_err("the last cell reads position 24 of 20");
}

/// Reads over five axes and more: a smaller array spread over the box, a slice
/// of the state itself, and neighbours along the two innermost axes, which
/// leave the box at its end; and a sum over the axes on both sides of two
/// others. With up to eight axes no call after the first two allocates. With
/// nine a call may, and the values are still the interpreter's.
#[test]
fn a_read_over_many_axes_allocates_nothing() {
    for n_axes in [5, 6, 8, 9] {
        let axes = &["x", "y", "z", "a", "b", "c", "d", "e", "f"][9 - n_axes..];
        let sizes = &[2, 2, 2, 2, 3, 2, 3, 5, 4][9 - n_axes..];
        let ranges: serde_json::Map<String, serde_json::Value> = (axes.iter().zip(sizes))
            .map(|(a, n)| (a.to_string(), json!([1, n])))
            .collect();
        let read = |name: &str, at: &[serde_json::Value]| {
            let args: Vec<_> = std::iter::once(json!(name)).chain(at.to_vec()).collect();
            json!({"op": "index", "args": args})
        };
        let here: Vec<serde_json::Value> = axes.iter().map(|a| json!(a)).collect();
        let moved = |k: usize, to: serde_json::Value| {
            let mut at = here.clone();
            at[k] = to;
            read("u", &at)
        };
        let next = |a: &str| json!({"op": "+", "args": [a, 1]});
        // The last f would read past the table, so search the whole box
        // for a cell whose guard admits the read.
        let table = json!({"op": "const", "args": [], "value": [1, 2, 3]});
        let terms = json!([
            {"op": "ifelse", "args": [
                {"op": "<", "args": [read("u", &here), 100.0]}, 0.5,
                idx1_of(table, json!("f"))]},
            {"op": "*", "args": [read("v", &[json!("b"), json!("e")]), read("u", &here)]},
            {"op": "*", "args": [read("v", &[json!("d"), json!("e")]), 0.5]},
            moved(n_axes - 1, next("f")),
            moved(n_axes - 2, next("e")),
            moved(n_axes - 1, json!(2))
        ]);
        // Over every axis but `d` and `e`, which lie between the folded ones.
        let folded: serde_json::Map<String, serde_json::Value> = (ranges.iter())
            .filter(|(a, _)| !["d", "e"].contains(&a.as_str()))
            .map(|(a, r)| (a.clone(), r.clone()))
            .collect();
        // A native sum is over a box of at most eight axes.
        let total = if n_axes > 8 {
            json!(1)
        } else {
            json!({"op": "faq", "args": [], "output_idx": [], "ranges": folded,
                "expr": read("u", &here)})
        };
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "many_axes"},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "units": "1", "default": 1.0, "shape": axes},
                    "v": {"type": "unknown", "units": "1", "default": 1.0, "shape": ["d", "e"]}
                },
                "equations": [
                    {"lhs": {"op": "faq", "args": [], "output_idx": axes, "ranges": ranges,
                        "expr": {"op": "D", "args": [read("u", &here)], "wrt": "t"}},
                     "rhs": {"op": "faq", "args": [], "output_idx": axes, "ranges": ranges,
                        "expr": {"op": "+", "args": terms}}},
                    {"lhs": {"op": "faq", "args": [], "output_idx": ["d", "e"],
                        "ranges": {"d": [1, 3], "e": [1, 5]},
                        "expr": {"op": "D", "args": [read("v", &[json!("d"), json!("e")])],
                            "wrt": "t"}},
                     "rhs": {"op": "faq", "args": [], "output_idx": ["d", "e"],
                        "ranges": {"d": [1, 3], "e": [1, 5]},
                        "expr": total}}
                ]
            }}
        });
        let prog = program(&doc, Compiler::Native);
        let fs = prog.default_forcing();
        let u: Vec<f64> = (0..prog.n_states())
            .map(|k| 1.0 + 0.01 * k as f64)
            .collect();
        let want = eval(&prog, &u, &[], 0.0, &fs);
        let oracle = program(&doc, Compiler::Interpreter);
        let plain = eval(&oracle, &u, &[], 0.0, &oracle.default_forcing());
        for (k, (x, y)) in want.iter().zip(&plain).enumerate() {
            assert!(
                (x - y).abs() <= 1e-12 * y.abs(),
                "{n_axes} axes, state {k}: {x} against {y}"
            );
        }
        let mut du = vec![0.0; prog.n_states()];
        let mut ws = prog.new_workspace();
        for call in 0..6 {
            let before = allocs();
            prog.eval_into(&u, &[], &[], 0.0, &fs, &mut du, &mut ws)
                .expect("eval");
            let n = allocs() - before;
            assert_eq!(bits(&du), bits(&want));
            assert!(
                call < 2 || n == 0 || n_axes > 8,
                "{n_axes} axes: call {call} made {n} allocations"
            );
        }
    }
}

/// Several slots filled at once: the set a chain of `replace` makes.
#[test]
fn replace_slots_equals_a_chain_of_replace() {
    let prog = program(&forced_1d(4), Compiler::Native);
    let (f, s) = (slot(&prog, "F"), slot(&prog, "s"));
    let base = prog.default_forcing();
    let (a, b): (Arc<[f64]>, Arc<[f64]>) = (Arc::from([1.0, 2.0, 3.0, 4.0]), Arc::from([5.0]));
    let one = base
        .replace_slots([(f, a.clone()), (s, b.clone())])
        .unwrap();
    let chain = base.replace(f, a.clone()).unwrap().replace(s, b).unwrap();
    for k in 0..prog.forcing_slots().len() {
        assert_eq!(bits(one.buffer(k)), bits(chain.buffer(k)));
    }
    assert_ne!(one.epoch(), base.epoch());
    assert!(
        base.replace_slots([(f, a), (99, Arc::from([0.0]))])
            .is_err()
    );
}

/// A threaded workspace (API_SPEC §5.8, "No internal threads", the
/// exception) is as allocation-free on the calling thread once warm.
#[test]
fn a_warm_threaded_call_allocates_nothing() {
    let prog = program(&forced_2d(256, 128), Compiler::Native);
    let sets = three_sets(&prog, "G");
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let u = vec![1.25; prog.n_states()];
    let mut du = vec![0.0; prog.n_states()];
    let mut want = vec![0.0; prog.n_states()];
    let mut serial = prog.new_workspace();
    let mut ws = prog.new_workspace_threaded(std::num::NonZeroUsize::new(4).unwrap());
    let rayon = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    for fs in &sets {
        prog.eval_into(&u, &[], &p, 0.0, fs, &mut du, &mut ws)
            .expect("eval");
    }
    rayon.install(|| {
        prog.eval_into(&u, &[], &p, 0.0, &sets[2], &mut du, &mut ws)
            .expect("eval in a narrower Rayon pool");
    });
    let before = allocs();
    for k in 0..30u32 {
        prog.eval_into(
            &u,
            &[],
            &p,
            f64::from(k),
            &sets[k as usize % 3],
            &mut du,
            &mut ws,
        )
        .expect("eval");
    }
    assert_eq!(allocs() - before, 0, "a warm threaded call allocated");
    for k in 0..3u32 {
        let fs = &sets[k as usize];
        prog.eval_into(&u, &[], &p, f64::from(k), fs, &mut want, &mut serial)
            .expect("eval");
        prog.eval_into(&u, &[], &p, f64::from(k), fs, &mut du, &mut ws)
            .expect("eval");
        assert_eq!(bits(&du), bits(&want), "threaded call {k}");
    }
}

// ---------------------------------------------------------------------------
// The surface: parameters, layout, workspace and forcing-set checks.
// ---------------------------------------------------------------------------

#[test]
fn the_parameter_vector_is_strict_and_positional() {
    let prog = program(&forced_1d(8), Compiler::Native);
    let names: Vec<&str> = prog.parameters().iter().map(|s| s.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "sorted flattened names");
    let p = prog
        .parameter_vector(&HashMap::from([("kappa".to_string(), 4.0)]))
        .expect("an override by bare name");
    let at = names.iter().position(|n| n.ends_with("kappa")).unwrap();
    assert_eq!(p[at], 4.0);
    assert!(
        prog.parameter_vector(&HashMap::from([("nope".to_string(), 1.0)]))
            .is_err(),
        "an unknown key is refused"
    );
    assert_eq!(prog.state_layout().len(), 1);
    assert_eq!(prog.state_layout()[0].shape, vec![8]);
    assert_eq!(prog.state_layout()[0].flat_offset, 0);
    assert_eq!(prog.n_states(), prog.layout().u_len);
}

#[test]
fn foreign_workspaces_and_sets_are_refused() {
    let a = program(&forced_1d(8), Compiler::Native);
    let b = program(&forced_2d(4, 2), Compiler::Native);
    let fa = a.default_forcing();
    let fb = b.default_forcing();
    let p = a.parameter_vector(&HashMap::new()).expect("defaults");
    let u = vec![1.0; 8];
    let mut du = vec![0.0; 8];
    let mut wb = b.new_workspace();
    assert!(matches!(
        a.eval_into(&u, &[], &p, 0.0, &fa, &mut du, &mut wb),
        Err(RhsError::ForeignProgram { what: "workspace" })
    ));
    let mut wa = a.new_workspace();
    assert!(matches!(
        a.eval_into(&u, &[], &p, 0.0, &fb, &mut du, &mut wa),
        Err(RhsError::ForcingSignature { .. })
    ));
    assert!(matches!(
        a.eval_into(&u[..7], &[], &p, 0.0, &fa, &mut du, &mut wa),
        Err(RhsError::Shape {
            what: "u",
            expected: 8,
            got: 7
        })
    ));
    assert!(matches!(
        ForcingSet::new(&a, vec![]),
        Err(RhsError::Shape { .. })
    ));
    // A program moved, or cloned, after its workspace was made still owns it.
    let moved = Box::new(a);
    moved
        .eval_into(&u, &[], &p, 0.0, &fa, &mut du, &mut wa)
        .expect("moved program");
    let clone = (*moved).clone();
    clone
        .eval_into(&u, &[], &p, 0.0, &fa, &mut du, &mut wa)
        .expect("cloned program");
}

/// The result does not depend on the calling thread's ambient precision.
#[test]
fn the_program_arms_its_own_precision() {
    let prog = program(&forced_1d(8), Compiler::Native);
    let fs = prog.default_forcing();
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let u: Vec<f64> = (0..8).map(|i| 1.0 / (3.0 + f64::from(i))).collect();
    let want = eval(&prog, &u, &p, 0.0, &fs);
    let got = {
        let _f32 = earthsci_ast::precision::enter(earthsci_ast::precision::Precision::Float32);
        eval(&prog, &u, &p, 0.0, &fs)
    };
    assert_eq!(bits(&got), bits(&want));
}

/// `runtime_array_parameters`: the shaped parameter `w` is an
/// `ArrayParameter` slot seeded with its default, the program gives the
/// baked program's bits on it, and a new buffer is read.
#[test]
fn array_parameters_are_run_time_slots_on_request() {
    let doc = weighted(5);
    let baked = rhs_program(&problem(&doc, Compiler::Native, false)).expect("baked");
    assert!(baked.forcing_slots().is_empty());
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = rhs_program(&problem(&doc, compiler, true)).expect("runtime");
        let k = slot(&prog, "w");
        assert_eq!(prog.forcing_slots()[k].kind, SlotKind::ArrayParameter);
        assert_eq!(prog.forcing_slots()[k].shape, vec![5]);
        let fs = prog.default_forcing();
        let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
        assert_eq!(p.len(), baked.parameters().len());
        let u: Vec<f64> = (0..5).map(|i| 1.0 + f64::from(i)).collect();
        let pb = baked.parameter_vector(&HashMap::new()).expect("defaults");
        let fb = baked.default_forcing();
        assert_eq!(
            bits(&eval(&prog, &u, &p, 0.0, &fs)),
            bits(&eval(&baked, &u, &pb, 0.0, &fb)),
            "{compiler}"
        );
        let w: Arc<[f64]> = vec![2.0, 3.0, 5.0, 7.0, 11.0].into();
        let fs2 = fs.replace(k, Arc::clone(&w)).expect("replace");
        let du = eval(&prog, &u, &p, 0.0, &fs2);
        // k = 1: du[i] = w[i] u[i] + w[1].
        for i in 0..5 {
            assert_eq!(du[i], w[i] * u[i] + w[0], "{compiler} cell {i}");
        }
    }
}

/// `weighted(n)` with a second shaped parameter `v`: `D(u[i]) = w[i] u[i] +
/// w[k] + v[i]`.
fn weighted_two(n: i64) -> serde_json::Value {
    let mut doc = weighted(n);
    let v: Vec<f64> = (1..=n).map(|i| 0.25 - 0.0625 * i as f64).collect();
    doc["models"]["M"]["variables"]["v"] =
        json!({"type": "parameter", "units": "1", "shape": ["x"], "default": v});
    let rhs = &mut doc["models"]["M"]["equations"][0]["rhs"]["expr"];
    let old = rhs.clone();
    *rhs = json!({"op": "+", "args": [old, idx1("v", json!("i"))]});
    doc
}

/// `runtime_array_parameters` given names: those array parameters are
/// `ArrayParameter` slots and every other one is baked as with the option
/// off; at its default forcing the program gives the baked program's bits,
/// and a name that is not a shaped parameter with a value is refused by name.
#[test]
fn named_array_parameters_are_the_only_run_time_slots() {
    let doc = weighted_two(5);
    let build = |compiler: Compiler, rap: RuntimeArrayParameters| {
        esm_problem(
            &doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                runtime_array_parameters: rap,
                ..Default::default()
            },
        )
    };
    let u: Vec<f64> = (0..5).map(|i| 1.0 + f64::from(i)).collect();
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let baked = rhs_program(&build(compiler, RuntimeArrayParameters::None).unwrap()).unwrap();
        assert!(baked.forcing_slots().is_empty());
        let pb = baked.parameter_vector(&HashMap::new()).unwrap();
        let off = eval(&baked, &u, &pb, 0.0, &baked.default_forcing());
        let prog =
            rhs_program(&build(compiler, RuntimeArrayParameters::named(["M.w"])).expect("builds"))
                .unwrap();
        let names: Vec<_> = prog
            .forcing_slots()
            .iter()
            .map(|s| s.name.clone())
            .collect();
        assert_eq!(names.len(), 1, "{compiler}: only w is a slot: {names:?}");
        let k = slot(&prog, "w");
        assert_eq!(prog.forcing_slots()[k].kind, SlotKind::ArrayParameter);
        let p = prog.parameter_vector(&HashMap::new()).unwrap();
        let fs = prog.default_forcing();
        assert_eq!(
            bits(&eval(&prog, &u, &p, 0.0, &fs)),
            bits(&off),
            "{compiler}"
        );
        // A new buffer is read; `v` stays as baked.
        let w: Arc<[f64]> = vec![2.0, 3.0, 5.0, 7.0, 11.0].into();
        let du = eval(&prog, &u, &p, 0.0, &fs.replace(k, Arc::clone(&w)).unwrap());
        let v: Vec<f64> = (1..=5).map(|i| 0.25 - 0.0625 * f64::from(i)).collect();
        for i in 0..5 {
            assert_eq!(du[i], w[i] * u[i] + w[0] + v[i], "{compiler} cell {i}");
        }
        // Every name is checked: a scalar parameter and an unknown name. A
        // one-model document's errors show its names model-locally.
        for bad in ["M.k", "M.nope"] {
            let err = build(compiler, RuntimeArrayParameters::named(["M.w", bad]))
                .expect_err("refused")
                .to_string();
            let local = bad.trim_start_matches("M.");
            assert!(err.contains(&format!("'{local}'")), "{compiler}: {err}");
        }
    }
}

#[test]
fn static_problems_refuse_named_array_parameters() {
    let dynamic = weighted(5);
    let mut observed = dynamic.clone();
    let eq = &mut observed["models"]["M"]["equations"][0];
    eq["lhs"]["expr"] = idx1("u", json!("i"));
    eq["rhs"]["expr"] = idx1("w", json!("i"));

    for (doc, rhs) in [(&observed, Rhs::Auto), (&dynamic, Rhs::Never)] {
        let build = |runtime_array_parameters| {
            esm_problem(
                doc,
                (0.0, 1.0),
                ProblemOptions {
                    rhs,
                    runtime_array_parameters,
                    ..Default::default()
                },
            )
        };
        build(RuntimeArrayParameters::Named(Default::default())).expect("empty selection");
        for name in ["M.missing", "M.w"] {
            let err = build(RuntimeArrayParameters::named([name]))
                .expect_err("static problems cannot expose slots")
                .to_string();
            assert!(err.contains(&format!("'{name}'")), "{rhs:?}: {err}");
            assert!(err.contains("static problem"), "{rhs:?}: {err}");
        }
    }
}

#[test]
fn named_array_parameters_refuse_handler_updates() {
    let err = esm_problem(
        &forced_1d(5),
        (0.0, 1.0),
        ProblemOptions {
            runtime_array_parameters: RuntimeArrayParameters::named(["M.F"]),
            ..Default::default()
        },
    )
    .expect_err("handler-fed parameter is already a forcing slot")
    .to_string();
    assert!(err.contains("runtime_array_parameters names 'F'"), "{err}");
}

/// `weighted(n)` with `w` given no value by the document.
fn weighted_without_w(n: i64) -> serde_json::Value {
    let mut doc = weighted(n);
    doc["models"]["M"]["variables"]["w"]
        .as_object_mut()
        .unwrap()
        .remove("default");
    doc
}

/// A shaped parameter whose array the caller supplies (`const_arrays`) is,
/// under `runtime_array_parameters`, an `ArrayParameter` slot whose default
/// buffer is the caller's array, and swapping it changes the result with no
/// rebuild. Off, the caller's array is baked in as before.
#[test]
fn caller_arrays_are_run_time_slots_on_request() {
    let caller = [1.5, 2.5, 4.0, 0.25, 3.0];
    let make = |doc: &serde_json::Value, compiler: Compiler, runtime: bool| {
        let arr = ndarray::ArrayD::from_shape_vec(ndarray::IxDyn(&[5]), caller.to_vec()).unwrap();
        esm_problem(
            doc,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(compiler),
                runtime_array_parameters: runtime.into(),
                const_arrays: HashMap::from([("M.w".to_string(), arr)]),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("builds: {e}"))
    };
    let u: Vec<f64> = (0..5).map(|i| 1.0 + f64::from(i)).collect();
    // k = 1: du[i] = w[i] u[i] + w[1].
    let expect = |w: &[f64]| -> Vec<f64> { (0..5).map(|i| w[i] * u[i] + w[0]).collect() };
    for doc in [weighted(5), weighted_without_w(5)] {
        for compiler in [Compiler::Native, Compiler::Interpreter] {
            let baked = rhs_program(&make(&doc, compiler, false)).expect("baked");
            assert!(baked.forcing_slots().is_empty(), "{compiler}");
            let pb = baked.parameter_vector(&HashMap::new()).expect("defaults");
            let off = eval(&baked, &u, &pb, 0.0, &baked.default_forcing());
            assert_eq!(bits(&off), bits(&expect(&caller)), "{compiler} off");

            let prog = rhs_program(&make(&doc, compiler, true)).expect("runtime");
            let k = slot(&prog, "w");
            assert_eq!(prog.forcing_slots()[k].kind, SlotKind::ArrayParameter);
            let fs = prog.default_forcing();
            assert_eq!(
                fs.buffer(k),
                &caller[..],
                "{compiler}: seeded by the caller"
            );
            let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
            let mut ws = prog.new_workspace();
            let mut du = vec![f64::NAN; 5];
            prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
                .expect("eval");
            assert_eq!(bits(&du), bits(&off), "{compiler}: on equals off");
            let w: Arc<[f64]> = vec![2.0, 3.0, 5.0, 7.0, 11.0].into();
            let fs2 = fs.replace(k, Arc::clone(&w)).expect("replace");
            prog.eval_into(&u, &[], &p, 0.0, &fs2, &mut du, &mut ws)
                .expect("eval");
            assert_eq!(bits(&du), bits(&expect(&w)), "{compiler}: swapped");
        }
    }
}

/// Each argument that does not belong to the program says what is wrong.
#[test]
fn mismatches_name_what_is_wrong() {
    let a = program(&forced_1d(8), Compiler::Native);
    let b = program(&forced_2d(4, 2), Compiler::Native);
    let fa = a.default_forcing();
    let n = fa.slots().len();
    let buf: Arc<[f64]> = vec![0.0; 1].into();
    assert_eq!(
        fa.replace(n, buf).unwrap_err(),
        RhsError::SlotIndex { slot: n, slots: n }
    );
    let p = a.parameter_vector(&HashMap::new()).expect("defaults");
    let u = vec![1.0; 8];
    let mut du = vec![0.0; 8];
    let mut wa = a.new_workspace();
    match a.eval_into(&u, &[], &p, 0.0, &b.default_forcing(), &mut du, &mut wa) {
        Err(e @ RhsError::ForcingSignature { .. }) => {
            let msg = e.to_string();
            assert!(
                msg.contains("slot 0 is `M.G`") && msg.contains("`M.F`"),
                "{msg}"
            )
        }
        other => panic!("expected a forcing-signature error, got {other:?}"),
    }
    let mut wb = b.new_workspace();
    assert_eq!(
        a.eval_into(&u, &[], &p, 0.0, &fa, &mut du, &mut wb)
            .unwrap_err(),
        RhsError::ForeignProgram { what: "workspace" }
    );
}

/// A gather that fails leaves the inputs ungathered: evaluating them is an
/// error, not a result built from the half-written buffers and the previous
/// gather's forcing.
#[test]
fn a_failed_gather_cannot_be_evaluated() {
    // `D(u[i]) = w[i + k] u[i]`: each lane gathers `w` at its cell shifted
    // by `k`, a fault when the shift leaves `1..n`.
    let mut doc = weighted(6);
    doc["models"]["M"]["variables"]["k"]["default"] = json!(0.0);
    doc["models"]["M"]["equations"][0]["rhs"]["expr"] = json!({"op": "*", "args": [
        idx1("w", json!({"op": "+", "args": ["i", "k"]})), idx1("u", json!("i"))]});
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            earthsci_ast::LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            4,
        )
        .expect("lanes");
    let names: Vec<&str> = prog.parameters().iter().map(|s| s.name.as_str()).collect();
    let at_k = names.iter().position(|n| n.ends_with(".k")).unwrap();
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let fs = prog.default_forcing();
    let cells: Vec<i32> = vec![2, 5, 1, 1];
    let lay = lanes.layout().clone();
    let u = vec![1.0; lay.u_len];
    let mut du = vec![f64::NAN; lay.u_len];
    let mut ws = lanes.new_workspace();
    let mut inputs = lanes.lane_inputs();
    assert_eq!(
        lanes
            .eval_gathered_into(&u, &[], &inputs, &p, 0.0, &cells, 2, &mut du, &mut ws)
            .unwrap_err(),
        RhsError::NotGathered
    );
    lanes
        .gather_lane_inputs(&mut inputs, &p, 0.0, &fs, &cells, 2)
        .expect("gather");
    lanes
        .eval_gathered_into(&u, &[], &inputs, &p, 0.0, &cells, 2, &mut du, &mut ws)
        .expect("eval");
    // A cell outside its index set fails the gather after the buffers began
    // to fill.
    let bad: Vec<i32> = vec![2, 99, 1, 1];
    assert!(
        lanes
            .gather_lane_inputs(&mut inputs, &p, 0.0, &fs, &bad, 2)
            .is_err()
    );
    assert_eq!(
        lanes
            .eval_gathered_into(&u, &[], &inputs, &p, 0.0, &cells, 2, &mut du, &mut ws)
            .unwrap_err(),
        RhsError::NotGathered
    );
    // So does a fault inside the gather (`w[i + k]` out of range).
    lanes
        .gather_lane_inputs(&mut inputs, &p, 0.0, &fs, &cells, 2)
        .expect("gather");
    let mut q = p.clone();
    q[at_k] = 40.0;
    match lanes.gather_lane_inputs(&mut inputs, &q, 0.0, &fs, &cells, 2) {
        Err(RhsError::Fault { .. }) => {}
        other => panic!("expected a fault, got {other:?}"),
    }
    assert_eq!(
        lanes
            .eval_gathered_into(&u, &[], &inputs, &q, 0.0, &cells, 2, &mut du, &mut ws)
            .unwrap_err(),
        RhsError::NotGathered
    );
    // A wrong-length `p` is refused before the gather starts.
    assert!(matches!(
        lanes.gather_lane_inputs(&mut inputs, &p[1..], 0.0, &fs, &cells, 2),
        Err(RhsError::Shape { what: "p", .. })
    ));
}

// ---------------------------------------------------------------------------
// The state a native program reads (EarthSciAST #1038).
// ---------------------------------------------------------------------------

/// `D(u) = k v`, `D(v) = k`, `D(w) = -k`, all on an `nx` x `ny` grid: a
/// program that carries three state variables and reads one of them.
fn reads_one_of_three(nx: i64, ny: i64) -> serde_json::Value {
    let ix = |v: &str| json!({"op": "index", "args": [v, "i", "j"]});
    let ranges = json!({"i": {"from": "x"}, "j": {"from": "y"}});
    let eq = |lhs: &str, rhs: serde_json::Value| {
        json!({
            "lhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges,
                    "expr": {"op": "D", "args": [ix(lhs)], "wrt": "t"}},
            "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges,
                    "expr": rhs}
        })
    };
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "reads_one_of_three", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": nx}, "y": {"kind": "interval", "size": ny}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
                "v": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 2.0},
                "w": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 3.0},
                "k": {"type": "parameter", "units": "1", "default": 0.3}
            },
            "equations": [
                eq("u", json!({"op": "*", "args": ["k", ix("v")]})),
                eq("v", json!({"op": "*", "args": ["k", 1.0]})),
                eq("w", json!({"op": "*", "args": [-1.0, "k"]}))
            ]
        }}
    })
}

/// A `native` program reports the state it reads, and only that: its result
/// does not depend on the rest of `u`, which a caller may therefore leave
/// stale (or never touch).
#[test]
fn a_native_program_reports_only_the_state_it_reads() {
    let prog = program(&reads_one_of_three(3, 4), Compiler::Native);
    let block = |name: &str| {
        prog.state_layout()
            .iter()
            .find(|b| b.name == name || b.name.ends_with(&format!(".{name}")))
            .map(|b| (b.flat_offset, b.shape.iter().product::<usize>()))
            .unwrap_or_else(|| panic!("no block {name}"))
    };
    assert_eq!(prog.state_reads(), Some(vec![block("v")]));

    let params = prog.parameter_vector(&HashMap::new()).unwrap();
    let fs = prog.default_forcing();
    let n = prog.n_states();
    let u: Vec<f64> = (0..n).map(|i| 0.25 + i as f64 * 0.5).collect();
    let mut stale = vec![f64::NAN; n];
    let (off, len) = block("v");
    stale[off..off + len].copy_from_slice(&u[off..off + len]);
    assert_eq!(
        bits(&eval(&prog, &stale, &params, 0.0, &fs)),
        bits(&eval(&prog, &u, &params, 0.0, &fs))
    );
}

/// The interpreter does not know what it reads.
#[test]
fn an_interpreter_program_may_read_all_of_its_state() {
    let prog = program(&reads_one_of_three(3, 4), Compiler::Interpreter);
    assert_eq!(prog.state_reads(), None);
    assert_eq!(prog.parameter_reads(), None);
}

/// A `native` program reports the scalar parameters it reads: `k` through a
/// rule, `g` and `s` through an observed. Its result does not depend on
/// `unnamed`.
#[test]
fn a_native_program_reports_the_parameters_it_reads() {
    let mut doc = reads_one_of_three(3, 4);
    let model = &mut doc["models"]["M"];
    for (name, value) in [("unnamed", 5.0), ("g", 2.0), ("s", 0.5)] {
        model["variables"][name] = json!({"type": "parameter", "units": "1", "default": value});
    }
    model["variables"]["o"] = json!({"type": "unknown", "units": "1"});
    let eqs = model["equations"].as_array_mut().unwrap();
    eqs.push(json!({"lhs": "o", "rhs": {"op": "*", "args": ["g", "s"]}}));
    let rhs = eqs[1]["rhs"]["expr"].take();
    eqs[1]["rhs"]["expr"] = json!({"op": "+", "args": [rhs, "o"]});
    let prog = program(&doc, Compiler::Native);
    let names: Vec<&str> = prog
        .parameters()
        .iter()
        .map(|s| s.name.rsplit('.').next().unwrap())
        .collect();
    let reads = prog.parameter_reads().unwrap();
    let mut read: Vec<&str> = reads.iter().map(|&k| names[k]).collect();
    read.sort_unstable();
    assert_eq!(read, ["g", "k", "s"]);

    let params = prog.parameter_vector(&HashMap::new()).unwrap();
    let fs = prog.default_forcing();
    let u = vec![0.75; prog.n_states()];
    let want = bits(&eval(&prog, &u, &params, 0.0, &fs));
    for k in 0..params.len() {
        let mut other = params.clone();
        other[k] += 1.0;
        let same = bits(&eval(&prog, &u, &other, 0.0, &fs)) == want;
        assert_eq!(same, !reads.contains(&k), "{}", names[k]);
    }
}

/// `x` reads the first element of a field held at its initial value: the
/// field's only equation is a zero rule, the rows a planner's derived
/// document writes for a state it does not compute, so no row of it is
/// written (`a_native_program_leaves_zero_rows_to_the_caller`).
fn reads_held_field(field: &str, members: &[&str]) -> serde_json::Value {
    let zeros = json!({"op": "makearray", "args": [],
        "regions": [[[1, members.len()]]], "values": [0.0]});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "reads_held_field"},
        "index_sets": {"cells": {"kind": "categorical", "members": members}},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "default": 1.0},
                (field): {"type": "unknown", "units": "1", "shape": ["cells"], "default": 2.0}
            },
            "equations": [{
                "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                "rhs": idx1(field, json!(1))
            }, {
                "lhs": {"op": "D", "args": [field], "wrt": "t"},
                "rhs": zeros
            }]
        }}
    })
}

#[test]
fn state_reads_skips_empty_state_blocks() {
    let prog = program(&reads_held_field("z", &[]), Compiler::Native);
    assert_eq!(prog.n_states(), 1);
    assert_eq!(prog.state_reads(), Some(vec![]));
    assert_eq!(
        eval(&prog, &[1.0], &[], 0.0, &prog.default_forcing()),
        [0.0]
    );
}

/// Scalar and array states whose names alternate: the compiled state has the
/// order of the published layout, so the program runs on its caller's arrays
/// and can say which of `u` it reads (a program that copies its state cannot).
#[test]
fn a_program_runs_in_its_callers_state_order() {
    let scalar = |lhs: &str, rhs: serde_json::Value| json!({"lhs": {"op": "D", "args": [lhs], "wrt": "t"}, "rhs": rhs});
    let field = |lhs: &str, rhs: serde_json::Value| {
        let over = |expr: serde_json::Value| {
            json!({"op": "faq", "args": [], "output_idx": ["i"],
                   "ranges": {"i": {"from": "x"}}, "expr": expr})
        };
        let lhs = json!({"op": "D", "args": [idx1(lhs, json!("i"))], "wrt": "t"});
        json!({"lhs": over(lhs), "rhs": over(rhs)})
    };
    let array = json!({"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0});
    let one = json!({"type": "unknown", "units": "1", "default": 1.0});
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "alternating_names"},
        "index_sets": {"x": {"kind": "interval", "size": 2}},
        "models": {"M": {
            "variables": {"a": array, "b": one},
            "equations": [
                field("a", json!({"op": "*", "args": [idx1("N.c", json!("i")), "N.d"]})),
                scalar("b", json!({"op": "*", "args": [2.0, "N.d"]}))
            ]
        }, "N": {
            "variables": {"c": array, "d": one, "e": array},
            "equations": [
                field("c", json!({"op": "*", "args": [3.0, idx1("c", json!("i"))]})),
                scalar("d", json!({"op": "*", "args": [-1.0, "d"]})),
                field("e", json!({"op": "*", "args": [5.0, "d"]}))
            ]
        }}
    });
    let prog = program(&doc, Compiler::Native);
    let layout: Vec<(&str, usize)> = (prog.state_layout().iter())
        .map(|b| (b.name.rsplit('.').next().unwrap(), b.flat_offset))
        .collect();
    assert_eq!(layout, [("b", 0), ("d", 1), ("a", 2), ("c", 4), ("e", 6)]);
    // `d` and `c`.
    assert_eq!(prog.state_reads(), Some(vec![(1, 1), (4, 2)]));
    let fs = prog.default_forcing();
    let u = [
        f64::NAN,
        7.0,
        f64::NAN,
        f64::NAN,
        11.0,
        13.0,
        f64::NAN,
        f64::NAN,
    ];
    let want = [14.0, -7.0, 77.0, 91.0, 33.0, 39.0, 35.0, 35.0];
    assert_eq!(eval(&prog, &u, &[], 0.0, &fs), want);

    // Both selections keep scalars first: u = (b, a), aux = (d, c).
    let op = prog
        .select(&RhsSelection {
            writes: Some(vec!["M.a".into(), "M.b".into()]),
            terms: Some(vec![earthsci_ast::TermOrigin::Component {
                component: "M".into(),
            }]),
        })
        .expect("select");
    let mut du = [0.0; 3];
    op.eval_into(
        &[0.0; 3],
        &[7.0, 11.0, 13.0],
        &[],
        0.0,
        &fs,
        &mut du,
        &mut op.new_workspace(),
    )
    .expect("eval selection");
    assert_eq!(du, [14.0, 77.0, 91.0]);
}

#[test]
fn native_keep_unwritten_preserves_caller_rows_through_conversions() {
    // `u` and `du` put scalars first, whatever the names.
    for field in ["a", "z"] {
        let doc = reads_held_field(field, &["left", "right"]);
        let prog = program(&doc, Compiler::Native);
        assert_eq!(prog.state_reads(), Some(vec![(1, 2)]));
        let forcing = prog.default_forcing();
        let mut ws = prog.new_workspace();
        let mut du = [0.0, 7.0, 8.0];
        ws.set_keep_unwritten(true);
        prog.eval_into(&[1.0, 2.0, 3.0], &[], &[], 0.0, &forcing, &mut du, &mut ws)
            .unwrap();
        assert_eq!(du, [2.0, 7.0, 8.0]);

        let mut doc = doc;
        doc["domain"] = json!({"element_type": "Float32"});
        let prog = program(&doc, Compiler::Native);
        let forcing = prog.default_forcing();
        let mut ws = prog.new_workspace();
        let mut du = [0.0f32, 7.0, 8.0];
        ws.set_keep_unwritten(true);
        prog.eval_into(&[1.0, 2.0, 3.0], &[], &[], 0.0, &forcing, &mut du, &mut ws)
            .unwrap();
        assert_eq!(du, [2.0, 7.0, 8.0]);

        let mut du_f64 = [0.0f64, 7.0, 8.0];
        prog.eval_into(
            &[1.0, 2.0, 3.0],
            &[],
            &[],
            0.0,
            &forcing,
            &mut du_f64,
            &mut ws,
        )
        .unwrap();
        assert_eq!(du_f64, [2.0, 7.0, 8.0]);

        ws.set_keep_unwritten(false);
        prog.eval_into(&[1.0, 3.0, 4.0], &[], &[], 0.0, &forcing, &mut du, &mut ws)
            .unwrap();
        assert_eq!(du, [3.0, 0.0, 0.0]);
    }
}

/// `D(u) = k v`, and `D(v)`, `D(w)` the zero rows a planner's derived
/// document writes for the states it does not compute: as
/// `reads_one_of_three`, with `v`'s and `w`'s rules `makearray`s of `0.0`.
fn computes_one_of_three(nx: i64, ny: i64) -> serde_json::Value {
    let mut doc = reads_one_of_three(nx, ny);
    let zeros = json!({"op": "makearray", "args": [],
        "regions": [[[1, nx], [1, ny]]], "values": [0.0]});
    let eqs = doc["models"]["M"]["equations"].as_array_mut().unwrap();
    for eq in &mut eqs[1..] {
        eq["rhs"] = zeros.clone();
        eq["lhs"] = json!({"op": "D", "args": [eq["lhs"]["expr"]["args"][0]["args"][0].clone()],
            "wrt": "t"});
    }
    doc
}

/// A rule whose rows are a literal zero is not run: a call that keeps its
/// own `du`'s unwritten rows leaves them as they were, and every other call
/// zeroes them, as before (EarthSciIntegrator #240).
#[test]
fn a_native_program_leaves_zero_rows_to_the_caller() {
    let mut doc = computes_one_of_three(3, 4);
    doc["models"]["M"]["equations"][2]["rhs"]["values"][0] = json!(-0.0);
    let prog = program(&doc, Compiler::Native);
    let oracle = program(&doc, Compiler::Interpreter);
    let block = |name: &str| {
        prog.state_layout()
            .iter()
            .find(|b| b.name == name || b.name.ends_with(&format!(".{name}")))
            .map(|b| (b.flat_offset, b.shape.iter().product::<usize>()))
            .unwrap_or_else(|| panic!("no block {name}"))
    };
    let params = prog.parameter_vector(&HashMap::new()).unwrap();
    let fs = prog.default_forcing();
    let n = prog.n_states();
    let u: Vec<f64> = (0..n).map(|i| 0.25 + i as f64 * 0.5).collect();

    let mut want = vec![f64::NAN; n];
    let mut ws = oracle.new_workspace();
    oracle
        .eval_into(&u, &[], &params, 0.0, &fs, &mut want, &mut ws)
        .unwrap();
    let mut got = vec![f64::NAN; n];
    let mut ws = prog.new_workspace();
    prog.eval_into(&u, &[], &params, 0.0, &fs, &mut got, &mut ws)
        .unwrap();
    assert_eq!(bits(&got), bits(&want));

    let (uo, ul) = block("u");
    let (wo, wl) = block("w");
    assert!(
        want[wo..wo + wl]
            .iter()
            .all(|&x| x.to_bits() == (-0.0f64).to_bits())
    );
    let mut kept = vec![f64::NAN; n];
    let mut ws = prog.new_workspace();
    ws.set_keep_unwritten(true);
    prog.eval_into(&u, &[], &params, 0.0, &fs, &mut kept, &mut ws)
        .unwrap();
    for (i, (k, w)) in kept.iter().zip(&want).enumerate() {
        if (uo..uo + ul).contains(&i) || (wo..wo + wl).contains(&i) {
            assert_eq!(k.to_bits(), w.to_bits(), "written row {i}");
        } else {
            assert!(k.is_nan(), "row {i} of a zero rule was written");
        }
    }
}

/// A zero body does not make the filter or a subscript safe to omit. Both
/// compilers must still report a fault when evaluating an out-of-range
/// constant-array gather in either position.
#[test]
fn a_zero_rule_reports_faults_in_its_filter_and_subscript() {
    let gather = idx1("w", json!("k"));
    let zero_array = json!({"op": "makearray", "args": [], "regions": [[[1, 6]]], "values": [0.0]});
    for (expr, filter) in [
        (
            json!(0.0),
            Some(json!({"op": ">", "args": [gather.clone(), 0.0]})),
        ),
        (json!({"op": "index", "args": [zero_array, gather]}), None),
    ] {
        let mut doc = weighted(6);
        let rhs = &mut doc["models"]["M"]["equations"][0]["rhs"];
        rhs["expr"] = expr;
        if let Some(filter) = filter {
            rhs["filter"] = filter;
        }
        for compiler in [Compiler::Native, Compiler::Interpreter] {
            let prog = program(&doc, compiler);
            let forcing = prog.default_forcing();
            let mut workspace = prog.new_workspace();
            let mut params = prog.parameter_vector(&HashMap::new()).unwrap();
            let u = [1.0; 6];
            let mut du = [f64::NAN; 6];
            prog.eval_into(&u, &[], &params, 0.0, &forcing, &mut du, &mut workspace)
                .unwrap();
            assert_eq!(bits(&du), bits(&[0.0; 6]), "{compiler}");

            let k = prog
                .parameters()
                .iter()
                .position(|parameter| parameter.name.ends_with('k'))
                .expect("k");
            params[k] = 7.0;
            let err = prog
                .eval_into(&u, &[], &params, 0.0, &forcing, &mut du, &mut workspace)
                .expect_err("the constant-array gather must fault");
            assert!(
                matches!(&err, RhsError::Fault { code, .. } if *code == "E_TREEWALK_CONSTARRAY_OOB"),
                "{compiler}: {err}"
            );
        }
    }
}
