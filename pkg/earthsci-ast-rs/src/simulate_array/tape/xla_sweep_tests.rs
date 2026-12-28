//! Recurrence sweeps under the `xla` compiler (`xla_sweep`) against the
//! `native` tape: `du` within the XLA tolerance classes, and the same latched
//! fault, code and message, at states that do and do not fault.
//!
//! Every test skips (loudly) when `XLA_EXTENSION_DIR` is unset.

use super::sweep_rows_tests::{c3, lane_doc, prev, r_at, three_axis_doc};
use super::test_support::*;
use crate::{
    Compiler, ForcingSet, ProblemOptions, RhsError, RhsProgram, esm_problem, rhs_program,
    rhs_program_compiled,
};
use serde_json::{Value, json};

fn available() -> bool {
    if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
        eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
        return false;
    }
    true
}

/// The `native` program and the `xla` one cut from the same problem. The
/// `xla` program must build: a refusal fails the test.
fn programs(mut doc: Value) -> (RhsProgram, RhsProgram) {
    if let Some(u) = doc
        .pointer_mut("/models/M/variables/u")
        .filter(|u| u.get("default").is_none())
    {
        u["default"] = json!(1.0);
    }
    let problem = esm_problem(
        &typed(doc),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("the sweep model builds");
    let native = rhs_program(&problem).expect("native RHS");
    let xla = match rhs_program_compiled(&problem, Compiler::Xla) {
        Ok(p) => p,
        Err(e) => panic!("the xla program was refused: {e}"),
    };
    (native, xla)
}

fn eval(prog: &RhsProgram, state: &[f64], t: f64) -> Result<Vec<f64>, RhsError> {
    eval_with_forcing(prog, state, t, &prog.default_forcing())
}

fn eval_with_forcing(
    prog: &RhsProgram,
    state: &[f64],
    t: f64,
    forcing: &ForcingSet,
) -> Result<Vec<f64>, RhsError> {
    let mut dy = vec![0.0; state.len()];
    let params = prog
        .parameter_vector(&Default::default())
        .expect("parameters");
    prog.eval_into(
        state,
        &[],
        &params,
        t,
        forcing,
        &mut dy,
        &mut prog.new_workspace(),
    )?;
    Ok(dy)
}

#[test]
fn sweep_trace_tolerates_closed_stderr() {
    use std::process::Command;

    if !available() {
        return;
    }
    const CHILD: &str = "EARTHSCI_TEST_XLA_SWEEP_TRACE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let body = op(
            "ifelse",
            vec![op("<=", vec![json!("j"), json!(1)]), json!(1), prev()],
        );
        programs(lane_doc(3, 4, body));
        return;
    }

    // Set up a broken stderr before the child starts so the write fails
    // deterministically. Uncaptured output goes through the real descriptor.
    let (reader, writer) = std::io::pipe().expect("stderr pipe");
    drop(reader);
    let (_, module) = module_path!().split_once("::").expect("test module");
    let test = format!("{module}::sweep_trace_tolerates_closed_stderr");
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args([test.as_str(), "--exact", "--nocapture"])
        .env(CHILD, "1")
        .env("EARTHSCI_XLA_SWEEP_TRACE", "1")
        .stderr(writer)
        .output()
        .expect("run the trace test child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "sweep compilation in child failed ({}): {stdout}",
        output.status
    );
}

#[test]
fn a_sweep_can_read_hoisted_scalars() {
    if !available() {
        return;
    }
    let body = op(
        "+",
        vec![
            ix("u", vec![json!(1)]),
            idx(c3(), &[op("+", vec![json!("t"), json!(1)])]),
            op(
                "ifelse",
                vec![op("<=", vec![json!("j"), json!(1)]), json!(0), prev()],
            ),
        ],
    );
    let (native, xla) = programs(lane_doc(3, 4, body));
    let state = [1.5, -2.0, 3.5];
    assert_bits_eq(
        &eval(&xla, &state, 0.0).unwrap(),
        &eval(&native, &state, 0.0).unwrap(),
        "hoisted reads of state and const arrays",
    );
    let want = eval(&native, &state, 3.0).unwrap_err().to_string();
    assert!(want.contains("E_TREEWALK_CONSTARRAY_OOB"), "{want}");
    assert_eq!(eval(&xla, &state, 3.0).unwrap_err().to_string(), want);
}

