//! A caller may opt a whole-domain or tile workspace in to threads
//! (API_SPEC §5.8, "No internal threads", the exception):
//! `new_workspace_threaded(threads)`. Its calls split across the tape
//! executor's pool, and every result is the serial workspace's bit for bit,
//! alone and under concurrent threaded workspaces; a warm threaded call
//! allocates nothing on the calling thread; and a serial workspace starts no
//! thread.
//!
//! Tests that count the tape pool's threads run in separate processes.

use std::collections::HashMap;
use std::num::NonZeroUsize;

use earthsci_ast::{
    AxisCut, Compiler, Decomposition, ProblemOptions, RhsProgram, TileBox, esm_problem, rhs_program,
};
use serde_json::{Value, json};

fn index(v: &str, args: Vec<Value>) -> Value {
    let mut a = vec![json!(v)];
    a.extend(args);
    json!({"op": "index", "args": a})
}

fn faq(expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": ["i", "j"],
           "ranges": {"i": {"from": "x"}, "j": {"from": "y"}}, "expr": expr})
}

/// A field `u[x, y]` relaxing toward a lookup of itself (a call of the
/// library's `linear` per cell) with a shift along `x`, and a second field
/// `w` read by a `bilinear` lookup (which calls nothing, but reads two
/// queries) at `(u, w)`: large enough that its calls split.
fn lookups(nx: i64, ny: i64) -> Value {
    let lib: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/interp.esm"),
        )
        .expect("library"),
    )
    .expect("library parses");
    let at = |v: &str| index(v, vec![json!("i"), json!("j")]);
    let axis = [0.5, 0.75, 1.0, 1.5, 1.75, 2.0, 2.25];
    let table = [10.0, 20.0, 40.0, 80.0, 160.0, 170.0, 171.5];
    let konst = |v: Value| json!({"op": "const", "args": [], "value": v});
    let grid: Vec<Vec<f64>> = (0..axis.len())
        .map(|a| (0..axis.len()).map(|b| (a * 7 + b) as f64 * 0.5).collect())
        .collect();
    let linear = json!({"op": "apply_operator", "args": [], "name": "linear",
        "bindings": {"table": konst(json!(table)), "axis": konst(json!(axis)), "x": at("u"),
                     "n": axis.len()}});
    let bilinear = json!({"op": "apply_operator", "args": [], "name": "bilinear",
        "bindings": {"table": konst(json!(grid)), "axis_x": konst(json!(axis)),
                     "axis_y": konst(json!(axis)), "x": at("u"), "y": at("w"),
                     "nx": axis.len(), "ny": axis.len()}});
    let d = |v: &str| faq(json!({"op": "D", "args": [at(v)], "wrt": "t"}));
    let shifted = index("u", vec![json!({"op": "-", "args": ["i", 1]}), json!("j")]);
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "threaded_lookups", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": nx}, "y": {"kind": "interval", "size": ny}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
                "w": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
                "k": {"type": "parameter", "units": "1", "default": 0.3}
            },
            "equations": [
                {"lhs": d("u"), "rhs": faq(json!({"op": "+", "args": [
                    {"op": "*", "args": [-1, "k", at("u")]},
                    {"op": "*", "args": [0.01, linear]},
                    {"op": "*", "args": [0.1, shifted]}
                ]}))},
                {"lhs": d("w"), "rhs": faq(json!({"op": "+", "args": [
                    {"op": "*", "args": [-0.05, at("w")]},
                    {"op": "*", "args": [0.001, bilinear]}
                ]}))}
            ],
            "operators": lib["operators"]
        }}
    })
}

fn program(doc: &Value) -> RhsProgram {
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("builds: {e}"));
    rhs_program(&prob).expect("program")
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// The states and times of a few calls.
fn draws(n: usize, calls: usize) -> Vec<(Vec<f64>, f64)> {
    (0..calls)
        .map(|c| {
            let u = (0..n)
                .map(|k| 1.0 + 0.6 * ((k * 7 + c * 13) as f64 * 0.013).sin())
                .collect();
            (u, 0.25 * c as f64)
        })
        .collect()
}

