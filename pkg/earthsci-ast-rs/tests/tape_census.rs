//! The tape census (`RhsProgram::tape_census` and its cell and lane
//! counterparts): what one call of a program's tape runs, counted from its
//! instructions. The model computes, per level, `exp(x) * y` where `x > 0.5`
//! and `y ^ exponent` elsewhere, both branches for every level. The default
//! power-lowering pass rewrites the `2.5` exponent and leaves `2.25` intact.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::simulate_array::tape::CondDepends;
use earthsci_ast::{Compiler, LaneKind, ProblemOptions, RhsProgram, esm_problem, rhs_program};
use serde_json::{Value, json};

const NLEV: usize = 6;

fn doc(exponent: f64) -> Value {
    let k = json!({"k": {"from": "lev"}});
    let at = |v: &str| json!({"op": "index", "args": [v, "k"]});
    let faq = |expr: Value| json!({"op": "faq", "args": [], "output_idx": ["k"], "ranges": k, "expr": expr});
    let d = |v: &str| faq(json!({"op": "D", "args": [at(v)], "wrt": "t"}));
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "tape_census", "authors": ["test"]},
        "index_sets": {"lev": {"kind": "interval", "size": NLEV}},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 0.3},
                "y": {"type": "unknown", "units": "1", "shape": ["lev"], "default": 2.0}
            },
            "equations": [
                {"lhs": d("x"), "rhs": faq(json!({"op": "ifelse", "args": [
                    {"op": ">", "args": [at("x"), 0.5]},
                    {"op": "*", "args": [{"op": "exp", "args": [at("x")]}, at("y")]},
                    {"op": "^", "args": [at("y"), exponent]}
                ]}))},
                {"lhs": d("y"), "rhs": faq(json!({"op": "-", "args": [at("y")]}))}
            ]
        }}
    })
}

fn program() -> RhsProgram {
    build(&doc(2.25))
}

fn build(doc: &Value) -> RhsProgram {
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("builds");
    rhs_program(&prob).expect("program")
}

#[test]
fn bounds_include_a_shared_true_arm() {
    let mut d = doc(2.25);
    let shared = json!({"op": "exp", "args": [{"op": "index", "args": ["x", "k"]}]});
    let equations = d["models"]["M"]["equations"].as_array_mut().unwrap();
    for (eq, var) in equations.iter_mut().zip(["x", "y"]) {
        eq["rhs"] = json!({
            "op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": {"from": "lev"}},
            "expr": {"op": "ifelse", "args": [
                {"op": ">", "args": [{"op": "index", "args": [var, "k"]}, 0.5]},
                shared, 0.0
            ]}
        });
    }
    let c = build(&d).tape_census().unwrap();
    assert_eq!(c.exp, NLEV as u64, "both selects share the exponential");
    assert_eq!(c.discarded_min, 0);
    assert_eq!(c.discarded_max, c.exp);
    let rhs = &mut d["models"]["M"]["equations"][0]["rhs"]["expr"];
    *rhs = json!({"op": "+", "args": [rhs.take(), shared]});
    let c = build(&d).tape_census().unwrap();
    assert_eq!(
        c.discarded_max, 0,
        "a direct use always needs the exponential"
    );
}

#[test]
fn scalar_jump_outputs_keep_both_arms_live() {
    let d = json!({
        "esm": "2.0.0", "metadata": {"name": "scalar branches", "authors": ["test"]},
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "default": 1.0},
                "y": {"type": "unknown", "default": 2.0}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": {
                    "op": "ifelse", "args": [
                        {"op": ">", "args": ["x", 0.0]},
                        {"op": "+", "args": [{"op": "*", "args": [{"op": "exp", "args": ["x"]}, "y"]}, "x"]},
                        {"op": "log", "args": ["y"]}
                    ]
                }},
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": 0.0}
            ]
        }}
    });
    let c = build(&d).tape_census().unwrap();
    assert_eq!(c.jumps, 1);
    assert_eq!(c.behind_jumps, 4);
    assert_eq!(c.unused, 0);
}