#[test]
fn forcing_read_only_in_the_base_case() {
    if !available() {
        return;
    }
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("surface", vec![json!("i")]),
            op("+", vec![prev(), json!(0.5)]),
        ],
    );
    let mut doc = lane_doc(3, 4, body);
    doc["index_sets"] = json!({"i": {"kind": "interval", "size": 3}});
    doc["data_sources"] = json!({
        "met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}
    });
    doc["models"]["M"]["variables"]["surface"] = json!({
        "type": "parameter", "shape": ["i"], "units": "1", "default": 0.0,
        "update": {"kind": "data", "source": "met", "from": {"file_variable": "surface"}}
    });
    let (native, xla) = programs(doc);
    let state = [0.0; 3];
    for values in [[0.5, -4.5, 16.5], [8.5, 14.5, -1.5]] {
        let run = |p: &RhsProgram| {
            assert_eq!(p.forcing_slots().len(), 1);
            let forcing = p.default_forcing().replace(0, values.into()).unwrap();
            eval_with_forcing(p, &state, 0.0, &forcing).unwrap()
        };
        assert_bits_eq(&run(&xla), &run(&native), "guarded forcing read");
    }
}

#[test]
fn forcing_read_in_a_lane_dependent_branch() {
    if !available() {
        return;
    }
    let state = seeded_state(5, 1, 0.5, 1.5);
    for cut in [1.6, 1e6] {
        let mut doc = super::sweep_rows_tests::conditional_forcing_doc(5, 7, cut);
        for name in ["seed", "bc", "k"] {
            doc["models"]["M"]["variables"][name]["default"] = json!(0.0);
        }
        let (native, xla) = programs(doc);
        let run = |p: &RhsProgram| {
            let mut forcing = p.default_forcing();
            let field = |s: f64| {
                (0..5)
                    .map(|i| s * (1.0 + i as f64 * 0.37))
                    .collect::<Vec<_>>()
            };
            for (k, slot) in p.forcing_slots().iter().enumerate() {
                let values = match slot.name.as_str() {
                    "M.seed" => field(1.0),
                    "M.bc" => field(0.3),
                    "M.k" => vec![0.7],
                    other => panic!("unexpected forcing {other}"),
                };
                forcing = forcing.replace(k, values.into()).unwrap();
            }
            eval_with_forcing(p, &state, 0.0, &forcing).unwrap()
        };
        for (lane, (x, y)) in run(&xla).iter().zip(run(&native)).enumerate() {
            assert!((x - y).abs() < 1e-12, "cut {cut} lane {lane}: {x} vs {y}");
        }
    }
}

/// The same outside a recurrence: a choice by one condition for the whole
/// rule, whose branches alone read the supplied values, as a column model's
/// `theta = ifelse(is_moist > 0.5, theta_m, theta_m / (1 + r * qv))` is.
#[test]
fn forcing_read_only_in_a_branch_of_a_whole_rule() {
    if !available() {
        return;
    }
    let supplied = |name: &str, shape: Value| {
        json!({"type": "parameter", "units": "1", "shape": shape, "default": 0.0,
            "update": {"kind": "data", "source": "met", "from": {"file_variable": name}}})
    };
    let at = |name: &str| ix(name, vec![json!("i")]);
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "Choice"},
        "index_sets": {"i": {"kind": "interval", "size": 3}},
        "data_sources": {"met": {"kind": "grid", "source": {"url_template": "file:///met.nc"}}},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["i"], "default": 1.0},
                "theta": {"type": "unknown", "units": "1", "shape": ["i"]},
                "theta_m": supplied("theta_m", json!(["i"])),
                "qv": supplied("qv", json!(["i"])),
                "rv": supplied("rv", json!([]))
            },
            "equations": [
                {"lhs": "theta", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, 3]},
                    "expr": op("ifelse", vec![
                        op(">", vec![json!("t"), json!(0.5)]),
                        at("theta_m"),
                        op("/", vec![at("theta_m"),
                            op("+", vec![json!(1.0), op("*", vec![json!("rv"), at("qv")])])]),
                    ])}},
                {"lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "expr": {"op": "D", "args": [at("u")], "wrt": "t"},
                    "ranges": {"i": [1, 3]}},
                 "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": [1, 3]},
                    "expr": op("-", vec![at("theta"), at("u")])}}
            ]
        }}
    });
    let (native, xla) = programs(doc);
    let state = [0.5, 1.5, 2.5];
    // Each branch taken in turn.
    for t in [0.0, 1.0] {
        let run = |p: &RhsProgram| {
            let mut forcing = p.default_forcing();
            for (k, name) in p.forcing_slots().iter().map(|s| s.name.clone()).enumerate() {
                let values: Vec<f64> = match name.as_str() {
                    "M.theta_m" => vec![290.0, 300.5, 311.25],
                    "M.qv" => vec![0.01, 0.002, 0.0],
                    "M.rv" => vec![1.6],
                    other => panic!("unexpected forcing {other}"),
                };
                forcing = forcing.replace(k, values.into()).unwrap();
            }
            eval_with_forcing(p, &state, t, &forcing).unwrap()
        };
        assert_eq!(native.forcing_slots().len(), 3);
        let want = run(&native);
        assert!(want.iter().all(|v| v.is_finite() && *v > 200.0), "{want:?}");
        for (g, w) in run(&xla).iter().zip(&want) {
            assert!((g - w).abs() <= 1e-12 * w.abs(), "t {t}: {g} against {w}");
        }
    }
}