/// Names of this process's tape-pool threads.
fn tape_threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .map(|tasks| {
            tasks
                .filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("comm")).ok())
                .filter(|name| name.starts_with("earthsci-tape"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn threaded_workspaces_equal_the_serial_results() {
    let prog = program(&lookups(96, 80));
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let fs = prog.default_forcing();
    let calls = draws(prog.n_states(), 4);
    let eval = |ws: &mut earthsci_ast::RhsWorkspace, u: &[f64], t: f64| {
        let mut du = vec![f64::NAN; prog.n_states()];
        prog.eval_into(u, &[], &p, t, &fs, &mut du, ws)
            .expect("eval");
        du
    };
    // Serial: twice each, the second a steady call.
    let mut ws = prog.new_workspace();
    let serial: Vec<Vec<f64>> = calls
        .iter()
        .map(|(u, t)| {
            eval(&mut ws, u, *t);
            eval(&mut ws, u, *t)
        })
        .collect();
    let linux = std::path::Path::new("/proc/self/task").exists();
    if linux {
        assert_eq!(tape_threads(), 0, "a serial workspace started a thread");
    }

    let one = NonZeroUsize::new(1).unwrap();
    for threads in [1, 2, 3, 8] {
        let mut ws = prog.new_workspace_threaded(NonZeroUsize::new(threads).unwrap());
        for ((u, t), want) in calls.iter().zip(&serial) {
            assert_eq!(bits(&eval(&mut ws, u, *t)), bits(want), "{threads} threads");
            assert_eq!(bits(&eval(&mut ws, u, *t)), bits(want), "{threads} threads");
        }
        if threads == 1 && linux {
            assert_eq!(tape_threads(), 0, "a one-thread workspace started a thread");
        }
    }
    let parallel = std::thread::available_parallelism().map_or(1, |n| n.get());
    let budget = std::env::var("RAYON_NUM_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(parallel);
    if linux && budget > 1 {
        assert!(
            tape_threads() > 0,
            "a threaded workspace never split a call"
        );
    }

    // Concurrent threaded workspaces: one call runs on the pool at a time,
    // the others serially, all with the serial bits.
    std::thread::scope(|s| {
        for w in 0..4 {
            let (prog, calls, serial, p, fs) = (&prog, &calls, &serial, &p, &fs);
            s.spawn(move || {
                let mut ws = prog.new_workspace_threaded(NonZeroUsize::new(4).unwrap());
                for _ in 0..3 {
                    for (k, (u, t)) in calls.iter().enumerate().skip(w % 2) {
                        let mut du = vec![f64::NAN; prog.n_states()];
                        prog.eval_into(u, &[], p, *t, fs, &mut du, &mut ws)
                            .expect("eval");
                        assert_eq!(bits(&du), bits(&serial[k]), "concurrent call {k}");
                    }
                }
            });
        }
    });

    // A tile's threaded workspace: its owned rows equal the serial tile's.
    let dec = Decomposition {
        axes: vec![AxisCut {
            index_set: "x".to_string(),
            period: None,
        }],
        faces: Vec::new(),
    };
    let tile = prog
        .tile(
            &dec,
            &TileBox {
                owned: vec![("x".to_string(), 21..=80)],
                storage: vec![("x".to_string(), 20..=81)],
            },
        )
        .expect("tile");
    let lay = tile.layout().clone();
    let states = prog.state_layout().to_vec();
    // A block of the tile's buffer filled from the whole domain's state.
    let fill = |blocks: &[earthsci_ast::TileBlock], len: usize, u: &[f64]| {
        let mut out = vec![0.0; len];
        for blk in blocks {
            let g = states
                .iter()
                .find(|s| s.name == blk.name)
                .unwrap_or_else(|| panic!("no state {}", blk.name));
            let (nx, ny) = (g.shape[0], g.shape[1]);
            for j in 1..=ny {
                for i in 1..=nx {
                    if let Some(at) = blk.slot(&[i as i64, j as i64]) {
                        out[at] = u[g.flat_offset + (i - 1) + (j - 1) * nx];
                    }
                }
            }
        }
        out
    };
    let run = |ws: &mut earthsci_ast::RhsWorkspace, u: &[f64], t: f64| {
        let tu = fill(&lay.u, lay.u_len, u);
        let ta = fill(&lay.aux, lay.aux_len, u);
        let mut du = vec![f64::NAN; lay.u_len];
        tile.eval_into(&tu, &ta, &p, t, &fs, &mut du, ws)
            .expect("tile eval");
        du
    };
    let mut serial_ws = tile.new_workspace();
    let mut threaded_ws = tile.new_workspace_threaded(NonZeroUsize::new(4).unwrap());
    let mut one_ws = tile.new_workspace_threaded(one);
    for (u, t) in &calls {
        let want = run(&mut serial_ws, u, *t);
        assert_eq!(
            bits(&run(&mut threaded_ws, u, *t)),
            bits(&want),
            "threaded tile"
        );
        assert_eq!(
            bits(&run(&mut one_ws, u, *t)),
            bits(&want),
            "one-thread tile"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_custom_rayon_pool_respects_the_process_cap() {
    const CHILD: &str = "EARTHSCI_TEST_WORKSPACE_CAP_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_custom_rayon_pool_respects_the_process_cap"])
            .env(CHILD, "1")
            .env("RAYON_NUM_THREADS", "2")
            .output()
            .expect("run the cap test in a fresh process");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }

    let prog = program(&lookups(96, 80));
    let p = prog.parameter_vector(&HashMap::new()).expect("defaults");
    let fs = prog.default_forcing();
    let u = vec![1.0; prog.n_states()];
    let mut du = vec![0.0; u.len()];
    let mut ws = prog.new_workspace_threaded(NonZeroUsize::new(8).unwrap());
    let rayon = rayon::ThreadPoolBuilder::new()
        .num_threads(8)
        .build()
        .unwrap();
    rayon
        .install(|| prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws))
        .expect("eval");
    assert_eq!(tape_threads(), 1, "one worker plus the caller");
}