fn eval(prog: &RhsProgram, u: &[f64]) -> Vec<f64> {
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let mut du = vec![f64::NAN; u.len()];
    let mut ws = prog.new_workspace();
    prog.eval_into(u, &[], &p, 0.0, &prog.default_forcing(), &mut du, &mut ws)
        .expect("eval");
    du
}

#[test]
fn whole_domain_census_counts_both_branches_and_bounds_the_discarded_one() {
    let prog = program();
    let c = prog.tape_census().expect("a native program has a census");
    let n = NLEV as u64;
    assert_eq!(c.selects, n);
    assert_eq!(c.exp, n);
    assert_eq!(c.pow, n);
    assert_eq!(c.log, 0);
    assert!(c.dispatches > 0);
    assert_eq!(
        c.dispatches,
        c.instructions.values().sum::<u64>(),
        "every dispatch has a kind"
    );
    assert_eq!(c.arithmetic, c.operations.values().sum::<u64>());
    // An element discards the `^` (one operation) where `x > 0.5`, and the
    // `exp` and its product (two) elsewhere.
    assert_eq!(c.discarded_min, n);
    assert_eq!(c.discarded_max, 2 * n);
    assert_eq!(c.under_select, 3 * n);
    assert_eq!(c.unused, 0);
    assert_eq!(c.jumps, 0);
}

#[test]
fn cell_and_lane_census_count_their_capacity() {
    let sets = vec!["lev".to_string()];
    for (exponent, powers_per_cell, roots_per_cell) in [(2.25, 1, 0), (2.5, 0, 1)] {
        let prog = build(&doc(exponent));
        for cap in [1usize, 4] {
            let cells = prog.cell_program(&sets, cap).expect("cell program");
            let lanes = prog
                .lanes(LaneKind::Columns { sets: sets.clone() }, cap)
                .expect("lane program");
            for c in [cells.tape_census(), lanes.tape_census()] {
                assert_eq!(c.pow, powers_per_cell * cap as u64);
                assert_eq!(
                    c.operations.get("Sqrt").copied().unwrap_or(0),
                    roots_per_cell * cap as u64
                );
                assert_eq!(c.exp, cap as u64);
                assert_eq!(c.selects, cap as u64);
            }
        }
    }
}

#[test]
fn a_census_changes_no_result() {
    let prog = program();
    let u: Vec<f64> = (0..2 * NLEV).map(|k| 0.2 + 0.13 * k as f64).collect();
    let before = eval(&prog, &u);
    let _ = prog.tape_census();
    let _ = prog
        .cell_program(&["lev".to_string()], 3)
        .expect("cell program")
        .tape_census();
    let after = eval(&prog, &u);
    assert_eq!(
        before.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        after.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
    );
}

/// Per level: `ifelse(x > 0.5, ifelse(y > 1, exp(x) * y, sqrt(y)), y ^ 2.25)`.
fn nested() -> Value {
    let mut d = doc(2.25);
    let at = |v: &str| json!({"op": "index", "args": [v, "k"]});
    d["models"]["M"]["equations"][0]["rhs"]["expr"] = json!({"op": "ifelse", "args": [
        {"op": ">", "args": [at("x"), 0.5]},
        {"op": "ifelse", "args": [
            {"op": ">", "args": [at("y"), 1.0]},
            {"op": "*", "args": [{"op": "exp", "args": [at("x")]}, at("y")]},
            {"op": "sqrt", "args": [at("y")]}
        ]},
        {"op": "^", "args": [at("y"), 2.25]}
    ]});
    d
}

fn build_passes(doc: &Value, passes: &str) -> RhsProgram {
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            passes: passes.parse().expect("switches"),
            ..Default::default()
        },
    )
    .expect("builds");
    rhs_program(&prob).expect("program")
}