#[test]
fn scalar_callee_gathers_at_a_sweep_coordinate() {
    if !available() {
        return;
    }
    let body = |sample| {
        op(
            "+",
            vec![
                sample,
                op(
                    "ifelse",
                    vec![op("<=", vec![json!("j"), json!(1)]), json!(0), prev()],
                ),
            ],
        )
    };
    // The lane-dependent subscript includes fractional and out-of-range reads.
    let level = op("-", vec![op("+", vec![json!("i"), json!("j")]), json!(2.5)]);
    let (native, inline) = programs(lane_doc(3, 4, body(ix("u", vec![level.clone()]))));
    let mut doc = lane_doc(
        3,
        4,
        body(apply("sample", json!({"field": "u", "level": level}))),
    );
    doc["models"]["M"]["operators"] = json!({
        "sample": {"params": ["field", "level"], "body": ix("field", vec![json!("level")])}
    });
    let (_, xla) = programs(doc);
    let state = [1.5, -2.0, 3.5];
    let want = eval(&native, &state, 0.0).unwrap();
    assert_bits_eq(&eval(&inline, &state, 0.0).unwrap(), &want, "inline gather");
    assert_bits_eq(&eval(&xla, &state, 0.0).unwrap(), &want, "callee gather");
}

#[test]
fn a_guarded_sweep_call_reports_only_reached_gather_faults() {
    if !available() {
        return;
    }
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            op(
                "ifelse",
                vec![
                    op(">", vec![ix("u", vec![json!("i")]), json!(0)]),
                    apply("lookup", json!({"k": op("+", vec![json!("t"), json!(2)])})),
                    json!(7),
                ],
            ),
            prev(),
        ],
    );
    let mut doc = lane_doc(3, 4, body);
    doc["index_sets"] = json!({"rows": {"kind": "interval", "size": 2}});
    doc["models"]["M"]["variables"]["tbl"] =
        json!({"type": "parameter", "shape": ["rows"], "default": [10, 20]});
    doc["models"]["M"]["operators"] = json!({
        "lookup": {"params": ["k"], "body": ix("tbl", vec![json!("k")])}
    });
    let (native, xla) = programs(doc);
    let state = [-1.0, 1.0, -1.0];
    for (state, t, seeds) in [(state, 0.0, [7.0, 20.0, 7.0]), ([-1.0; 3], 1.0, [7.0; 3])] {
        let want = seeds.map(|seed| -0.01 * seed);
        assert_bits_eq(&eval(&native, &state, t).unwrap(), &want, "native");
        assert_bits_eq(&eval(&xla, &state, t).unwrap(), &want, "xla");
    }
    let want = eval(&native, &state, 1.0).unwrap_err().to_string();
    assert!(want.contains("E_TREEWALK_CONSTARRAY_OOB"), "{want}");
    assert_eq!(eval(&xla, &state, 1.0).unwrap_err().to_string(), want);
}

#[test]
fn a_sweep_call_keeps_the_earlier_fault_key_across_lanes() {
    if !available() {
        return;
    }
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            apply("lookup", json!({"k": ix("u", vec![json!("i")])})),
            prev(),
        ],
    );
    let mut doc = lane_doc(2, 4, body);
    doc["index_sets"] = json!({"rows": {"kind": "interval", "size": 4}});
    doc["models"]["M"]["variables"]["tbl"] =
        json!({"type": "parameter", "shape": ["rows"], "default": [10, 20, 30, 40]});
    doc["models"]["M"]["operators"] = json!({
        "lookup": {"params": ["k"], "body": op("+", vec![
            ix("tbl", vec![json!("k")]),
            ix("tbl", vec![op("-", vec![json!(7), json!("k")])]),
        ])}
    });
    let (native, xla) = programs(doc);
    // Lane 1 faults in the second gather. Lane 2 faults in the first.
    let state = [1.0, 5.0];
    let want = eval(&native, &state, 0.0).unwrap_err().to_string();
    assert!(
        want.contains("E_TREEWALK_CONSTARRAY_OOB") && want.contains("index 5"),
        "{want}"
    );
    assert_eq!(eval(&xla, &state, 0.0).unwrap_err().to_string(), want);
}

#[test]
fn a_sweep_call_masks_scalar_fault_scan_candidates() {
    if !available() {
        return;
    }
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            op(
                "ifelse",
                vec![
                    op(">", vec![ix("u", vec![json!("i")]), json!(0)]),
                    apply("lookup", json!({"k": op("+", vec![json!("t"), json!(2)])})),
                    json!(7),
                ],
            ),
            prev(),
        ],
    );
    let mut doc = lane_doc(2, 4, body);
    doc["index_sets"] = json!({"rows": {"kind": "interval", "size": 2}});
    doc["models"]["M"]["variables"]["tbl"] =
        json!({"type": "parameter", "shape": ["rows"], "default": [10, 20]});
    doc["models"]["M"]["operators"] = json!({
        "lookup": {"params": ["k"], "body": op("ifelse", vec![
            op(">", vec![json!("k"), json!(0)]), json!(7), ix("tbl", vec![json!(12)]),
        ])}
    });
    let (native, xla) = programs(doc);
    for (state, t) in [([1.0, 1.0], 0.0), ([-1.0, -1.0], -3.0)] {
        let want = [-0.01 * 7.0; 2];
        assert_bits_eq(&eval(&native, &state, t).unwrap(), &want, "native");
        assert_bits_eq(&eval(&xla, &state, t).unwrap(), &want, "xla");
    }
    let state = [-1.0, 1.0];
    let want = eval(&native, &state, -3.0).unwrap_err().to_string();
    assert!(
        want.contains("E_TREEWALK_CONSTARRAY_OOB") && want.contains("index 12"),
        "{want}"
    );
    assert_eq!(eval(&xla, &state, -3.0).unwrap_err().to_string(), want);
}

#[test]
fn a_sweep_scan_can_replace_an_earlier_ordered_fault_after_a_plain_read() {
    if !available() {
        return;
    }
    let u = ix("u", vec![json!("i")]);
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            op(
                "ifelse",
                vec![
                    op(">", vec![u.clone(), json!(0)]),
                    apply("lookup", json!({"k": op("-", vec![json!("t")])})),
                    ix("tbl", vec![u]),
                ],
            ),
            prev(),
        ],
    );
    let mut doc = lane_doc(2, 4, op("+", vec![json!("seed"), body]));
    doc["index_sets"] = json!({"rows": {"kind": "interval", "size": 4}});
    let model = &mut doc["models"]["M"];
    model["variables"]["tbl"] =
        json!({"type": "parameter", "shape": ["rows"], "default": [10, 20, 30, 40]});
    model["variables"]["seed"] = json!({"type": "unknown"});
    model["operators"] = json!({
        "before": {"params": ["k"], "body": op("+", vec![
            ix("tbl", vec![json!("k")]),
            ix("tbl", vec![op("+", vec![json!("k"), json!(1)])]),
        ])},
        "lookup": {"params": ["k"], "body": op("ifelse", vec![
            op(">", vec![json!("k"), json!(0)]), json!(7), ix("tbl", vec![json!(12)]),
        ])}
    });
    let equations = model["equations"].as_array_mut().unwrap();
    equations.insert(
        0,
        json!({"lhs": "seed", "rhs": apply("before", json!({"k": "t"}))}),
    );
    let (native, xla) = programs(doc);

    // Lane 1 reports a plain fault. Lane 2 can replace the earlier call's
    // ordered fault only when that call faulted and the scan is reached.
    for (state, t, index) in [
        ([0.0, 1.0], 4.0, 12),
        ([0.0, 1.0], 1.0, 0),
        ([0.0, 0.0], 4.0, 5),
    ] {
        let want = eval(&native, &state, t).unwrap_err().to_string();
        assert!(
            want.contains("E_TREEWALK_CONSTARRAY_OOB") && want.contains(&format!("index {index} ")),
            "{want}"
        );
        assert_eq!(eval(&xla, &state, t).unwrap_err().to_string(), want);
    }
}