#[test]
fn select_census_counts_the_branches_each_cell_throws_away() {
    let prog = build_passes(&nested(), "fuse=off,reroll=off,taken_branch=off");
    let sets = vec!["lev".to_string()];
    let cells = prog.cell_program(&sets, 1).expect("cell program");
    let plain = rhs_program(
        &esm_problem(
            &nested(),
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                ..Default::default()
            },
        )
        .unwrap(),
    )
    .unwrap()
    .cell_program(&sets, 1)
    .unwrap();
    // Per level (x, y): the outer select false (the inner select, its
    // comparison `y > 1`, `exp`, `*` and `sqrt` thrown away: 5), true with `y > 1` (`^` and `sqrt`: 2),
    // true with `y <= 1` (`^`, `exp` and `*`: 3). At level 4 the thrown
    // `exp` is infinite, at level 5 every thrown value is NaN.
    let xs = [0.3, 0.8, 0.8, 800.0, f64::NAN, 0.7];
    let ys = [2.0, 2.0, 0.5, 0.5, 4.0, 3.0];
    let thrown = [5.0, 2.0, 3.0, 3.0, 5.0, 2.0];
    let mut u: Vec<f64> = xs.to_vec();
    u.extend(ys);
    let p = prog.parameter_vector(&Default::default()).unwrap();
    let forcing = prog.default_forcing();
    let mut ws = cells.new_workspace();
    let mut pws = plain.new_workspace();
    for k in 0..NLEV {
        let cell = [k as i32 + 1];
        let mut du = vec![f64::NAN; u.len()];
        let c = cells
            .select_census(&u, &[], &p, 0.0, &forcing, &cell, &mut du, &mut ws)
            .expect("census");
        assert_eq!(c.selects.len(), 2, "two selects, both observed");
        assert!(c.selects.iter().all(|s| s.pc.is_some()));
        assert_eq!(c.branches.len(), 4);
        assert_eq!(c.unobserved(), 0);
        assert_eq!(c.costly, [1, 1, 0], "one `pow`, one `exp`");
        // The inner select's branches lie in the outer true branch.
        let outer_true = c
            .branches
            .iter()
            .position(|b| b.parent.is_none() && b.when_true)
            .unwrap();
        assert_eq!(
            c.branches[outer_true].arithmetic, 2,
            "the inner select and its comparison"
        );
        assert_eq!(
            c.branches
                .iter()
                .filter(|b| b.parent == Some(outer_true))
                .count(),
            2
        );
        assert_eq!(c.discarded(), thrown[k], "level {}", k + 1);
        let outer = &c.selects[c.branches[outer_true].select];
        assert_eq!(outer.taken_true, Some(u64::from(xs[k] > 0.5)));
        // The probe changes no value: the same bits as the default build.
        let mut plain_du = vec![f64::NAN; u.len()];
        plain
            .eval_cells_into(&u, &[], &p, 0.0, &forcing, &cell, &mut plain_du, &mut pws)
            .unwrap();
        assert_eq!(du[k].to_bits(), plain_du[k].to_bits(), "level {}", k + 1);
        assert!(
            du[k].is_finite(),
            "a NaN or infinity thrown away is not seen"
        );
    }
    // Fused selects are not instructions of their own: not observed.
    let fused = build_passes(&nested(), "taken_branch=off")
        .cell_program(&sets, 1)
        .unwrap();
    let mut fws = fused.new_workspace();
    let c = fused
        .select_census(
            &u,
            &[],
            &p,
            0.0,
            &forcing,
            &[1],
            &mut vec![0.0; u.len()],
            &mut fws,
        )
        .unwrap();
    assert!(c.selects.iter().all(|s| s.pc.is_none()));
    assert_eq!(c.discarded(), 0.0);
    assert!(c.unobserved() > 0);
}

/// Per level: three selects, on the state (`x > 0.5`), on an array
/// parameter read at run time (`w > 1`) and on the level's index (`k > 3`).
fn three_conditions() -> Value {
    let mut d = doc(2.25);
    let at = |v: &str| json!({"op": "index", "args": [v, "k"]});
    d["models"]["M"]["variables"]["w"] = json!({
        "type": "parameter", "units": "1", "shape": ["lev"],
        "default": [0.5, 2.0, 0.5, 2.0, 0.5, 2.0]
    });
    let pick = |cond: Value| {
        json!({"op": "ifelse", "args": [
            cond,
            {"op": "*", "args": [{"op": "exp", "args": [at("x")]}, at("y")]},
            {"op": "^", "args": [at("y"), 2.25]}
        ]})
    };
    d["models"]["M"]["equations"][0]["rhs"]["expr"] = json!({"op": "+", "args": [
        {"op": "+", "args": [
            pick(json!({"op": ">", "args": [at("x"), 0.5]})),
            pick(json!({"op": ">", "args": [at("w"), 1.0]}))
        ]},
        pick(json!({"op": ">", "args": ["k", 3]}))
    ]});
    d
}

#[test]
fn select_census_classes_each_condition_by_what_it_depends_on() {
    let prob = esm_problem(
        &three_conditions(),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            passes: "fuse=off,reroll=off,taken_branch=off".parse().unwrap(),
            runtime_array_parameters: true.into(),
            ..Default::default()
        },
    )
    .expect("builds");
    let prog = rhs_program(&prob).expect("program");
    let cells = prog
        .cell_program(&["lev".to_string()], 1)
        .expect("cell program");
    let mut u = vec![0.8; NLEV];
    u.extend([2.0; NLEV]);
    let p = prog.parameter_vector(&Default::default()).unwrap();
    let forcing = prog.default_forcing();
    let mut ws = cells.new_workspace();
    let mut du = vec![0.0; u.len()];
    let c = cells
        .select_census(&u, &[], &p, 0.0, &forcing, &[2], &mut du, &mut ws)
        .expect("census");
    let mut classes: Vec<CondDepends> = c.selects.iter().map(|s| s.depends).collect();
    classes.sort();
    assert_eq!(
        classes,
        [
            CondDepends::Constant,
            CondDepends::Parameter,
            CondDepends::State
        ],
        "{:?}",
        c.selects
    );
    let by_class: f64 = [
        CondDepends::Constant,
        CondDepends::Parameter,
        CondDepends::State,
    ]
    .into_iter()
    .map(|d| c.discarded_by(d))
    .sum();
    assert_eq!(by_class, c.discarded());
    // At level 2 each select takes its true operand (`x > 0.5`, `w = 2`)
    // except the index one (`2 > 3` is false): each throws one branch away.
    for d in [
        CondDepends::Constant,
        CondDepends::Parameter,
        CondDepends::State,
    ] {
        assert!(c.discarded_by(d) > 0.0, "{d:?}");
    }
    assert!(c.selects.iter().all(|s| s.rule.is_some()));
}

fn column_select(cond: Value, operand: Value) -> Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "select over a column reduction", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": 3},
            "col": {"kind": "interval", "size": 2}
        },
        "models": {"M": {
            "variables": {
                "x": {"type": "unknown", "units": "1", "shape": ["lev", "col"], "default": 1.0},
                "choose": {"type": "parameter", "units": "1", "default": 1.0}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["k", "c"],
                    "ranges": {"k": {"from": "lev"}, "c": {"from": "col"}},
                    "expr": {"op": "D", "wrt": "t", "args": [{"op": "index", "args": ["x", "k", "c"]}]}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["k", "c"],
                    "ranges": {"k": {"from": "lev"}, "c": {"from": "col"}},
                    "expr": {"op": "ifelse", "args": [cond, operand, 0.0]}}
            }]
        }}
    })
}

fn column_sum(op: &str) -> Value {
    json!({"op": "faq", "args": [], "output_idx": [], "reduce": "+",
        "ranges": {"j": {"from": "lev"}},
        "expr": {"op": op, "args": [{"op": "index", "args": ["x", "j", "c"]}]}})
}

fn column_census(d: &Value, u: &[f64; 6]) -> earthsci_ast::simulate_array::tape::SelectCensus {
    let prog = build_passes(d, "fuse=off,reroll=off,taken_branch=off");
    let cp = prog.cell_program(&["col".into()], 1).unwrap();
    let p = prog.parameter_vector(&Default::default()).unwrap();
    let mut du = [0.0; 6];
    cp.select_census(
        u,
        &[],
        &p,
        0.0,
        &prog.default_forcing(),
        &[1],
        &mut du,
        &mut cp.new_workspace(),
    )
    .unwrap()
}