/// What [`agree`] saw.
#[derive(Debug, Default)]
struct Seen {
    ok: usize,
    faults: usize,
}

/// Evaluate both programs at `seeds` states in `[lo, hi)` and two times: the
/// same fault (code and message) or values equal within the `transcendental`
/// class (rtol 1e-12, atol scaled by the largest entry).
fn agree(native: &RhsProgram, xla: &RhsProgram, seeds: u64, lo: f64, hi: f64) -> Seen {
    let n = native.n_states();
    let mut seen = Seen::default();
    for seed in 0..seeds {
        let state = seeded_state(n, seed, lo, hi);
        for t in [0.0, 0.7] {
            let what = format!("seed {seed} t {t}");
            match (eval(native, &state, t), eval(xla, &state, t)) {
                (Ok(want), Ok(got)) => {
                    let scale = want.iter().fold(0.0f64, |m, v| m.max(v.abs()));
                    for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                        assert!(
                            g == w || (g - w).abs() <= 1e-14 * scale + 1e-12 * w.abs(),
                            "{what}: du[{k}]: xla {g:e} vs native {w:e}"
                        );
                    }
                    seen.ok += 1;
                }
                (Err(want), Err(got)) => {
                    assert_eq!(got.to_string(), want.to_string(), "{what}: the fault");
                    seen.faults += 1;
                }
                (want, got) => panic!("{what}: native {want:?} but xla {got:?}"),
            }
        }
    }
    seen
}

/// A recurrence along `j` over lanes `i`: a branch on the base case, a
/// branch inside the recurrence, a state read and a const-array read at lane-
/// and step-dependent positions, a lag of 2, and faults (an out-of-range
/// const read, a division by zero) only where not taken.
#[test]
fn lanes_branches_lagged_reads_and_untaken_faults() {
    if !available() {
        return;
    }
    let ni = 5;
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "+",
                vec![
                    op(
                        "*",
                        vec![
                            json!(0.5),
                            op(
                                "ifelse",
                                vec![
                                    op(">", vec![prev(), json!(0.0)]),
                                    prev(),
                                    op("sin", vec![prev()]),
                                ],
                            ),
                        ],
                    ),
                    op(
                        "+",
                        vec![
                            op(
                                "*",
                                vec![
                                    json!(0.25),
                                    ix(
                                        "u",
                                        vec![op(
                                            "max",
                                            vec![
                                                op(
                                                    "-",
                                                    vec![
                                                        op("-", vec![json!(ni + 1), json!("i")]),
                                                        json!("j"),
                                                    ],
                                                ),
                                                json!(1),
                                            ],
                                        )],
                                    ),
                                ],
                            ),
                            op(
                                "+",
                                vec![
                                    op(
                                        "*",
                                        vec![
                                            json!(0.125),
                                            idx(
                                                c3(),
                                                &[op(
                                                    "min",
                                                    vec![
                                                        op("+", vec![json!("i"), json!("j")]),
                                                        json!(3),
                                                    ],
                                                )],
                                            ),
                                        ],
                                    ),
                                    op(
                                        "+",
                                        vec![
                                            op(
                                                "ifelse",
                                                vec![
                                                    op(
                                                        "and",
                                                        vec![
                                                            op(">", vec![json!("i"), json!(2)]),
                                                            op(">", vec![json!("j"), json!(2)]),
                                                        ],
                                                    ),
                                                    op(
                                                        "*",
                                                        vec![
                                                            json!(0.0625),
                                                            r_at(
                                                                json!("i"),
                                                                op("-", vec![json!("j"), json!(2)]),
                                                            ),
                                                        ],
                                                    ),
                                                    json!(0.0),
                                                ],
                                            ),
                                            op(
                                                "+",
                                                vec![
                                                    op(
                                                        "ifelse",
                                                        vec![
                                                            op("<=", vec![json!("i"), json!(3)]),
                                                            idx(c3(), &[json!("i")]),
                                                            json!(0.25),
                                                        ],
                                                    ),
                                                    op(
                                                        "ifelse",
                                                        vec![
                                                            op("==", vec![json!("i"), json!(3)]),
                                                            json!(0.0),
                                                            op(
                                                                "/",
                                                                vec![
                                                                    json!(1.0),
                                                                    op(
                                                                        "-",
                                                                        vec![json!("i"), json!(3)],
                                                                    ),
                                                                ],
                                                            ),
                                                        ],
                                                    ),
                                                ],
                                            ),
                                        ],
                                    ),
                                ],
                            ),
                        ],
                    ),
                ],
            ),
        ],
    );
    let (native, xla) = programs(lane_doc(ni, 7, body));
    let seen = agree(&native, &xla, 6, -2.0, 2.0);
    assert_eq!(seen.faults, 0, "nothing faults: {seen:?}");
}

/// A const-array read past the end that IS taken, on some lanes at some
/// steps depending on the state: the first faulting cell in sweep order
/// latches, with the tape's message.
#[test]
fn a_taken_fault_is_the_tapes_first_fault() {
    if !available() {
        return;
    }
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "ifelse",
                vec![
                    op(">", vec![prev(), json!(1.0)]),
                    idx(c3(), &[op("+", vec![json!("i"), json!(1)])]),
                    op("+", vec![op("*", vec![json!(0.9), prev()]), json!(0.3)]),
                ],
            ),
        ],
    );
    let (native, xla) = programs(lane_doc(4, 6, body));
    let seen = agree(&native, &xla, 10, -2.0, 2.0);
    assert!(seen.faults > 0, "some seed must fault: {seen:?}");
    assert!(seen.ok > 0, "some seed must not fault: {seen:?}");
}

/// A self-read of the previous step with no base case, on the lanes where a
/// state-dependent condition holds: at the first step it names a cell outside
/// the frame, the tape's `E_TREEWALK_RECUR_UNAVAILABLE` at the first such
/// cell in sweep order, with its position.
#[test]
fn an_unavailable_self_read_is_the_tapes_fault() {
    if !available() {
        return;
    }
    let body = op(
        "ifelse",
        vec![
            op(">", vec![ix("u", vec![json!("i")]), json!(0.5)]),
            op("*", vec![json!(0.5), prev()]),
            op("+", vec![ix("u", vec![json!("i")]), json!("j")]),
        ],
    );
    let (native, xla) = programs(lane_doc(4, 6, body));
    let seen = agree(&native, &xla, 10, -2.0, 2.0);
    assert!(seen.faults > 0, "some seed must fault: {seen:?}");
    assert!(seen.ok > 0, "some seed must not fault: {seen:?}");
    let mut state = vec![0.0; native.n_states()];
    state[2] = 1.0;
    let err = eval(&xla, &state, 0.0).expect_err("lane 3 reads before the frame");
    let msg = err.to_string();
    assert!(
        msg.contains("E_TREEWALK_RECUR_UNAVAILABLE") && msg.contains("[3,0]"),
        "{msg}"
    );
}

/// A lag read off a state value, spelled with a contracted index `a`
/// (esm-spec §4.3.1.1): the read is `r[i, j - a]` selected where the
/// state's lag equals `a`.
#[test]
fn a_data_dependent_lag_through_a_contracted_index() {
    if !available() {
        return;
    }
    let lag = op(
        "+",
        vec![
            json!(1),
            op(
                "ifelse",
                vec![
                    op(">", vec![ix("u", vec![json!("i")]), json!(0.0)]),
                    json!(1),
                    json!(0),
                ],
            ),
        ],
    );
    let pick = json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
    "ranges": {"a": [1, 2]},
    "expr": op("ifelse", vec![
        op("==", vec![lag, json!("a")]),
        r_at(json!("i"), op("-", vec![json!("j"), json!("a")])),
        json!(0.0),
    ])});
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(2)]),
            op("*", vec![ix("u", vec![json!("i")]), json!("j")]),
            op(
                "+",
                vec![
                    op("*", vec![json!(0.5), pick]),
                    op("*", vec![json!(0.25), prev()]),
                ],
            ),
        ],
    );
    let (native, xla) = programs(lane_doc(5, 8, body));
    let seen = agree(&native, &xla, 6, -2.0, 2.0);
    assert_eq!(seen.faults, 0, "{seen:?}");
}