#[test]
fn select_census_does_not_apply_a_level_mask_through_a_reduction() {
    let positive = json!({"op": ">", "args": [{"op": "index", "args": ["x", "k", "c"]}, 0.0]});
    let d = column_select(positive, column_sum("exp"));
    let c = column_census(&d, &[1.0, -1.0, -2.0, 0.0, 0.0, 0.0]);
    let branch = c.branches.iter().find(|b| b.costly[1] > 0).unwrap();
    assert_eq!(branch.costly[1], 3);
    assert_eq!(branch.unmapped_costly[1], 3);
    assert_eq!(c.selects[branch.select].taken_true, Some(1));
    // The exponentials reach the select through the sum: one element takes
    // the branch, so none of them is counted as thrown away.
    assert_eq!(branch.unmapped, branch.arithmetic);
    assert_eq!(branch.any_live, Some(true));
    assert_eq!(c.discarded(), 0.0);
}

#[test]
fn select_census_omits_unobserved_jump_work_from_discarded_operand() {
    let positive = json!({"op": ">", "args": [{"op": "index", "args": ["x", "k", "c"]}, 0.0]});
    let jump = json!({"op": "ifelse", "args": ["choose", column_sum("exp"), column_sum("cos")]});
    let addition = json!({"op": "+", "args": [jump, {"op": "index", "args": ["x", "k", "c"]}]});
    let d = column_select(positive, addition);
    let c = column_census(&d, &[-1.0, -2.0, -3.0, 0.0, 0.0, 0.0]);
    assert_eq!(c.costly[1], 3, "the static count still includes the jump");
    assert_eq!(c.selects[0].taken_true, Some(0));
    assert_eq!(
        c.discarded(),
        3.0,
        "only the additions are guaranteed to run"
    );
}

#[test]
fn select_census_joins_state_dependency_from_a_jumps_true_arm() {
    let sum = column_sum("exp");
    let threshold = json!({"op": "ifelse", "args": [
        "choose", {"op": "sqrt", "args": [sum]}, 1.0
    ]});
    let d = column_select(
        json!({"op": "<", "args": ["k", threshold]}),
        column_sum("cos"),
    );
    let c = column_census(&d, &[1.0, -1.0, -2.0, 0.0, 0.0, 0.0]);
    assert_eq!(c.selects.len(), 1, "the scalar ifelse lowered to a jump");
    assert_eq!(c.selects[0].taken_true, Some(1));
    assert_eq!(c.selects[0].depends, CondDepends::State);
}

#[test]
fn select_census_tracks_a_direct_parameter_subscript() {
    let lookup = json!({"op": "index", "args": ["table", "k", "choose"]});
    let mut d = column_select(json!({"op": ">", "args": [lookup, 0.0]}), column_sum("exp"));
    let model = &mut d["models"]["M"];
    model["variables"]["table"] = json!({"type": "unknown", "units": "1", "shape": ["lev", "col"]});
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": "table", "rhs": {"op": "const", "args": [], "value": [[1, -1], [-1, 1], [-1, 1]]}
    }));
    let c = column_census(&d, &[1.0, -1.0, -2.0, 0.0, 0.0, 0.0]);
    assert_eq!(c.selects[0].taken_true, Some(1));
    assert_eq!(c.selects[0].depends, CondDepends::Parameter);
}

#[test]
fn select_census_requires_one_full_batch() {
    let prog = build_passes(&doc(2.25), "fuse=off,reroll=off,taken_branch=off");
    let cp = prog.cell_program(&["lev".into()], 8).unwrap();
    let u = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0];
    let p = prog.parameter_vector(&Default::default()).unwrap();
    let forcing = prog.default_forcing();
    let mut du = [0.0; 12];
    let mut ws = cp.new_workspace();
    for cells in [[1, 2], [2, 1]] {
        let err = cp
            .select_census(&u, &[], &p, 0.0, &forcing, &cells, &mut du, &mut ws)
            .unwrap_err();
        assert!(err.to_string().contains("one full batch"));
    }
    assert_eq!(du, [0.0; 12]);
    let c = cp
        .select_census(
            &u,
            &[],
            &p,
            0.0,
            &forcing,
            &[1, 2, 1, 2, 1, 2, 1, 2],
            &mut du,
            &mut ws,
        )
        .unwrap();
    assert_eq!(c.selects[0].elements, 8);
    assert_eq!(c.selects[0].taken_true, Some(4));
}