/// A frame of three axes with the recurrence on the middle one: the lanes
/// span the first and the last axis.
#[test]
fn a_three_axis_frame() {
    if !available() {
        return;
    }
    let rv = |a: Value, b: Value, c: Value| ix("r", vec![a, b, c]);
    let jm1 = op("-", vec![json!("j"), json!(1)]);
    let body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            op("*", vec![ix("u", vec![json!("i")]), json!("k")]),
            op(
                "+",
                vec![
                    op(
                        "*",
                        vec![json!(0.5), rv(json!("i"), jm1.clone(), json!("k"))],
                    ),
                    op(
                        "*",
                        vec![
                            op("*", vec![json!(0.1), json!("k")]),
                            op("sin", vec![rv(json!("i"), jm1, json!("k"))]),
                        ],
                    ),
                ],
            ),
        ],
    );
    let (native, xla) = programs(three_axis_doc(3, 5, 4, body));
    let seen = agree(&native, &xla, 4, -2.0, 2.0);
    assert_eq!(seen.faults, 0, "{seen:?}");
}

/// A recurrence group (esm-spec §4.3.1.2): `b` reads `a` at the same cell,
/// so the stacked frame's member axis is read within a step and is walked
/// serially (unrolled); the lanes keep `i`.
#[test]
fn a_recurrence_group_walks_its_member_axis() {
    if !available() {
        return;
    }
    let (ni, n) = (4, 6);
    let a_body = op(
        "ifelse",
        vec![
            op("<=", vec![json!("j"), json!(1)]),
            ix("u", vec![json!("i")]),
            op(
                "+",
                vec![
                    op(
                        "*",
                        vec![
                            json!(0.5),
                            ix("b", vec![json!("i"), op("-", vec![json!("j"), json!(1)])]),
                        ],
                    ),
                    op("*", vec![json!(0.1), json!("i")]),
                ],
            ),
        ],
    );
    let b_body = op(
        "+",
        vec![
            op(
                "*",
                vec![json!(0.75), ix("a", vec![json!("i"), json!("j")])],
            ),
            op("*", vec![json!(0.01), json!("j")]),
        ],
    );
    let member = |v: &str, body: Value| {
        json!({"lhs": v, "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"],
            "ranges": {"i": [1, ni], "j": [1, n]}, "expr": body}})
    };
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "xla_sweep_group"},
        "models": {"M": {
            "variables": {
                "u": {"type": "unknown", "shape": ["i"]},
                "a": {"type": "unknown", "shape": ["i", "j"]},
                "b": {"type": "unknown", "shape": ["i", "j"]}
            },
            "equations": [
                member("a", a_body),
                member("b", b_body),
                {
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "expr": {"op": "D", "args": [ix("u", vec![json!("i")])], "wrt": "t"},
                            "ranges": {"i": [1, ni]}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                            "ranges": {"i": [1, ni]},
                            "expr": op("*", vec![json!(-0.01), ix("b", vec![json!("i"), json!(n)])])}
                }
            ]
        }}
    });
    let (native, xla) = programs(doc.clone());
    let seen = agree(&native, &xla, 4, -2.0, 2.0);
    assert_eq!(seen.faults, 0, "{seen:?}");
    // Asked to unroll nothing, the emitter still unrolls the member axis.
    let was = super::xla_emit::force_no_unroll(true);
    let (native, xla) = programs(doc);
    let seen = agree(&native, &xla, 4, -2.0, 2.0);
    super::xla_emit::force_no_unroll(was);
    assert_eq!(seen.faults, 0, "{seen:?}");
}

/// A group whose members have unlike bodies: each unrolled position runs its
/// member's body, unrolled or in the loop along the recurrence axis.
#[test]
fn a_recurrence_group_with_unlike_members() {
    if !available() {
        return;
    }
    check_unlike_members(super::recurrence_group_tests::unlike_members_doc(ix(
        "u",
        vec![json!("i")],
    )));
}

/// ESM allows a lag only on j. The validator recognizes i+i-i as i, but
/// the sweep planner cannot prove that identity and keeps i serial.
#[test]
fn a_recurrence_group_with_serial_i() {
    if !available() {
        return;
    }
    let mut doc = super::recurrence_group_tests::unlike_members_doc(ix("u", vec![json!("i")]));
    let i = minus(plus(json!("i"), json!("i")), json!("i"));
    doc["models"]["M"]["equations"][3]["rhs"]["expr"] = ix("c", vec![i, json!("j")]);
    check_unlike_members(doc);
}

fn check_unlike_members(doc: Value) {
    for no_unroll in [false, true] {
        let was = super::xla_emit::force_no_unroll(no_unroll);
        let (native, xla) = programs(doc.clone());
        let seen = agree(&native, &xla, 4, -2.0, 2.0);
        super::xla_emit::force_no_unroll(was);
        assert_eq!(seen.faults, 0, "{seen:?}");
    }
}

/// The tier's two recurrence fixtures, through the `RhsProgram` route.
#[test]
fn compiled_rhs_tier_recurrence_fixtures() {
    if !available() {
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    for rel in [
        "conformance/compiled_rhs/fixtures/recurrence_ladder_rhs.esm",
        "conformance/compiled_rhs/fixtures/recurrence_thomas_rhs.esm",
    ] {
        let text = std::fs::read_to_string(root.join(rel)).expect("fixture");
        let file = crate::parse::load_string(&text).expect("fixture loads");
        let problem = esm_problem(
            &file,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                ..Default::default()
            },
        )
        .expect("fixture builds");
        let native = rhs_program(&problem).expect("native");
        let xla = rhs_program_compiled(&problem, Compiler::Xla)
            .unwrap_or_else(|e| panic!("{rel}: the xla program was refused: {e}"));
        let seen = agree(&native, &xla, 4, -1.5, 1.5);
        assert_eq!(seen.faults, 0, "{rel}: {seen:?}");
    }
}

/// `tests/fixtures/recurrence` (all but the `float32` one) through the
/// `RhsProgram` route. Each is a static document; a scalar state whose
/// tendency sums every array-valued variable is added so the right-hand side
/// runs every sweep, and its faults (`11`, `12`) latch through it.
#[test]
fn recurrence_fixtures_through_an_added_state() {
    if !available() {
        return;
    }
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/recurrence");
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("fixture dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "esm"))
        .filter(|p| !p.to_string_lossy().contains("float32"))
        .collect();
    names.sort();
    assert!(names.len() >= 16, "fixtures: {names:?}");
    let mut faulted = 0;
    for path in names {
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture")).expect("json");
        let models = doc["models"].as_object_mut().expect("models");
        assert_eq!(models.len(), 1, "{path:?}");
        let model = models.values_mut().next().expect("model");
        let mut terms = vec![json!("zz_u")];
        for (name, v) in model["variables"].as_object().expect("variables") {
            if v["type"] == "parameter" {
                continue;
            }
            let Some(shape) = v["shape"].as_array() else {
                terms.push(json!(name));
                continue;
            };
            let axes: Vec<String> = (0..shape.len()).map(|d| format!("zz_a{d}")).collect();
            let ranges: serde_json::Map<String, Value> = axes
                .iter()
                .zip(shape)
                .map(|(a, s)| (a.clone(), json!({"from": s})))
                .collect();
            let mut args = vec![json!(name)];
            args.extend(axes.iter().map(|a| json!(a)));
            terms.push(
                json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
                "ranges": ranges, "expr": {"op": "index", "args": args}}),
            );
        }
        model["variables"]["zz_u"] = json!({"type": "unknown", "default": 0.5, "units": "1"});
        let lhs = json!({"op": "D", "args": ["zz_u"], "wrt": "t"});
        let rhs = op("*", vec![json!(-1e-3), op("+", terms)]);
        model["equations"]
            .as_array_mut()
            .expect("equations")
            .push(json!({"lhs": lhs, "rhs": rhs}));
        let (native, xla) = programs(doc);
        let seen = agree(&native, &xla, 2, -1.0, 1.0);
        faulted += usize::from(seen.faults > 0);
        assert!(
            seen.faults == 0 || seen.ok == 0,
            "{path:?}: a fault independent of the state: {seen:?}"
        );
    }
    assert!(faulted >= 2, "the fail-closed fixtures fault: {faulted}");
}
