//! Range-restricted right-hand sides (API_SPEC §5.8) beyond the conformance
//! manifest: the compiler gate, `Send + Sync`, a steady call that allocates
//! nothing, and a tile whose cost does not grow with the domain.

#![cfg(not(target_arch = "wasm32"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use earthsci_ast::{
    AxisCut, Compiler, Decomposition, LaneKind, LaneProgram, PassSwitches, ProblemOptions,
    RhsError, RhsProgram, RhsSelection, SimulateError, TermOrigin, TileBox, TileProgram,
    esm_problem, rhs_program,
};
use serde_json::json;

struct Counting;

thread_local! {
    /// Allocations made by this thread (tests run on several threads).
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static LARGE_ALLOCS: Cell<usize> = const { Cell::new(0) };
}

const MASK_SIZE: usize = 1024;

fn count(bytes: usize) {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
    if bytes >= MASK_SIZE * size_of::<f64>() {
        let _ = LARGE_ALLOCS.try_with(|c| c.set(c.get() + 1));
    }
}

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count(n);
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// A 1-D three-point stencil on `n` cells with a one-sided last cell.
fn stencil(n: i64) -> serde_json::Value {
    let idx = |e: serde_json::Value| json!({"op": "index", "args": ["u", e]});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "stencil", "authors": ["test"]},
        "index_sets": {"x": {"kind": "interval", "size": n}},
        "models": {"S": {
            "variables": {
                "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                "kappa": {"type": "parameter", "units": "1", "default": 0.5}
            },
            "equations": [{
                "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "D", "args": [idx(json!("i"))], "wrt": "t"}},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "x"}},
                        "expr": {"op": "*", "args": ["kappa", {"op": "index", "args": [
                            {"op": "makearray", "args": [], "regions": [[[1, n]], [[n, n]]], "values": [
                                {"op": "+", "args": [idx(json!({"op": "-", "args": ["i", 1]})),
                                    {"op": "*", "args": [-2, idx(json!("i"))]},
                                    idx(json!({"op": "+", "args": ["i", 1]}))]},
                                {"op": "-", "args": [idx(json!({"op": "-", "args": ["i", 1]})), idx(json!("i"))]}
                            ]}, "i"]}]}}
            }]
        }}
    })
}

fn program(doc: &serde_json::Value, compiler: Compiler) -> RhsProgram {
    let prob = esm_problem(
        doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            ..Default::default()
        },
    )
    .expect("builds");
    rhs_program(&prob).expect("program")
}

fn dec() -> Decomposition {
    Decomposition {
        axes: vec![AxisCut {
            index_set: "x".to_string(),
            period: None,
        }],
        faces: Vec::new(),
    }
}

fn tile_box(owned: (i64, i64), storage: (i64, i64)) -> TileBox {
    TileBox {
        owned: vec![("x".to_string(), owned.0..=owned.1)],
        storage: vec![("x".to_string(), storage.0..=storage.1)],
    }
}

fn unavailable<T: std::fmt::Debug>(r: Result<T, SimulateError>, call: &str) {
    match r {
        Err(SimulateError::CompilerUnavailable { details, .. }) => {
            assert!(details.contains(call), "{details}")
        }
        other => panic!("{call}: expected compiler_unavailable, got {other:?}"),
    }
}

#[test]
fn restrictions_need_the_native_compiler() {
    let prog = program(&stencil(8), Compiler::Interpreter);
    let op = prog
        .select(&RhsSelection::default())
        .expect("select works on any program");
    unavailable(op.halo(&dec()), "halo");
    unavailable(op.tile(&dec(), &tile_box((1, 4), (0, 5))), "tile");
    unavailable(
        op.lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            4,
        ),
        "lanes",
    );
}

#[test]
fn tile_and_lane_programs_are_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<TileProgram>();
    check::<LaneProgram>();
}

#[test]
fn a_steady_tile_call_allocates_nothing() {
    let prog = program(&stencil(64), Compiler::Native);
    let tile = prog
        .tile(&dec(), &tile_box((17, 32), (16, 33)))
        .expect("tile");
    let lay = tile.layout();
    let u = vec![1.25; lay.u_len];
    let aux = vec![0.0; lay.aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut du = vec![f64::NAN; lay.u_len];
    let mut ws = tile.new_workspace();
    for _ in 0..3 {
        tile.eval_into(&u, &aux, &p, 0.0, &fs, &mut du, &mut ws)
            .expect("eval");
    }
    let before = allocs();
    for _ in 0..10 {
        tile.eval_into(&u, &aux, &p, 0.0, &fs, &mut du, &mut ws)
            .expect("eval");
    }
    assert_eq!(allocs() - before, 0, "a warm tile call allocated");
}

#[test]
fn share_build_rejects_per_lane_grid_divisors_at_any_grid_size() {
    let mut doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/range_restricted_rhs/fixtures/lanes_shares_operators.esm"
    ))
    .unwrap();
    doc["models"]
        .as_object_mut()
        .unwrap()
        .retain(|n, _| n == "Grid" || n == "varying_divisor");
    for (n, partial, shifted) in [
        (4, false, false),
        (4096, false, false),
        (5, true, false),
        (4096, true, false),
        (5, true, true),
    ] {
        doc["index_sets"]["lon"]["size"] = json!(n);
        if partial {
            // Neither literal range has the length of either lane axis.
            doc["models"]["varying_divisor"]["equations"][0]["rhs"]["args"][1]["ranges"] =
                json!({"i":[1,n-1], "j":[1,2]});
        }
        if shifted {
            let divisor = &mut doc["models"]["varying_divisor"]["equations"][0]["rhs"]["args"][1];
            divisor["ranges"] = json!({"i":[1,n-1]});
            divisor["expr"]["args"][0]["args"][1]["args"] =
                json!(["p", {"op":"+","args":["i",1]}, 1]);
        }
        let prog = program(&doc, Compiler::Native);
        let kind = LaneKind::Cells {
            sets: vec!["lon".into(), "lat".into()],
        };
        let Err(SimulateError::RangeRestriction { code, message }) =
            prog.lanes_with_shares(kind, 4)
        else {
            panic!("accepted per-lane grid work at size {n}")
        };
        assert_eq!(code, "range_box_invalid");
        assert!(message.contains("divisor"), "{message}");
    }
}

#[test]
fn share_build_keeps_reused_totals_linear() {
    fn cost(depth: usize) -> usize {
        let mut doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/conformance/range_restricted_rhs/fixtures/lanes_shares.esm"
        ))
        .unwrap();
        let m = &mut doc["models"]["Shares"];
        let mut last = "double8".to_string();
        for k in 9..=depth {
            let name = format!("double{k}");
            m["variables"][&name] = json!({"type":"unknown","units":"1"});
            m["equations"].as_array_mut().unwrap().push(json!({
                "lhs":name,"rhs":{"op":"+","args":[last,last]}
            }));
            last = name;
        }
        for eq in m["equations"].as_array_mut().unwrap() {
            if eq["lhs"]["args"][0] == "through_observed" {
                eq["rhs"]["args"][1] = json!(last);
            }
        }
        let prog = program(&doc, Compiler::Native);
        let kind = LaneKind::Cells {
            sets: vec!["lon".into(), "lat".into()],
        };
        let before = allocs();
        prog.lanes_with_shares(kind, 4).unwrap();
        allocs() - before
    }
    assert!(cost(14) < 3 * cost(8));
}

#[test]
fn repeated_scalar_reads_walk_the_observed_chain_once() {
    fn cost(n: usize) -> usize {
        let mut doc = json!({
            "esm": "2.0.0",
            "metadata": {"name":"readers", "authors":["test"]},
            "index_sets":{"x":{"kind":"interval","size":4}},
            "models":{"M":{
                "variables":{"w":{"type":"unknown","units":"1","default":1.0}},
                "equations":[{"lhs":{"op":"D","args":["w"],"wrt":"t"},"rhs":0}]
            }}
        });
        let m = &mut doc["models"]["M"];
        let mut prev = "w".to_string();
        for k in 0..n {
            let name = format!("a{k}");
            m["variables"][&name] = json!({"type":"unknown","units":"1"});
            m["equations"].as_array_mut().unwrap().push(json!({
                "lhs":name,"rhs":{"op":"+","args":[prev,1]}
            }));
            prev = name;
        }
        for k in 0..n {
            let name = format!("u{k}");
            m["variables"][&name] =
                json!({"type":"unknown","units":"1","shape":["x"],"default":1.0});
            m["equations"].as_array_mut().unwrap().push(json!({
                "lhs":{"op":"faq","args":[],"output_idx":["i"],"ranges":{"i":{"from":"x"}},
                       "expr":{"op":"D","wrt":"t","args":[{"op":"index","args":[name,"i"]}]}},
                "rhs":{"op":"faq","args":[],"output_idx":["i"],"ranges":{"i":{"from":"x"}},"expr":prev}
            }));
        }
        let prog = program(&doc, Compiler::Native);
        let before = allocs();
        let lanes = prog
            .lanes_with_shares(
                LaneKind::Cells {
                    sets: vec!["x".into()],
                },
                4,
            )
            .unwrap();
        assert!(lanes.layout().u.iter().any(|b| b.name == "M.w"));
        allocs() - before
    }
    let small = cost(32);
    let large = cost(128);
    assert!(
        large < 7 * small,
        "allocations grew from {small} to {large}"
    );
}

#[test]
fn a_steady_call_of_lanes_with_shares_allocates_nothing() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/range_restricted_rhs/fixtures/lanes_shares_own_axes.esm");
    let doc = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let prog = program(&doc, Compiler::Native);
    let kind = LaneKind::Cells {
        sets: vec!["lon".into(), "lat".into()],
    };
    let lanes = prog.lanes_with_shares(kind, 9).expect("lanes");
    let lay = lanes.layout();
    let (u, aux) = (vec![1.25; lay.u_len], vec![1.0; lay.aux_len]);
    let cells: Vec<i32> = (0..9).flat_map(|c| [c % 3 + 1, c / 3 + 1]).collect();
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut du = vec![f64::NAN; lay.u_len];
    let mut ws = lanes.new_workspace();
    let mut before = 0;
    for call in 0..13 {
        if call == 3 {
            before = allocs();
        }
        lanes
            .eval_into(&u, &aux, &p, 0.0, &fs, &cells, 9, &mut du, &mut ws)
            .expect("eval");
    }
    assert_eq!(allocs() - before, 0, "a warm call of share lanes allocated");
    assert!(du.iter().all(|x| x.is_finite()));
}

#[test]
fn the_interpreter_does_not_allocate_a_dense_makearray_mask_per_cell() {
    let mut doc = stencil(MASK_SIZE as i64);
    doc["models"]["S"]["equations"][0]["rhs"]["expr"] = json!({"op": "index", "args": [
        {"op": "makearray", "args": [], "regions": [[[MASK_SIZE, MASK_SIZE]]],
         "values": [ix("u", vec![json!("i")])]},
        "i"
    ]});
    let prog = program(&doc, Compiler::Interpreter);
    let u = vec![5.0; MASK_SIZE];
    let before = LARGE_ALLOCS.with(Cell::get);
    let du = whole_du(&prog, &u, &[]);
    assert!(LARGE_ALLOCS.with(Cell::get) - before < 32);
    assert!(du[..MASK_SIZE - 1].iter().all(|&v| v == 0.0));
    assert_eq!(du[MASK_SIZE - 1], 5.0);
}

#[test]
fn a_one_cell_boundary_tile_reads_the_makearray_zero_ghost() {
    let mut doc = stencil(8);
    doc["models"]["S"]["equations"][0]["rhs"]["expr"] = json!({"op": "index", "args": [
        {"op": "makearray", "args": [], "regions": [[[1, 8]]], "values": [5]},
        {"op": "-", "args": ["i", 1]}
    ]});
    let prog = program(&doc, Compiler::Native);
    let tile = prog
        .tile(&dec(), &tile_box((1, 1), (1, 1)))
        .expect("boundary tile");
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let mut du = [f64::NAN];
    tile.eval_into(
        &[1.0],
        &[],
        &p,
        0.0,
        &prog.default_forcing(),
        &mut du,
        &mut tile.new_workspace(),
    )
    .expect("eval");
    assert_eq!(du, [0.0]);
}

#[test]
fn a_tile_reads_only_its_storage_box() {
    // The same 16-cell owned box with a one-cell halo, in a domain of 64 and
    // one of 4096 cells: the tile's buffers, and so its call, are the
    // storage box's size whatever the domain.
    for n in [64, 4096] {
        let prog = program(&stencil(n), Compiler::Native);
        let tile = prog
            .tile(&dec(), &tile_box((17, 32), (16, 33)))
            .expect("tile");
        assert_eq!(tile.layout().u_len, 18);
        assert_eq!(tile.layout().u[0].owned, vec![(17, 32)]);
    }
}

#[test]
fn a_short_storage_box_is_refused_by_name() {
    let prog = program(&stencil(16), Compiler::Native);
    let err = prog
        .tile(&dec(), &tile_box((5, 8), (5, 9)))
        .expect_err("one cell short");
    match err {
        SimulateError::RangeRestriction { code, message } => {
            assert_eq!(code, "range_halo_insufficient");
            assert!(
                message.contains("S.u") && message.contains('x'),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Review regressions (#540).

fn ix(v: &str, subs: Vec<serde_json::Value>) -> serde_json::Value {
    let mut args = vec![json!(v)];
    args.extend(subs);
    json!({"op": "index", "args": args})
}

fn faq_eq(
    lhs: serde_json::Value,
    rhs: serde_json::Value,
    ranges: serde_json::Value,
    idx: &[&str],
) -> serde_json::Value {
    json!({
        "lhs": {"op": "faq", "args": [], "output_idx": idx, "ranges": ranges.clone(), "expr": lhs},
        "rhs": {"op": "faq", "args": [], "output_idx": idx, "ranges": ranges, "expr": rhs}
    })
}

fn d_of(e: serde_json::Value) -> serde_json::Value {
    json!({"op": "D", "args": [e], "wrt": "t"})
}

fn model(
    index_sets: serde_json::Value,
    variables: serde_json::Value,
    equations: serde_json::Value,
) -> serde_json::Value {
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "review", "authors": ["test"]},
        "index_sets": index_sets,
        "models": {"M": {"variables": variables, "equations": equations}}
    })
}

/// A state vector of distinct, irregular values.
fn varied(n: usize) -> Vec<f64> {
    (0..n)
        .map(|k| 0.5 + ((k * 7919) % 101) as f64 / 37.0)
        .collect()
}

fn whole_du(prog: &RhsProgram, u: &[f64], aux: &[f64]) -> Vec<f64> {
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut du = vec![f64::NAN; prog.layout().u_len];
    let mut ws = prog.new_workspace();
    prog.eval_into(u, aux, &p, 0.0, &fs, &mut du, &mut ws)
        .expect("whole-domain eval");
    du
}

#[test]
fn indexed_derivative_broadcasts_singleton_in_its_own_frame() {
    let mut eq = faq_eq(
        d_of(ix("w", vec![json!("i")])),
        json!("i"),
        json!({"i":[1,3]}),
        &["i"],
    );
    eq["rhs"]["ranges"]["i"] = json!([5, 5]);
    let doc = model(
        json!({"x":{"kind":"interval","size":3}}),
        json!({"w":{"type":"unknown","units":"1","shape":["x"],"default":0}}),
        json!([eq]),
    );
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        assert_eq!(whole_du(&program(&doc, compiler), &[0.0; 3], &[]), [5.0; 3]);
    }
}

#[test]
fn indexed_derivative_broadcasts_a_differently_named_axis() {
    let mut eq = faq_eq(
        d_of(ix("w", vec![json!("i"), json!("j")])),
        json!("k"),
        json!({"i": [1, 3], "j": [1, 2]}),
        &["i", "j"],
    );
    eq["rhs"]["output_idx"] = json!(["k"]);
    eq["rhs"]["ranges"] = json!({"k": [5, 7]});
    let doc = model(
        json!({"x": {"kind": "interval", "size": 3}, "y": {"kind": "interval", "size": 2}}),
        json!({"w": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 0}}),
        json!([eq]),
    );
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        assert_eq!(
            whole_du(&program(&doc, compiler), &[0.0; 6], &[]),
            [5.0, 6.0, 7.0, 5.0, 6.0, 7.0]
        );
    }
}

#[test]
fn interpreter_reuses_broadcast_faq_arrays() {
    let n = MASK_SIZE;
    for singleton in [false, true] {
        let mut eq = faq_eq(
            d_of(ix("w", vec![json!("i"), json!("j")])),
            json!("k"),
            json!({"i": [1, n], "j": [1, 2]}),
            &["i", "j"],
        );
        eq["rhs"]["output_idx"] = json!(["k"]);
        eq["rhs"]["ranges"] = json!({"k": [1, n]});
        if singleton {
            eq["rhs"]["output_idx"] = json!(["k", "l"]);
            eq["rhs"]["ranges"]["l"] = json!([1, 1]);
        }
        let doc = model(
            json!({"x": {"kind": "interval", "size": n}, "y": {"kind": "interval", "size": 2}}),
            json!({"w": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 0}}),
            json!([eq]),
        );
        let prog = program(&doc, Compiler::Interpreter);
        let u = vec![0.0; 2 * n];
        let before = LARGE_ALLOCS.with(Cell::get);
        let du = whole_du(&prog, &u, &[]);
        // Each materialization allocates at least one n-element buffer.
        assert!(LARGE_ALLOCS.with(Cell::get) - before < 32);
        for (i, value) in du.iter().enumerate() {
            assert_eq!(*value, (i % n + 1) as f64);
        }
    }
}

#[test]
fn select_follows_an_observed_defined_over_part_of_its_set() {
    // `F` is defined over `x` in two parts, `F[2:4] ~ G * u[i]` and `F[1] ~ 0`.
    let n = 4;
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "F": {"type": "unknown", "units": "1", "shape": ["x"]},
            "G": {"type": "unknown", "units": "1"}
        }),
        json!([
            {"lhs": "G", "rhs": {"op": "*", "args": [3.0, ix("u", vec![json!(2)])]}},
            faq_eq(
                ix("F", vec![json!("i")]),
                json!({"op": "*", "args": ["G", ix("u", vec![json!("i")])]}),
                json!({"i": [2, n]}),
                &["i"]
            ),
            {"lhs": ix("F", vec![json!(1)]), "rhs": 0.0},
            faq_eq(d_of(ix("u", vec![json!("i")])), ix("F", vec![json!("i")]), json!({"i": {"from": "x"}}), &["i"])
        ]),
    );
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&doc, compiler);
        let op = prog
            .select(&RhsSelection::default())
            .expect("the selection keeps both definitions of `F`");
        assert!(op.flattened().observed_variables.contains_key("M.G"));
        let definitions: Vec<_> = op
            .flattened()
            .equations
            .iter()
            .map(|eq| json!(eq.lhs))
            .collect();
        assert!(definitions.contains(&ix("M.F", vec![json!(1)])));
        assert!(
            definitions
                .iter()
                .any(|lhs| lhs["expr"] == ix("M.F", vec![json!("i")]))
        );
        let u = varied(op.layout().u_len);
        let g = 3.0 * u[1];
        let want = [0.0, g * u[1], g * u[2], g * u[3]];
        assert_eq!(whole_du(&prog, &u, &[]), want, "{compiler}");
        assert_eq!(whole_du(&op, &u, &[]), want, "{compiler}");
    }
}

#[test]
fn select_keeps_a_computed_join_key_column() {
    // `capacity[c] = Σ_k cap[k]` over the classes `k` whose id equals the
    // cell's computed `cell_class[c]`. `cell_class` is read only by the
    // `join.on` pair, a string on the clause rather than an expression
    // variable, yet the selection must keep its definition, or the build of
    // the selection has no column to match the cells against.
    let doc = model(
        json!({
            "cell": {"kind": "interval", "size": 4},
            "cls": {"kind": "interval", "size": 2}
        }),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["cell"], "default": 1.0},
            "frac": {"type": "parameter", "units": "1", "shape": ["cell"],
                     "default": [0.2, 0.7, 0.9, 0.1]},
            "cls_id": {"type": "parameter", "units": "1", "shape": ["cls"], "default": [1, 2]},
            "cap": {"type": "parameter", "units": "1", "shape": ["cls"], "default": [3.0, 5.0]},
            "cell_class": {"type": "unknown", "units": "1", "shape": ["cell"]},
            "capacity": {"type": "unknown", "units": "1", "shape": ["cell"]}
        }),
        json!([
            {"lhs": "cell_class", "rhs": {
                "op": "faq", "args": [], "output_idx": ["c"], "ranges": {"c": {"from": "cell"}},
                "expr": {"op": "ifelse", "args": [
                    {"op": ">", "args": [ix("frac", vec![json!("c")]), 0.5]}, 2, 1]}}},
            {"lhs": "capacity", "rhs": {
                "op": "faq", "args": [], "reduce": "+", "output_idx": ["c"],
                "ranges": {"c": {"from": "cell"}, "k": {"from": "cls"}},
                "join": [{"on": [["cell_class", "cls_id"]]}],
                "expr": ix("cap", vec![json!("k")])}},
            faq_eq(
                d_of(ix("u", vec![json!("c")])),
                json!({"op": "*", "args": [-1.0, ix("capacity", vec![json!("c")]),
                                            ix("u", vec![json!("c")])]}),
                json!({"c": {"from": "cell"}}),
                &["c"]
            )
        ]),
    );
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&doc, compiler);
        let op = prog
            .select(&RhsSelection::default())
            .unwrap_or_else(|e| panic!("{compiler:?}: the selection builds: {e}"));
        assert!(
            op.flattened()
                .observed_variables
                .contains_key("M.cell_class"),
            "{compiler:?}: `cell_class` is read through the join key"
        );
        let u = varied(op.layout().u_len);
        let aux = vec![0.0; op.layout().aux_len];
        let got = whole_du(&op, &u, &aux);
        let want = whole_du(&prog, &u, &aux);
        assert_eq!(
            got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "{compiler:?}"
        );
        let cap = [3.0, 5.0, 5.0, 3.0];
        for c in 0..4 {
            assert_eq!(got[c], -cap[c] * u[c], "{compiler:?}: cell {c}");
        }
    }
}

#[test]
fn select_keeps_a_computed_ragged_extent() {
    // `total[i]` sums each parent's members over the ragged set
    // `members_of_parent`, whose `offsets` is the observed `count`. A range
    // over the set names only the set, so no expression reads `count`; the
    // selection must keep it, or the selected program has no extent for the
    // set.
    let doc = model(
        json!({
            "parents": {"kind": "interval", "size": 3},
            "slots": {"kind": "interval", "size": 3},
            "flat": {"kind": "interval", "size": 6},
            "members_of_parent": {"kind": "ragged", "of": ["parents"],
                                  "offsets": "count", "values": "member"}
        }),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["parents"], "default": 1.0},
            "count": {"type": "unknown", "units": "1", "shape": ["parents"]},
            "member": {"type": "unknown", "units": "1", "shape": ["parents", "slots"]},
            "value": {"type": "unknown", "units": "1", "shape": ["flat"]},
            "total": {"type": "unknown", "units": "1", "shape": ["parents"]}
        }),
        json!([
            {"lhs": "count", "rhs": {"op": "const", "args": [], "value": [1, 2, 3]}},
            {"lhs": "member", "rhs": {"op": "const", "args": [],
                "value": [[1, 0, 0], [2, 3, 0], [4, 5, 6]]}},
            {"lhs": "value", "rhs": {"op": "const", "args": [],
                "value": [10, 20, 30, 40, 50, 60]}},
            {"lhs": "total", "rhs": {
                "op": "faq", "args": [], "semiring": "sum_product", "output_idx": ["i"],
                "ranges": {"i": {"from": "parents"},
                           "j": {"from": "members_of_parent", "of": ["i"]}},
                "expr": ix("value", vec![ix("member", vec![json!("i"), json!("j")])])}},
            faq_eq(
                d_of(ix("u", vec![json!("i")])),
                json!({"op": "*", "args": [-1.0, ix("total", vec![json!("i")]),
                                            ix("u", vec![json!("i")])]}),
                json!({"i": {"from": "parents"}}),
                &["i"]
            )
        ]),
    );
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&doc, compiler);
        let op = prog
            .select(&RhsSelection::default())
            .unwrap_or_else(|e| panic!("{compiler:?}: the selection builds: {e}"));
        assert!(
            op.flattened().observed_variables.contains_key("M.count"),
            "{compiler:?}: `count` sizes the ragged set"
        );
        let u = varied(op.layout().u_len);
        let aux = vec![0.0; op.layout().aux_len];
        let got = whole_du(&op, &u, &aux);
        let want = whole_du(&prog, &u, &aux);
        assert_eq!(
            got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "{compiler:?}"
        );
        for (i, total) in [10.0, 50.0, 150.0].into_iter().enumerate() {
            assert_eq!(got[i], -total * u[i], "{compiler:?}: parent {i}");
        }
    }
}

#[test]
fn select_follows_ranges_in_nested_operator_instances() {
    let mut doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/value_invention_geometry/fixtures/bin_skolem_count_ode.esm"
    ))
    .unwrap();
    let model = &mut doc["models"]["BinSkolemCountODE"];
    let rhs = &mut model["equations"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["rhs"];
    let call = |name| json!({"op": "apply_operator", "name": name, "args": [], "bindings": {}});
    let count = std::mem::replace(rhs, call("count_pairs"));
    model["operators"] = json!({
        "count_pairs": {"params": [], "body": call("reduce_pairs")},
        "reduce_pairs": {"params": [], "body": count}
    });
    let prog = program(&doc, Compiler::Native);
    assert_eq!(whole_du(&prog, &[0.0], &[]), [5.0]);
    let op = prog
        .select(&RhsSelection::default())
        .expect("selects the operator's range producer");
    assert_eq!(whole_du(&op, &[0.0], &[]), [5.0]);
}

#[test]
fn select_keeps_the_producer_of_a_gathered_member_factor() {
    let mut doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/conformance/static_array_semantics/fixtures/overlap_distinct_point_rect.esm"
    ))
    .unwrap();
    let model = &mut doc["models"]["Probe"];
    model["variables"]["u"] = json!({"type": "unknown", "default": 0.0, "units": "1"});
    model["equations"].as_array_mut().unwrap().push(json!({
        "lhs": d_of(json!("u")), "rhs": "member_3"
    }));
    let prog = program(&doc, Compiler::Native);
    assert_eq!(whole_du(&prog, &[0.0], &[]), [4.0]);
    let op = prog
        .select(&RhsSelection::default())
        .expect("selects the member factor's producer");
    assert_eq!(whole_du(&op, &[0.0], &[]), [4.0]);
}

#[test]
fn select_keeps_index_sets_separate_from_variables() {
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "depth", "authors": ["test"]},
        "index_sets": {"Ocean.depth": {"kind": "interval", "size": 2}},
        "models": {
            "Ocean": {
                "variables": {"surface": {"type": "unknown", "default": 1.0}, "depth": {"type": "unknown"}},
                "equations": [
                    {"lhs": d_of(json!("surface")), "rhs": 0.0},
                    {"lhs": "depth", "rhs": "surface"}
                ]
            },
            "Tracer": {
                "variables": {"u": {"type": "unknown", "shape": ["Ocean.depth"], "default": 1.0}},
                "equations": [faq_eq(
                    d_of(ix("u", vec![json!("i")])),
                    json!({"op": "-", "args": [ix("u", vec![json!("i")])]}),
                    json!({"i": {"from": "Ocean.depth"}}), &["i"]
                )]
            }
        }
    });
    let prog = program(&doc, Compiler::Native);
    let op = prog
        .select(&RhsSelection {
            writes: Some(vec!["Tracer.u".to_string()]),
            terms: Some(vec![TermOrigin::Component {
                component: "Tracer".to_string(),
            }]),
        })
        .expect("selects tracer decay");
    assert_eq!(op.layout().aux_len, 0);
    assert!(
        !op.flattened()
            .observed_variables
            .contains_key("Ocean.depth")
    );
    assert_eq!(whole_du(&op, &[2.0, 3.0], &[]), [-2.0, -3.0]);
}

#[test]
fn select_uses_the_compilers_ragged_factor_scope() {
    let mut doc = model(
        json!({
            "parents": {"kind": "interval", "size": 1},
            "slots": {"kind": "interval", "size": 2},
            "members": {"kind": "ragged", "of": ["parents"], "offsets": "count", "values": "member"}
        }),
        json!({
            "u": {"type": "unknown", "shape": ["parents"], "default": 1.0},
            "count": {"type": "parameter", "shape": ["parents"], "default": [2]},
            "member": {"type": "parameter", "shape": ["parents", "slots"], "default": [[3, 4]]}
        }),
        json!([{
            "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "parents"}},
                    "expr": d_of(ix("u", vec![json!("i")]))},
            "rhs": {"op": "faq", "args": [], "semiring": "sum_product", "output_idx": ["i"],
                   "ranges": {"i": {"from": "parents"}, "j": {"from": "members", "of": ["i"]}},
                   "expr": ix("member", vec![json!("i"), json!("j")])}
        }]),
    );
    doc["models"]["M"]["subsystems"] = json!({"Child": {
        "variables": {"w": {"type": "unknown", "default": 1.0}, "count": {"type": "unknown"}},
        "equations": [{"lhs": d_of(json!("w")), "rhs": 0.0}, {"lhs": "count", "rhs": "w"}]
    }});
    let prog = program(&doc, Compiler::Native);
    let op = prog
        .select(&RhsSelection {
            writes: Some(vec!["M.u".to_string()]),
            terms: Some(vec![TermOrigin::Component {
                component: "M".to_string(),
            }]),
        })
        .expect("selects the mesh operator");
    assert_eq!(op.layout().aux_len, 0);
    assert!(
        !op.flattened()
            .observed_variables
            .contains_key("M.Child.count")
    );
    assert_eq!(whole_du(&op, &[1.0], &[]), [7.0]);
}

#[test]
fn select_builds_an_unshaped_mixed_ifelse_at_its_whole_system_shape() {
    // esm-spec §4.3.4: `X = ifelse(w > 1, 0.0, F * 2)` is built at `F`'s
    // shape, which the inference decides from `w` being an unshaped ODE state.
    // Selecting only `B`'s terms keeps `A.w` (the cone reads it) but drops
    // `D(w)`, so the cut system alone cannot decide `w`'s rank: the selection
    // must be built at the shapes the whole system was.
    let n = 3;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "review", "authors": ["test"]},
        "index_sets": {"cell": {"kind": "interval", "size": n}},
        "models": {
            "A": {
                "variables": {"w": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": [{"lhs": d_of(json!("w")), "rhs": 1.0}]
            },
            "B": {
                "variables": {
                    "F": {"type": "parameter", "units": "1", "shape": ["cell"],
                          "default": [1.0, 2.0, 3.0]},
                    "X": {"type": "unknown", "units": "1"},
                    "acc": {"type": "unknown", "units": "1", "shape": ["cell"], "default": 0.0}
                },
                "equations": [
                    {"lhs": "X", "rhs": {"op": "ifelse", "args": [
                        {"op": ">", "args": ["A.w", 1.0]}, 0.0,
                        {"op": "*", "args": ["F", 2.0]}]}},
                    faq_eq(d_of(ix("acc", vec![json!("i")])), ix("X", vec![json!("i")]),
                           json!({"i": {"from": "cell"}}), &["i"])
                ]
            }
        }
    });
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&doc, compiler);
        let op = prog
            .select(&RhsSelection {
                writes: Some(vec!["B.acc".to_string()]),
                terms: Some(vec![TermOrigin::Component {
                    component: "B".to_string(),
                }]),
            })
            .unwrap_or_else(|e| panic!("{compiler:?}: the selection builds: {e}"));
        let cut = op.flattened();
        let has_d_w = cut.equations.iter().any(|eq| {
            let lhs = serde_json::to_string(&eq.lhs).unwrap();
            lhs.contains("\"D\"") && lhs.contains("\"A.w\"")
        });
        assert!(
            cut.state_variables.contains_key("A.w") && !has_d_w,
            "{compiler:?}: `A.w` is kept as a read-only state with no `D` equation"
        );
        let layout = op.layout();
        assert_eq!(layout.u_len, n as usize, "{compiler:?}: `u` is `acc`");
        assert_eq!(layout.aux_len, 1, "{compiler:?}: `aux` is `w`");
        let u = vec![0.0; layout.u_len];
        for (w, want) in [(0.0, [2.0, 4.0, 6.0]), (2.0, [0.0, 0.0, 0.0])] {
            let got = whole_du(&op, &u, &[w]);
            assert_eq!(got, want, "{compiler:?}: du(acc) at w = {w}");
        }
    }
}

/// esm-spec §4.3.4 in a tile: `X = ifelse(lev < 2, F / D, 0.0)` with
/// `F: [x]` and `D` a gather from a `const` table is built at the whole `x`
/// shape, so a tile of `D(u[i]) = X[i] + u[i]` reads the same cells as the
/// whole program on both arms, the array arm first and second. (An observed
/// that is a whole-array expression of a STATE is not tiled at all.)
#[test]
fn a_tile_builds_an_unshaped_mixed_ifelse_at_the_whole_shape() {
    let n = 8;
    let table = json!({"op": "const", "args": [], "value": [31.0, 28.0, 31.0]});
    let f: Vec<f64> = (1..=n).map(|k| 28.0 * k as f64).collect();
    let ud = json!({"op": "/", "args": ["F", "D"]});
    let bodies = [
        json!({"op": "ifelse", "args": [{"op": "<", "args": ["lev", 2.0]}, ud.clone(), 0.0]}),
        json!({"op": "ifelse", "args": [{"op": ">=", "args": ["lev", 2.0]}, 0.0, ud]}),
    ];
    for body in bodies {
        for lev in [1.0, 3.0] {
            let doc = model(
                json!({"x": {"kind": "interval", "size": n}}),
                json!({
                    "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                    "lev": {"type": "parameter", "units": "1", "default": lev},
                    "F": {"type": "parameter", "units": "1", "shape": ["x"], "default": f.clone()},
                    "D": {"type": "unknown", "units": "1"},
                    "X": {"type": "unknown", "units": "1"}
                }),
                json!([
                    {"lhs": "D", "rhs": ix_expr(table.clone(), json!(2))},
                    {"lhs": "X", "rhs": body.clone()},
                    faq_eq(d_of(ix("u", vec![json!("i")])),
                        json!({"op": "+", "args": [ix("X", vec![json!("i")]), ix("u", vec![json!("i")])]}),
                        json!({"i": {"from": "x"}}), &["i"])
                ]),
            );
            let prog = program(&doc, Compiler::Native);
            let gu = varied(prog.layout().u_len);
            let want = whole_du(&prog, &gu, &[]);
            let whole = prog.layout().clone();
            for (lo, hi) in [(1, 2), (3, 5), (6, 8)] {
                let tile = prog
                    .tile(&dec(), &tile_box((lo, hi), (lo, hi)))
                    .unwrap_or_else(|e| panic!("lev = {lev}: tile ({lo}, {hi}): {e}"));
                let lay = tile.layout().clone();
                let (b, g) = (&lay.u[0], &whole.u[0]);
                let mut u = vec![0.0; lay.u_len];
                for i in lo..=hi {
                    u[b.slot(&[i]).unwrap()] = gu[g.slot(&[i]).unwrap()];
                }
                let p = prog
                    .parameter_vector(&Default::default())
                    .expect("defaults");
                let fs = prog.default_forcing();
                let mut du = vec![f64::NAN; lay.u_len];
                let mut ws = tile.new_workspace();
                tile.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
                    .expect("eval");
                for i in lo..=hi {
                    let (s, w) = (b.slot(&[i]).unwrap(), g.slot(&[i]).unwrap());
                    assert_eq!(du[s].to_bits(), want[w].to_bits(), "lev = {lev}: u[{i}]");
                }
            }
            for (k, w) in want.iter().enumerate() {
                let x = if lev < 2.0 { (k + 1) as f64 } else { 0.0 };
                assert_eq!(*w, x + gu[k], "lev = {lev}: whole du[{k}]");
            }
        }
    }
}

fn ix_expr(base: serde_json::Value, sub: serde_json::Value) -> serde_json::Value {
    json!({"op": "index", "args": [base, sub]})
}

#[test]
fn a_workspace_follows_its_program_when_the_program_moves() {
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&stencil(8), compiler);
        let mut ws = prog.new_workspace();
        // Move the program to the heap: its address changes, its identity
        // does not.
        let moved = Box::new(prog);
        let u = varied(moved.layout().u_len);
        let p = moved
            .parameter_vector(&Default::default())
            .expect("defaults");
        let fs = moved.default_forcing();
        let mut du = vec![0.0; u.len()];
        moved
            .eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
            .expect("the workspace still belongs to the moved program");
        // A workspace of another program is still refused.
        let other = program(&stencil(8), compiler);
        let mut foreign = other.new_workspace();
        assert!(
            moved
                .eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut foreign)
                .is_err()
        );
    }
}

#[test]
fn padding_lanes_ignore_the_tail_of_cells() {
    // `D(u[i]) = -c[i]·u[i]`: a lane gathers `c` at its own cell, so a
    // padding lane that took its index from the garbage tail of `cells`
    // would gather far outside `c`.
    let n = 6;
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "c": {"type": "parameter", "units": "1", "shape": ["x"],
                  "default": [0.5, 1.5, 2.5, 3.5, 4.5, 5.5]}
        }),
        json!([faq_eq(
            d_of(ix("u", vec![json!("i")])),
            json!({"op": "*", "args": [-1.0, ix("c", vec![json!("i")]), ix("u", vec![json!("i")])]}),
            json!({"i": {"from": "x"}}),
            &["i"]
        )]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            4,
        )
        .expect("lanes");
    let gu = varied(n as usize);
    let want = whole_du(&prog, &gu, &[]);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    // Two lanes asked for; the tail of `cells` is garbage.
    let cells: Vec<i32> = vec![5, 2, 1_000_000, -7];
    let lay = lanes.layout().clone();
    let mut u = vec![0.0; lay.u_len];
    u[0] = gu[4];
    u[1] = gu[1];
    let mut du = vec![f64::NAN; lay.u_len];
    let mut ws = lanes.new_workspace();
    lanes
        .eval_into(&u, &[], &p, 0.0, &fs, &cells, 2, &mut du, &mut ws)
        .expect("the padding lanes read in-range cells");
    assert_eq!(du[0].to_bits(), want[4].to_bits());
    assert_eq!(du[1].to_bits(), want[1].to_bits());
    let mut inputs = lanes.lane_inputs();
    lanes
        .gather_lane_inputs(&mut inputs, &p, 0.0, &fs, &cells, 2)
        .expect("the padding lanes gather in-range cells");
    // With no lane asked for, the whole of `cells` is padding.
    lanes
        .eval_into(&u, &[], &p, 0.0, &fs, &cells, 0, &mut du, &mut ws)
        .expect("n = 0");
}

/// `D(u[i, j]) = u[i, perm[j]] + u[i-1, j]` on an 8 × 3 grid: a computed
/// subscript along `y`, an affine one along `x`.
fn permuted_columns() -> serde_json::Value {
    model(
        json!({"x": {"kind": "interval", "size": 8}, "y": {"kind": "interval", "size": 3}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
            "perm": {"type": "parameter", "units": "1", "shape": ["y"], "default": [3.0, 1.0, 2.0]}
        }),
        json!([faq_eq(
            d_of(ix("u", vec![json!("i"), json!("j")])),
            json!({"op": "+", "args": [
                ix("u", vec![json!("i"), ix("perm", vec![json!("j")])]),
                ix("u", vec![json!({"op": "-", "args": ["i", 1]}), json!("j")])
            ]}),
            json!({"i": {"from": "x"}, "j": {"from": "y"}}),
            &["i", "j"]
        )]),
    )
}

#[test]
fn a_computed_subscript_along_an_uncut_axis_tiles() {
    let prog = program(&permuted_columns(), Compiler::Native);
    let gu = varied(prog.layout().u_len);
    let want = whole_du(&prog, &gu, &[]);
    let whole = prog.layout().clone();
    for (owned, storage) in [((1, 3), (0, 3)), ((4, 8), (3, 8))] {
        let tile = prog
            .tile(&dec(), &tile_box(owned, storage))
            .expect("`y` is not cut, so its computed subscript reads the whole axis");
        let lay = tile.layout().clone();
        let b = &lay.u[0];
        let mut u = vec![0.0; lay.u_len];
        for i in storage.0..=storage.1 {
            for j in 1..=3 {
                if let (Some(s), Some(g)) = (b.slot(&[i, j]), whole.u[0].slot(&[i, j])) {
                    u[s] = gu[g];
                }
            }
        }
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let fs = prog.default_forcing();
        let mut du = vec![f64::NAN; lay.u_len];
        let mut ws = tile.new_workspace();
        tile.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
            .expect("eval");
        for i in owned.0..=owned.1 {
            for j in 1..=3 {
                let (s, g) = (b.slot(&[i, j]).unwrap(), whole.u[0].slot(&[i, j]).unwrap());
                assert_eq!(du[s].to_bits(), want[g].to_bits(), "u[{i}, {j}]");
            }
        }
    }
    // Along the cut axis a computed subscript is still global.
    let cut_y = Decomposition {
        axes: vec![AxisCut {
            index_set: "y".to_string(),
            period: None,
        }],
        faces: Vec::new(),
    };
    let bx = TileBox {
        owned: vec![("y".to_string(), 1..=2)],
        storage: vec![("y".to_string(), 1..=3)],
    };
    match prog.tile(&cut_y, &bx) {
        Err(SimulateError::RangeRestriction { code, .. }) => {
            assert_eq!(code, "range_global_locality")
        }
        other => panic!("expected range_global_locality, got {other:?}"),
    }
}

fn expect_global(r: Result<earthsci_ast::HaloReport, SimulateError>, what: &str) {
    match r {
        Err(SimulateError::RangeRestriction { code, message }) => {
            assert_eq!(code, "range_global_locality", "{what}: {message}")
        }
        other => panic!("{what}: expected range_global_locality, got {other:?}"),
    }
}

#[test]
fn halo_counts_scans_and_wholesale_observeds() {
    let n = 8;
    let x = json!({"x": {"kind": "interval", "size": n}});
    let u_decl = json!({"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0});
    // A recurrence along the cut axis: S[i] = S[i-1] + u[i].
    let scan = model(
        x.clone(),
        json!({"u": u_decl, "S": {"type": "unknown", "units": "1", "shape": ["x"]}}),
        json!([
            {"lhs": "S", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                "ranges": {"i": {"from": "x"}},
                "expr": {"op": "ifelse", "args": [
                    {"op": "<=", "args": ["i", 1]},
                    ix("u", vec![json!("i")]),
                    {"op": "+", "args": [
                        ix("S", vec![json!({"op": "-", "args": ["i", 1]})]),
                        ix("u", vec![json!("i")])
                    ]}
                ]}}},
            faq_eq(d_of(ix("u", vec![json!("i")])), ix("S", vec![json!("i")]), json!({"i": {"from": "x"}}), &["i"])
        ]),
    );
    expect_global(program(&scan, Compiler::Native).halo(&dec()), "recurrence");
    // A prefix sum written as a filtered reduction, computed wholesale.
    let prefix = model(
        x.clone(),
        json!({"u": u_decl, "B": {"type": "unknown", "units": "1", "shape": ["x"]}}),
        json!([
            {"lhs": "B", "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                "ranges": {"i": {"from": "x"}, "j": {"from": "x"}}, "reduce": "+",
                "filter": {"op": "<=", "args": ["j", "i"]},
                "expr": ix("u", vec![json!("j")])}},
            faq_eq(d_of(ix("u", vec![json!("i")])), ix("B", vec![json!("i")]), json!({"i": {"from": "x"}}), &["i"])
        ]),
    );
    expect_global(
        program(&prefix, Compiler::Native).halo(&dec()),
        "wholesale prefix sum",
    );
    // A wholesale scalar observed of one fixed cell.
    let fixed = model(
        x,
        json!({"u": u_decl, "W": {"type": "unknown", "units": "1"}}),
        json!([
            {"lhs": "W", "rhs": {"op": "*", "args": [2.0, ix("u", vec![json!(1)])]}},
            faq_eq(d_of(ix("u", vec![json!("i")])), json!({"op": "-", "args": ["W", ix("u", vec![json!("i")])]}),
                json!({"i": {"from": "x"}}), &["i"])
        ]),
    );
    expect_global(
        program(&fixed, Compiler::Native).halo(&dec()),
        "fixed-cell wholesale observed",
    );
}

#[test]
fn halo_counts_a_recurrence_along_an_uncut_axis() {
    // S[i, k] = S[i, k-1] + u[i+1, k], a column scan along the uncut `z`:
    // u is reached one cell above along the cut `x`.
    let doc = model(
        json!({"x": {"kind": "interval", "size": 8}, "z": {"kind": "interval", "size": 3}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "z"], "default": 1.0},
            "S": {"type": "unknown", "units": "1", "shape": ["x", "z"]}
        }),
        json!([
            {"lhs": "S", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "k"],
                "ranges": {"i": {"from": "x"}, "k": {"from": "z"}},
                "expr": {"op": "ifelse", "args": [
                    {"op": "<=", "args": ["k", 1]},
                    ix("u", vec![json!({"op": "+", "args": ["i", 1]}), json!("k")]),
                    {"op": "+", "args": [
                        ix("S", vec![json!("i"), json!({"op": "-", "args": ["k", 1]})]),
                        ix("u", vec![json!({"op": "+", "args": ["i", 1]}), json!("k")])
                    ]}
                ]}}},
            faq_eq(d_of(ix("u", vec![json!("i"), json!("k")])), ix("S", vec![json!("i"), json!("k")]),
                json!({"i": {"from": "x"}, "k": {"from": "z"}}), &["i", "k"])
        ]),
    );
    let halo = program(&doc, Compiler::Native)
        .halo(&dec())
        .expect("a scan along an uncut axis has a bounded reach");
    assert_eq!(halo.get("M.u", "x"), Some((0, 1)));
}

/// A periodic 1-D flux form on `n` cells: `F = 2u` (cell by cell) and
/// `du[i] = F[i-1] - F[i]`, with `F[i-1]` at cell 1 spelled `wrapped` ways:
/// an explicit `F[n]` boundary region, or the periodic-wrap subscript idiom.
fn periodic_flux(n: i64, idiom: bool) -> serde_json::Value {
    let f = |e: serde_json::Value| ix("F", vec![e]);
    let im1 = json!({"op": "-", "args": ["i", 1]});
    let rhs = if idiom {
        let wrapped = json!({"op": "ifelse", "args": [
            {"op": "<", "args": [im1.clone(), 1]},
            {"op": "+", "args": [im1.clone(), n]},
            {"op": "ifelse", "args": [
                {"op": ">", "args": [im1.clone(), n]},
                {"op": "-", "args": [im1.clone(), n]},
                im1.clone()
            ]}
        ]});
        json!({"op": "-", "args": [f(wrapped), f(json!("i"))]})
    } else {
        json!({"op": "index", "args": [
            {"op": "makearray", "args": [], "regions": [[[1, 1]], [[2, n]]], "values": [
                {"op": "-", "args": [f(json!(n)), f(json!("i"))]},
                {"op": "-", "args": [f(im1), f(json!("i"))]}
            ]}, "i"]})
    };
    model(
        json!({"x": {"kind": "interval", "size": n}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "F": {"type": "unknown", "units": "1", "shape": ["x"]}
        }),
        json!([
            faq_eq(
                ix("F", vec![json!("i")]),
                json!({"op": "*", "args": [2.0, ix("u", vec![json!("i")])]}),
                json!({"i": {"from": "x"}}),
                &["i"]
            ),
            faq_eq(
                d_of(ix("u", vec![json!("i")])),
                rhs,
                json!({"i": {"from": "x"}}),
                &["i"]
            )
        ]),
    )
}

#[test]
fn an_observed_read_across_a_periodic_seam_is_computed_over_its_need() {
    for idiom in [false, true] {
        for n in [64i64, 4096] {
            let prog = program(&periodic_flux(n, idiom), Compiler::Native);
            let pdec = Decomposition {
                axes: vec![AxisCut {
                    index_set: "x".to_string(),
                    period: Some(n),
                }],
                faces: Vec::new(),
            };
            let gu = varied(n as usize);
            let want = whole_du(&prog, &gu, &[]);
            // Cells 1..4, with cell n held below the seam at storage cell 0:
            // `F` is needed at n and 1..4 only, so `u` is needed nowhere else.
            let tile = prog
                .tile(&pdec, &tile_box((1, 4), (0, 4)))
                .unwrap_or_else(|e| panic!("n = {n}, idiom = {idiom}: {e}"));
            let lay = tile.layout().clone();
            assert_eq!(lay.u_len, 5);
            let b = &lay.u[0];
            let mut u = vec![0.0; lay.u_len];
            for g in 0..=4i64 {
                let src = if g < 1 { g + n } else { g };
                u[b.slot(&[g]).unwrap()] = gu[(src - 1) as usize];
            }
            let p = prog
                .parameter_vector(&Default::default())
                .expect("defaults");
            let fs = prog.default_forcing();
            let mut du = vec![f64::NAN; lay.u_len];
            let mut ws = tile.new_workspace();
            tile.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
                .expect("eval");
            for g in 1..=4i64 {
                assert_eq!(
                    du[b.slot(&[g]).unwrap()].to_bits(),
                    want[(g - 1) as usize].to_bits(),
                    "n = {n}, idiom = {idiom}, cell {g}"
                );
            }
            // And a tile at the top of the domain, holding cell 1 above the
            // seam (the flux form reads only below, so this is the plain
            // interior case at the other edge).
            let tile = prog
                .tile(&pdec, &tile_box((n - 3, n), (n - 4, n)))
                .expect("top tile");
            let lay = tile.layout().clone();
            let b = &lay.u[0];
            let mut u = vec![0.0; lay.u_len];
            for g in n - 4..=n {
                u[b.slot(&[g]).unwrap()] = gu[(g - 1) as usize];
            }
            let mut du = vec![f64::NAN; lay.u_len];
            let mut ws = tile.new_workspace();
            tile.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
                .expect("eval");
            for g in n - 3..=n {
                assert_eq!(
                    du[b.slot(&[g]).unwrap()].to_bits(),
                    want[(g - 1) as usize].to_bits()
                );
            }
        }
    }
}

/// Feeds one 4-cell field once.
struct Feed;

impl earthsci_ast::provider::DataProvider for Feed {
    fn sample(&mut self) -> Result<ndarray::ArrayD<f64>, earthsci_ast::provider::ProviderError> {
        Ok(
            ndarray::ArrayD::from_shape_vec(ndarray::IxDyn(&[4]), vec![0.25, 1.5, 2.75, 4.0])
                .expect("field"),
        )
    }
}

/// `D(c[i]) = f1[i] - c[i]` with `k` data-fed fields `f1..fk` in the forcing
/// buffer.
fn forced_program(compiler: Compiler, k: usize) -> RhsProgram {
    let mut vars = serde_json::Map::new();
    vars.insert(
        "c".to_string(),
        json!({"type": "unknown", "units": "1", "shape": ["cells"], "default": 1.0}),
    );
    for f in 1..=k {
        vars.insert(
            format!("f{f}"),
            json!({"type": "parameter", "units": "1", "shape": ["cells"],
                   "update": {"kind": "data", "source": "src", "from": {"file_variable": format!("f{f}")}}}),
        );
    }
    let mut doc = model(
        json!({"cells": {"kind": "interval", "size": 4}}),
        serde_json::Value::Object(vars),
        json!([faq_eq(
            d_of(ix("c", vec![json!("i")])),
            json!({"op": "-", "args": [ix("f1", vec![json!("i")]), ix("c", vec![json!("i")])]}),
            json!({"i": {"from": "cells"}}),
            &["i"]
        )]),
    );
    doc["data_sources"] =
        json!({"src": {"kind": "grid", "source": {"url_template": "file:///data/f.nc"}}});
    let providers: std::collections::HashMap<
        String,
        Box<dyn earthsci_ast::provider::DataProvider>,
    > = (1..=k)
        .map(|f| {
            (
                format!("f{f}"),
                Box::new(Feed) as Box<dyn earthsci_ast::provider::DataProvider>,
            )
        })
        .collect();
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(compiler),
            providers,
            ..Default::default()
        },
    )
    .expect("builds");
    rhs_program(&prob).expect("program")
}

/// Allocations of one warm interpreter call of `prog`, after checking it
/// against the native program `native`.
fn warm_call_allocs(prog: &RhsProgram, native: &RhsProgram) -> usize {
    let u = varied(prog.layout().u_len);
    let want = whole_du(native, &u, &[]);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut du = vec![f64::NAN; u.len()];
    let mut ws = prog.new_workspace();
    for _ in 0..3 {
        prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
            .expect("eval");
    }
    assert_eq!(
        du.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        "the interpreter reads the same forcing as the tape"
    );
    let before = allocs();
    prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut ws)
        .expect("eval");
    allocs() - before
}

#[test]
fn an_interpreter_call_reads_the_forcing_without_copying_it() {
    // The same right-hand side with one field in the forcing buffer and with
    // twenty: a call that copied the buffer would allocate per entry.
    let one = warm_call_allocs(
        &forced_program(Compiler::Interpreter, 1),
        &forced_program(Compiler::Native, 1),
    );
    let twenty = warm_call_allocs(
        &forced_program(Compiler::Interpreter, 20),
        &forced_program(Compiler::Native, 20),
    );
    assert_eq!(
        one, twenty,
        "a warm interpreter call copied the forcing buffer"
    );
}

mod precision_source {
    use earthsci_ast::{
        Compiler, EsmProblem, PrecisionSource, ProblemOptions, RhsOptions, RhsProgram, esm_problem,
        load_string, precision::Precision, rhs_program, rhs_program_with_options,
    };
    use serde_json::{Value, json};

    fn witness() -> Value {
        serde_json::from_str(include_str!(
            "../../../tests/conformance/precision_source/rounding.esm"
        ))
        .unwrap()
    }

    fn problem(doc: &Value, compiler: Compiler) -> EsmProblem {
        let typed = load_string(&doc.to_string()).unwrap();
        esm_problem(
            &typed,
            (0., 1.),
            ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn narrow(doc: &Value, compiler: Compiler) -> Result<RhsProgram, earthsci_ast::SimulateError> {
        let typed = load_string(&doc.to_string()).unwrap();
        rhs_program_with_options(
            &typed,
            (0., 1.),
            ProblemOptions {
                compiler: Some(compiler),
                ..Default::default()
            },
            RhsOptions {
                unspecified_evaluation: Precision::Float32,
            },
        )
    }

    fn rhs(prog: &RhsProgram) -> Vec<f64> {
        let (u, aux) = prog.default_state();
        let p = prog
            .parameters()
            .iter()
            .map(|p| p.default.unwrap())
            .collect::<Vec<_>>();
        let mut out = vec![0.0; u.len()];
        prog.eval_into(
            &u,
            &aux,
            &p,
            0.,
            &prog.default_forcing(),
            &mut out,
            &mut prog.new_workspace(),
        )
        .unwrap();
        out
    }

    #[test]
    fn choice_uses_per_operation_rounding_only_on_external_rhs() {
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let prob = problem(&witness(), compiler);
            let standard = rhs_program(&prob).unwrap();
            assert_eq!(
                standard.precision_sources(),
                &[PrecisionSource::Unspecified; 2]
            );
            assert_eq!(standard.state_precisions(), &[Precision::Float64; 2]);
            assert_eq!(rhs(&standard), [1.0; 2]);

            let chosen = narrow(&witness(), compiler).unwrap();
            assert_eq!(
                chosen.precision_sources(),
                &[PrecisionSource::Unspecified; 2]
            );
            assert_eq!(chosen.state_precisions(), &[Precision::Float32; 2]);
            let expected = f32::from_bits(1.0_f32.to_bits() - 1);
            assert_eq!(rhs(&chosen), [f64::from(expected); 2]);
            let p = chosen
                .parameters()
                .iter()
                .map(|p| p.default.unwrap())
                .collect::<Vec<_>>();
            let mut out = [0.0_f32; 2];
            chosen
                .eval_into::<f32>(
                    &[0.0; 2],
                    &[],
                    &p,
                    0.,
                    &chosen.default_forcing(),
                    &mut out,
                    &mut chosen.new_workspace(),
                )
                .unwrap();
            assert_eq!(out, [expected; 2]);
            assert_eq!(rhs(&rhs_program(&prob).unwrap()), [1.0; 2]);
        }
    }

    #[test]
    fn a_declared_root_and_a_legacy_omission_are_both_binding() {
        let mut doc = witness();
        doc["esm"] = json!("2.3.0");
        let prob = problem(&doc, Compiler::Interpreter);
        assert_eq!(
            rhs_program(&prob).unwrap().precision_sources(),
            &[PrecisionSource::Declared(Precision::Float64); 2]
        );
        assert_eq!(
            narrow(&doc, Compiler::Interpreter).unwrap_err().code(),
            Some("precision_choice_conflict")
        );

        doc["esm"] = json!("2.4.0");
        doc["domain"] = json!({"element_type": "Float64"});
        assert_eq!(
            narrow(&doc, Compiler::Interpreter).unwrap_err().code(),
            Some("precision_choice_conflict")
        );

        doc.as_object_mut().unwrap().remove("domain");
        doc["models"]["M"]["variables"]["a"]["element_type"] = json!("Float64");
        doc["models"]["M"]["variables"]["x"]["element_type"] = json!("Float64");
        let err = narrow(&doc, Compiler::Interpreter).unwrap_err();
        assert_eq!(err.code(), Some("precision_choice_conflict"));
        assert!(err.to_string().contains("M.x"), "{err}");
    }

    #[test]
    fn a_mixed_working_expression_names_the_conflicting_variables() {
        let mut doc = witness();
        doc["models"]["M"]["variables"]["a"]["element_type"] = json!("Float64");
        let err = narrow(&doc, Compiler::Interpreter).unwrap_err();
        assert_eq!(err.code(), Some("precision_choice_conflict"));
        for name in ["a", "x", "unspecified_evaluation", "Float64"] {
            assert!(err.to_string().contains(name), "{err}");
        }
    }

    #[test]
    fn chosen_precision_can_agree_with_a_declared_operand() {
        let mut doc = witness();
        doc["models"]["M"]["variables"]["a"]["element_type"] = json!("Float32");
        let typed = load_string(&doc.to_string()).unwrap();
        assert_eq!(
            esm_problem(&typed, (0., 1.), Default::default())
                .unwrap_err()
                .code(),
            Some("mixed_element_type"),
        );
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            let chosen = narrow(&doc, compiler).unwrap();
            assert_eq!(rhs(&chosen), [0.9999999403953552; 2]);
        }
    }

    #[test]
    fn an_unspecified_join_key_is_refused_before_compilation() {
        let mut doc = witness();
        doc["models"]["M"]["equations"][0]["rhs"]["join"] = json!([{"on": [["a", "a"]]}]);
        let err = narrow(&doc, Compiler::Native).unwrap_err();
        assert_eq!(err.code(), Some("key_precision_unspecified"));
        assert!(err.to_string().contains("join.on"), "{err}");
    }

    #[test]
    fn a_declared_key_comparison_stays_exact_in_a_binary32_group() {
        let mut doc = witness();
        doc["models"]["M"]["variables"]["a"]["default"] = json!(2260007005.0);
        doc["models"]["M"]["variables"]["b"] = json!({
            "type": "parameter", "default": 2260007015.0, "units": "1"
        });
        doc["models"]["M"]["equations"][0]["rhs"]["expr"] = json!({
            "op": "ifelse",
            "args": [{"op": "==", "args": ["a", "b"]}, 1.0, 0.0],
        });
        let typed = load_string(&doc.to_string()).unwrap();
        let result = earthsci_ast::validate(&typed);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.code == "key_precision_unspecified")
        );
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            assert_eq!(
                narrow(&doc, compiler).unwrap_err().code(),
                Some("key_precision_unspecified")
            );
        }
        for key in ["a", "b"] {
            doc["models"]["M"]["variables"][key]["element_type"] = json!("Float64");
        }
        for compiler in [Compiler::Interpreter, Compiler::Native] {
            assert_eq!(rhs(&narrow(&doc, compiler).unwrap()), [0.; 2]);
        }
    }
}

/// A whole-array right-hand side `D(u) = faq{output_idx [i, j], …}` (the
/// form EarthSciIntegrator's derived documents write, lowered to
/// `index(faq{…}, loops…)`) builds a lane program, and every lane equals the
/// whole-domain program bit for bit: a body read at the lane's cell, a
/// coordinate, the time, and a `faq` that also contracts over `k`.
#[test]
fn whole_array_faq_right_hand_sides_build_lanes() {
    let (nx, ny) = (3, 4);
    let whole = |expr: serde_json::Value, ranges: serde_json::Value| json!({"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ranges, "expr": expr});
    let xy = json!({"i": {"from": "x"}, "j": {"from": "y"}});
    let xyk = json!({"i": {"from": "x"}, "j": {"from": "y"}, "k": {"from": "z"}});
    let doc = model(
        json!({"x": {"kind": "interval", "size": nx},
               "y": {"kind": "interval", "size": ny},
               "z": {"kind": "interval", "size": 2}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
            "v": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 2.0},
            "c": {"type": "parameter", "units": "1", "shape": ["x"], "default": [0.5, 1.5, 2.5]},
            "w": {"type": "parameter", "units": "1", "shape": ["z"], "default": [0.25, 0.75]}
        }),
        json!([
            {"lhs": d_of(json!("u")),
             "rhs": whole(json!({"op": "-", "args": [
                 {"op": "*", "args": [ix("c", vec![json!("i")]), ix("u", vec![json!("i"), json!("j")]), "t"]},
                 {"op": "*", "args": ["j", ix("v", vec![json!("i"), json!("j")])]}]}), xy)},
            {"lhs": d_of(json!("v")),
             "rhs": whole(json!({"op": "*", "args": [ix("w", vec![json!("k")]), ix("u", vec![json!("i"), json!("j")])]}), xyk)}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string(), "y".to_string()],
            },
            4,
        )
        .expect("a whole-array faq right-hand side builds lanes");
    let n = (nx * ny) as usize;
    let gu = varied(2 * n);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let t = 0.75;
    let mut want = vec![f64::NAN; prog.layout().u_len];
    let mut ws = prog.new_workspace();
    prog.eval_into(&gu, &[], &p, t, &fs, &mut want, &mut ws)
        .expect("whole-domain eval");
    let lay = lanes.layout().clone();
    let off = |name: &str| lay.block(name).expect("a lane block").offset;
    let (ou, ov) = (off("M.u"), off("M.v"));
    let mut lws = lanes.new_workspace();
    // Cells in batches of up to 4, the last one short (padded).
    let cells: Vec<usize> = (0..n).collect();
    for batch in cells.chunks(4) {
        let mut u = vec![0.0; lay.u_len];
        let mut cs = Vec::new();
        for (l, &c) in batch.iter().enumerate() {
            u[ou * 4 + l] = gu[c];
            u[ov * 4 + l] = gu[n + c];
            cs.push((c % nx as usize) as i32 + 1);
            cs.push((c / nx as usize) as i32 + 1);
        }
        let mut du = vec![f64::NAN; lay.u_len];
        lanes
            .eval_into(&u, &[], &p, t, &fs, &cs, batch.len(), &mut du, &mut lws)
            .expect("lane eval");
        for (l, &c) in batch.iter().enumerate() {
            assert_eq!(du[ou * 4 + l].to_bits(), want[c].to_bits(), "u at cell {c}");
            assert_eq!(
                du[ov * 4 + l].to_bits(),
                want[n + c].to_bits(),
                "v at cell {c}"
            );
        }
    }
}

/// U19: each lane at its own time. `D(u[i]) = -k·u[i] + g[i]·s` with `k`
/// a scalar observed of `t`, `s` one of `k` and `t`, and an array observed
/// `g[i] = c[i]·t`: every lane equals the
/// whole-domain program at its own cell and its own time, bit for bit,
/// whatever the other lanes' times; and `eval_into` with one time agrees
/// with `eval_times_into` at that time in every lane.
#[test]
fn each_lane_evaluates_at_its_own_time() {
    let n = 5;
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "c": {"type": "parameter", "units": "1", "shape": ["x"],
                  "default": [0.5, 1.5, 2.5, 3.5, 4.5]},
            "k": {"type": "unknown", "units": "1"},
            "s": {"type": "unknown", "units": "1"},
            "g": {"type": "unknown", "units": "1", "shape": ["x"]}
        }),
        json!([
            {"lhs": "k", "rhs": {"op": "+", "args": [1.0, {"op": "sin", "args": ["t"]}]}},
            {"lhs": "s", "rhs": {"op": "*", "args": [3.0, "k", {"op": "cos", "args": ["t"]}]}},
            faq_eq(ix("g", vec![json!("i")]),
                   json!({"op": "*", "args": [ix("c", vec![json!("i")]), "t"]}),
                   json!({"i": {"from": "x"}}), &["i"]),
            faq_eq(
                d_of(ix("u", vec![json!("i")])),
                json!({"op": "+", "args": [
                    {"op": "*", "args": [-1.0, "k", ix("u", vec![json!("i")])]},
                    {"op": "*", "args": [ix("g", vec![json!("i")]), "s"]}]}),
                json!({"i": {"from": "x"}}),
                &["i"]
            )
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let cap = 4;
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            cap,
        )
        .expect("lanes over a time-dependent program");
    let gu = varied(n as usize);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let whole_at = |t: f64| {
        let mut du = vec![f64::NAN; prog.layout().u_len];
        let mut ws = prog.new_workspace();
        prog.eval_into(&gu, &[], &p, t, &fs, &mut du, &mut ws)
            .expect("whole-domain eval");
        du
    };
    let lay = lanes.layout().clone();
    let mut ws = lanes.new_workspace();
    // Lanes hold cells 4, 1, 3 (and one padding lane), each at its own time.
    let cells: Vec<i32> = vec![4, 1, 3, 2];
    let ts = [0.3, 2.0, 7.25];
    let mut u = vec![0.0; lay.u_len];
    for (l, &c) in cells.iter().take(3).enumerate() {
        u[l] = gu[(c - 1) as usize];
    }
    let mut du = vec![f64::NAN; lay.u_len];
    let r = lanes.eval_times_into(&u, &[], &p, &ts, &fs, &cells, 3, &mut du, &mut ws);
    match r {
        Ok(()) => {
            for (l, &c) in cells.iter().take(3).enumerate() {
                let want = whole_at(ts[l]);
                assert_eq!(
                    du[l].to_bits(),
                    want[(c - 1) as usize].to_bits(),
                    "lane {l} at t = {}",
                    ts[l]
                );
            }
        }
        Err(e) => panic!("{e}"),
    }
    // One time for every lane: eval_into and eval_times_into agree.
    let mut d1 = vec![f64::NAN; lay.u_len];
    let mut d2 = vec![f64::NAN; lay.u_len];
    lanes
        .eval_into(&u, &[], &p, 2.0, &fs, &cells, 3, &mut d1, &mut ws)
        .expect("one time");
    lanes
        .eval_times_into(
            &u,
            &[],
            &p,
            &[2.0, 2.0, 2.0],
            &fs,
            &cells,
            3,
            &mut d2,
            &mut ws,
        )
        .expect("per-lane times");
    for l in 0..3 {
        assert_eq!(d1[l].to_bits(), d2[l].to_bits(), "lane {l}");
    }
    // Too few times is refused.
    assert!(
        lanes
            .eval_times_into(&u, &[], &p, &[1.0], &fs, &cells, 3, &mut d2, &mut ws)
            .is_err()
    );
}

/// Every lane of `lanes` equals the whole-domain program at its cell (or
/// column) bit for bit, at time `t`, over every cell of the lane sets
/// (extents `ext`, first set fastest) in batches of the capacity with the
/// last one padded, on both the plain and the pre-gathered path.
fn assert_lanes_match(prog: &RhsProgram, lanes: &LaneProgram, ext: &[i64], t: f64) {
    assert_lanes_match_at(prog, lanes, ext, &|_| t, false);
}

/// [`assert_lanes_match`] with the cell numbered `c` (in the order the
/// cells are visited) at time `time_of(c)`. With `per_lane_times`, the calls
/// are `eval_times_into` and `eval_gathered_times_into`, and every padding
/// lane, given lane 0's state, equals lane 0 (it takes `ts[0]` and lane 0's
/// cell); otherwise `eval_into` and `eval_gathered_into` at `time_of(0)`.
fn assert_lanes_match_at(
    prog: &RhsProgram,
    lanes: &LaneProgram,
    ext: &[i64],
    time_of: &dyn Fn(usize) -> f64,
    per_lane_times: bool,
) {
    let whole = prog.layout().clone();
    let lay = lanes.layout().clone();
    let cap = lay.capacity;
    let d = lay.sets.len();
    let gu = varied(whole.u_len);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut wants: Vec<(f64, Vec<f64>)> = Vec::new();
    let mut want_at = |t: f64| -> Vec<f64> {
        if let Some((_, w)) = wants.iter().find(|(x, _)| x.to_bits() == t.to_bits()) {
            return w.clone();
        }
        let mut want = vec![f64::NAN; whole.u_len];
        let mut ws = prog.new_workspace();
        prog.eval_into(&gu, &[], &p, t, &fs, &mut want, &mut ws)
            .expect("whole-domain eval");
        wants.push((t, want.clone()));
        want
    };
    // The global multi-index of element `e` of `name` in the lane at `cell`.
    let global = |name: &str, cell: &[i64], e: usize| -> Vec<i64> {
        let w = whole.block(name).expect("a whole block");
        let mut rem = e;
        let mut g = Vec::new();
        for (a, &(lo, hi)) in w.storage.iter().enumerate() {
            match lay.sets.iter().position(|s| *s == w.sets[a]) {
                Some(pos) => g.push(cell[pos]),
                None => {
                    let n = (hi - lo + 1) as usize;
                    g.push(lo + (rem % n) as i64);
                    rem /= n;
                }
            }
        }
        g
    };
    let n_cells: i64 = ext.iter().product();
    let cells: Vec<Vec<i64>> = (0..n_cells)
        .map(|mut c| {
            ext.iter()
                .map(|&n| {
                    let x = c % n + 1;
                    c /= n;
                    x
                })
                .collect()
        })
        .collect();
    let mut lws = lanes.new_workspace();
    let mut inputs = lanes.lane_inputs();
    for (k, batch) in cells.chunks(cap).enumerate() {
        let ts: Vec<f64> = (0..batch.len()).map(|l| time_of(k * cap + l)).collect();
        let wanted: Vec<Vec<f64>> = ts.iter().map(|&t| want_at(t)).collect();
        let mut u = vec![0.0; lay.u_len];
        let mut cs = vec![1i32; cap * d];
        for (l, cell) in batch.iter().enumerate() {
            for (a, &x) in cell.iter().enumerate() {
                cs[l * d + a] = x as i32;
            }
            for b in &lay.u {
                let w = whole.block(&b.name).expect("a whole block");
                for e in 0..b.extents.iter().product::<usize>() {
                    u[(b.offset + e) * cap + l] = gu[w.slot(&global(&b.name, cell, e)).unwrap()];
                }
            }
        }
        // The padding lanes hold lane 0's state.
        for b in &lay.u {
            for e in 0..b.extents.iter().product::<usize>() {
                for l in batch.len()..cap {
                    u[(b.offset + e) * cap + l] = u[(b.offset + e) * cap];
                }
            }
        }
        let check = |du: &[f64], path: &str| {
            for (l, cell) in batch.iter().enumerate() {
                for b in &lay.u {
                    let w = whole.block(&b.name).expect("a whole block");
                    for e in 0..b.extents.iter().product::<usize>() {
                        let g = global(&b.name, cell, e);
                        assert_eq!(
                            du[(b.offset + e) * cap + l].to_bits(),
                            wanted[l][w.slot(&g).unwrap()].to_bits(),
                            "{path}: {} at {g:?}, t = {}",
                            b.name,
                            ts[l]
                        );
                    }
                }
            }
            if per_lane_times {
                for b in &lay.u {
                    for e in 0..b.extents.iter().product::<usize>() {
                        for l in batch.len()..cap {
                            assert_eq!(
                                du[(b.offset + e) * cap + l].to_bits(),
                                du[(b.offset + e) * cap].to_bits(),
                                "{path}: padding lane {l} of {}",
                                b.name
                            );
                        }
                    }
                }
            }
        };
        let t = ts[0];
        let mut du = vec![f64::NAN; lay.u_len];
        if per_lane_times {
            lanes
                .eval_times_into(&u, &[], &p, &ts, &fs, &cs, batch.len(), &mut du, &mut lws)
                .expect("lane eval at per-lane times");
            check(&du, "eval_times_into");
        } else {
            lanes
                .eval_into(&u, &[], &p, t, &fs, &cs, batch.len(), &mut du, &mut lws)
                .expect("lane eval");
            check(&du, "eval_into");
        }
        lanes
            .gather_lane_inputs(&mut inputs, &p, t, &fs, &cs, batch.len())
            .expect("gather");
        let mut du = vec![f64::NAN; lay.u_len];
        if per_lane_times {
            lanes
                .eval_gathered_times_into(
                    &u,
                    &[],
                    &inputs,
                    &p,
                    &ts,
                    &cs,
                    batch.len(),
                    &mut du,
                    &mut lws,
                )
                .expect("gathered lane eval at per-lane times");
            check(&du, "eval_gathered_times_into");
        } else {
            lanes
                .eval_gathered_into(&u, &[], &inputs, &p, t, &cs, batch.len(), &mut du, &mut lws)
                .expect("gathered lane eval");
            check(&du, "eval_gathered_into");
        }
    }
}

fn columns(sets: &[&str]) -> LaneKind {
    LaneKind::Columns {
        sets: sets.iter().map(|s| s.to_string()).collect(),
    }
}

fn faq_node(out: &[&str], ranges: serde_json::Value, expr: serde_json::Value) -> serde_json::Value {
    json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": expr})
}

/// Column lanes read a whole-array `faq` at a vertical (non-lane)
/// subscript: the `faq`'s output index along `z` is bound to the column's
/// own vertical loop symbol. The body also holds nested `faq`s that rebind
/// output-index names (`k`, and the lane index `i`), which shadow them
/// there; and a filtered `faq` with no contraction.
#[test]
fn column_lanes_read_a_whole_array_faq_at_a_vertical_subscript() {
    let (nx, ny, nz) = (3, 2, 4);
    let xyz = json!({"i": {"from": "x"}, "j": {"from": "y"}, "k": {"from": "z"}});
    let u3 = |k: &str| ix("u", vec![json!("i"), json!("j"), json!(k)]);
    let doc = model(
        json!({"x": {"kind": "interval", "size": nx},
               "y": {"kind": "interval", "size": ny},
               "z": {"kind": "interval", "size": nz}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "y", "z"], "default": 1.0},
            "v": {"type": "unknown", "units": "1", "shape": ["x", "y", "z"], "default": 1.0},
            "c": {"type": "parameter", "units": "1", "shape": ["z"], "default": [0.5, 1.5, 2.5, 3.5]},
            "w": {"type": "parameter", "units": "1", "shape": ["y"], "default": [0.25, 0.75]}
        }),
        json!([
            {"lhs": d_of(json!("u")),
             "rhs": faq_node(&["i", "j", "k"], xyz.clone(), json!({"op": "+", "args": [
                 {"op": "*", "args": [ix("c", vec![json!("k")]), u3("k"), "t"]},
                 // A column sum: the nested `k` shadows the output `k`.
                 faq_node(&[], json!({"k": {"from": "z"}}), u3("k")),
                 // The nested `i` shadows the lane index `i`.
                 faq_node(&[], json!({"i": [1, 2]}), ix("w", vec![json!("i")]))]}))},
            {"lhs": d_of(json!("v")),
             "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j", "k"], "ranges": xyz,
                     "filter": {"op": "!=", "args": ["k", "i"]},
                     "expr": {"op": "*", "args": ["k", u3("k")]}}}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(columns(&["x", "y"]), 4)
        .expect("a whole-array faq read at a vertical subscript builds column lanes");
    assert_lanes_match(&prog, &lanes, &[nx, ny], 0.75);
}

/// A `makearray` region value that leaves out its region's singleton axes
/// (§4.3.2): the form EarthSciASTDiff writes for a Jacobian band whose row
/// runs over an index set of one cell. Its lanes match the whole-domain
/// evaluation, whether the left-out axis is an index set of one cell (inside
/// each lane or a lane set) or a vertical axis one level of which the region
/// holds, which a lane must read at that level alone.
#[test]
fn makearray_region_value_without_singleton_axes_builds_lanes() {
    let (nz, nb) = (3, 2);
    let doc = |nx: i64, region: serde_json::Value, value: serde_json::Value| {
        model(
            json!({"x": {"kind": "interval", "size": nx},
               "z": {"kind": "interval", "size": nz},
               "b": {"kind": "interval", "size": nb}}),
            json!({
                "u": {"type": "unknown", "units": "1", "shape": ["x", "z", "b"], "default": 1.0},
                "c": {"type": "parameter", "units": "1", "shape": ["z"], "default": [0.5, 1.5, 2.5]}
            }),
            json!([
                {"lhs": d_of(json!("u")),
                 "rhs": {"op": "makearray", "args": [],
                         "regions": [[[1, nx], [1, nz], [1, nb]], region],
                         "values": [-1.0, value]}}
            ]),
        )
    };
    // One column: the region runs over the whole lane set `x`, one cell,
    // and the value leaves that axis out, reading `x` at its one cell.
    let one = doc(
        1,
        json!([[1, 1], [1, nz], [1, nb]]),
        json!({"op": "faq", "args": [], "output_idx": ["k", "l"],
               "ranges": {"k": [1, nz], "l": [1, nb]},
               "expr": {"op": "*", "args": [ix("c", vec![json!("k")]),
                                            ix("u", vec![json!(1), json!("k"), json!("l")])]}}),
    );
    let prog = program(&one, Compiler::Native);
    // Lanes over `z` alone keep `x` as an axis of one cell inside each lane;
    // lanes over `x` make it a lane set of one cell.
    for sets in [&["z"][..], &["x"][..], &["x", "z"][..]] {
        let lanes = prog
            .lanes(columns(sets), 4)
            .expect("a region value without its axis of one cell builds lanes");
        let ext: Vec<i64> = sets
            .iter()
            .map(|s| if *s == "x" { 1 } else { nz })
            .collect();
        assert_lanes_match(&prog, &lanes, &ext, 0.5);
    }
    // Three columns: the region holds level 2 only, and the value leaves
    // the vertical axis out; elsewhere the first region's -1 stands.
    let three = doc(
        3,
        json!([[1, 3], [2, 2], [1, nb]]),
        json!({"op": "faq", "args": [], "output_idx": ["i", "l"],
               "ranges": {"i": {"from": "x"}, "l": [1, nb]},
               "expr": {"op": "*", "args": [ix("c", vec![json!(2)]),
                                            ix("u", vec![json!("i"), json!(2), json!("l")])]}}),
    );
    let prog = program(&three, Compiler::Native);
    let lanes = prog
        .lanes(columns(&["x"]), 4)
        .expect("a region value without a vertical singleton axis builds lanes");
    assert_lanes_match(&prog, &lanes, &[3], 0.5);
}

/// What leaving out a region's singleton axis does not admit. Off that
/// axis's one cell the value is never read: with no other region there, the
/// lanes hold the zero the whole-domain program holds. A read at a fixed
/// cell of a lane set that has others is not local.
#[test]
fn makearray_region_value_without_singleton_axes_admits_nothing_else() {
    let (nz, nb) = (3, 2);
    let doc = |nx: i64, rhs: serde_json::Value| {
        model(
            json!({"x": {"kind": "interval", "size": nx},
               "z": {"kind": "interval", "size": nz},
               "b": {"kind": "interval", "size": nb}}),
            json!({"u": {"type": "unknown", "shape": ["x", "z", "b"], "default": 1.0}}),
            json!([{"lhs": d_of(json!("u")), "rhs": rhs}]),
        )
    };
    let one_region = |z: serde_json::Value| {
        json!({"op": "makearray", "args": [],
               "regions": [[[1, 3], z, [1, nb]]],
               "values": [faq_node(&["i", "l"], json!({"i": {"from": "x"}, "l": [1, nb]}),
                   ix("u", vec![json!("i"), json!(3), json!("l")]))]})
    };
    let prog = program(&doc(3, one_region(json!([3, 3]))), Compiler::Native);
    let lanes = prog.lanes(columns(&["x"]), 4).expect("column lanes");
    assert_lanes_match(&prog, &lanes, &[3], 0.5);
    let (gu, fs) = (varied(prog.layout().u_len), prog.default_forcing());
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let mut du = vec![f64::NAN; prog.layout().u_len];
    prog.eval_into(&gu, &[], &p, 0.5, &fs, &mut du, &mut prog.new_workspace())
        .expect("whole-domain eval");
    assert_eq!(
        du.iter().filter(|v| **v == 0.0).count(),
        (3 * (nz - 1) * nb) as usize,
        "every level but the region's is zero"
    );

    // Whole-domain region placement refuses a value that leaves out an
    // axis of two cells.
    let wide = doc(3, one_region(json!([2, 3])));
    let err = esm_problem(
        &wide,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect_err("native whole-domain compilation refuses the region");
    assert!(
        err.to_string()
            .contains("makearray: region value box does not match the region"),
        "{err}"
    );

    // `u[1, k, l]` is every lane's own cell only where `x` has one cell.
    let fixed = |nx| {
        doc(
            nx,
            faq_node(
                &["i", "k", "l"],
                json!({"i": {"from": "x"}, "k": {"from": "z"}, "l": {"from": "b"}}),
                ix("u", vec![json!(1), json!("k"), json!("l")]),
            ),
        )
    };
    let prog = program(&fixed(1), Compiler::Native);
    let lanes = prog.lanes(columns(&["x"]), 2).expect("one column");
    assert_lanes_match(&prog, &lanes, &[1], 0.5);
    let err = program(&fixed(2), Compiler::Native)
        .lanes(columns(&["x"]), 2)
        .expect_err("a read of another column's cell is not local");
    assert!(err.to_string().contains("off its own lane's cell"), "{err}");
}

#[test]
fn lanes_read_a_whole_makearray_observed_with_an_omitted_singleton_axis() {
    let nz = 3;
    let doc = model(
        json!({"x": {"kind": "interval", "size": 1}, "z": {"kind": "interval", "size": nz}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "z"], "default": 1.0},
            "v": {"type": "unknown", "units": "1", "shape": ["x", "z"]},
            "rate": {"type": "parameter", "units": "1/s", "default": 0.5}
        }),
        json!([
            {"lhs": "v", "rhs": {"op": "makearray", "args": [],
                "regions": [[[1, 1], [1, nz]]],
                "values": [faq_node(&["k"], json!({"k": [1, nz]}),
                    ix("u", vec![json!(1), json!("k")]))]}},
            {"lhs": d_of(json!("u")), "rhs": faq_node(&["i", "k"],
                json!({"i": {"from": "x"}, "k": {"from": "z"}}),
                json!({"op": "*", "args": ["rate", ix("v", vec![json!("i"), json!("k")])]}))}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    for (set, extent, capacity) in [("x", 1, 4), ("z", nz, 1)] {
        let lanes = prog.lanes(columns(&[set]), capacity).expect("column lanes");
        assert_lanes_match(&prog, &lanes, &[extent], 0.5);
    }
}

/// A `makearray` whose region values are array `faq`s that are filtered or
/// contract, each of its region's extent: a band of the vertical (non-lane)
/// axis that starts above 1, and a single level, the level also by a value
/// whose own range starts elsewhere.
#[test]
fn makearray_faq_region_values_build_lanes() {
    let (nx, ny, nz) = (3, 2, 4);
    let u3 = |k: serde_json::Value| ix("u", vec![json!("i"), json!("j"), k]);
    let all = |n: i64| json!([1, n]);
    let doc = |k4: serde_json::Value| {
        model(
            json!({"x": {"kind": "interval", "size": nx},
               "y": {"kind": "interval", "size": ny},
               "z": {"kind": "interval", "size": nz}}),
            json!({
                "u": {"type": "unknown", "units": "1", "shape": ["x", "y", "z"], "default": 1.0},
                "v": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
                "c": {"type": "parameter", "units": "1", "shape": ["z"], "default": [0.5, 1.5, 2.5, 3.5]}
            }),
            json!([
                {"lhs": d_of(json!("u")),
                 "rhs": {"op": "makearray", "args": [],
                         "regions": [
                             [all(nx), all(ny), all(nz)],
                             [all(nx), all(ny), [2, 3]],
                             [all(nx), all(ny), [4, 4]]],
                         "values": [
                             -1.0,
                             // A filtered band on levels 2..3.
                             {"op": "faq", "args": [], "output_idx": ["i", "j", "k"],
                              "ranges": {"i": {"from": "x"}, "j": {"from": "y"}, "k": [2, 3]},
                              "filter": {"op": "!=", "args": ["i", "k"]},
                              "expr": {"op": "*", "args": [ix("c", vec![json!("k")]), u3(json!("k"))]}},
                             // Level 4 holds a column sum over `m`.
                             {"op": "faq", "args": [], "output_idx": ["i", "j", "k"],
                              "ranges": {"i": {"from": "x"}, "j": {"from": "y"}, "k": k4, "m": {"from": "z"}},
                              "expr": {"op": "*", "args": ["k", ix("c", vec![json!("m")]), u3(json!("m"))]}}
                         ]}},
                {"lhs": d_of(json!("v")),
                 "rhs": {"op": "makearray", "args": [],
                         "regions": [[all(nx), all(ny)]],
                         "values": [
                             {"op": "faq", "args": [], "output_idx": ["i", "j"],
                              "ranges": {"i": {"from": "x"}, "j": {"from": "y"}, "m": {"from": "z"}},
                              "filter": {"op": "!=", "args": ["m", "i"]},
                              "expr": {"op": "*", "args": ["j", u3(json!("m"))]}}
                         ]}}
            ]),
        )
    };
    let prog = program(&doc(json!([4, 4])), Compiler::Native);
    let lanes = prog
        .lanes(columns(&["x", "y"]), 4)
        .expect("a makearray of filtered and contracted faq values builds column lanes");
    assert_lanes_match(&prog, &lanes, &[nx, ny], 0.5);
    // A value whose own range starts elsewhere fills the region in order
    // (esm-spec §4.3.2): here `k` is 1 at level 4.
    let prog = program(&doc(json!([1, 1])), Compiler::Native);
    let lanes = prog
        .lanes(columns(&["x", "y"]), 4)
        .expect("a value of the region's extent builds column lanes");
    assert_lanes_match(&prog, &lanes, &[nx, ny], 0.5);
}

#[test]
fn a_makearray_region_faq_keeps_its_const_reads_inside_the_region() {
    let (nx, nz) = (3, 4);
    let read = json!({"op": "index", "args": [
        {"op": "makearray", "args": [], "regions": [[[1, nx], [1, nz]], [[1, nx], [2, 3]]],
         "values": [-1.0, faq_node(&["i", "k"], json!({"i": {"from": "x"}, "k": [2, 3]}),
             ix("c", vec![json!({"op": "-", "args": ["k", 1]})]))]},
        "i", "k"
    ]});
    let doc = model(
        json!({"x": {"kind": "interval", "size": nx},
               "z": {"kind": "interval", "size": nz}}),
        json!({
            "u": {"type": "unknown", "shape": ["x", "z"], "default": 1.0},
            "c": {"type": "parameter", "shape": ["z"], "default": [0.5, 1.5, 2.5, 3.5]}
        }),
        json!([{"lhs": d_of(json!("u")),
                "rhs": faq_node(&["i", "k"], json!({"i": {"from": "x"}, "k": {"from": "z"}}), read)}]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog.lanes(columns(&["x"]), 2).expect("column lanes");
    // The region FAQ never reads c[0], even when the lane computes row k=1.
    assert_lanes_match(&prog, &lanes, &[nx], 0.0);
}

/// A makearray whose every region is empty is the zero-element array
/// (esm-spec §4.3.2): its region values are never evaluated, a read of it
/// at any subscript is the zero ghost, and a sum over such reads is 0. The
/// lane programs answer as the interpreter and the whole-domain program do.
#[test]
fn an_all_empty_makearray_builds_lanes_equal_to_the_interpreter() {
    let (nx, nz) = (3, 4);
    let ma = |regions: serde_json::Value, values: serde_json::Value| json!({"op": "makearray", "args": [], "regions": regions, "values": values});
    let at = |a: serde_json::Value, subs: &[&str]| {
        let mut args = vec![a];
        args.extend(subs.iter().map(|s| json!(s)));
        json!({"op": "index", "args": args})
    };
    let ik = || vec![json!("i"), json!("k")];
    // Region values that would fault or misfit if they were evaluated.
    let per_cell = ma(
        json!([[[2, 1]], [[4, 3]]]),
        json!([
            ix("c", vec![json!({"op": "+", "args": ["k", 10]})]),
            ix("u", ik())
        ]),
    );
    let rank_two = ma(json!([[[3, 2], [1, 4]]]), json!([5.0]));
    let sum = faq_node(
        &[],
        json!({"m": {"from": "z"}}),
        at(per_cell.clone(), &["m"]),
    );
    let body = json!({"op": "+", "args": [
        {"op": "-", "args": [ix("u", ik())]},
        at(per_cell, &["k"]),
        at(rank_two, &["i", "k"]),
        sum
    ]});
    let doc = model(
        json!({"x": {"kind": "interval", "size": nx},
               "z": {"kind": "interval", "size": nz}}),
        json!({
            "u": {"type": "unknown", "shape": ["x", "z"], "default": 1.0},
            "c": {"type": "parameter", "shape": ["z"], "default": [0.5, 1.5, 2.5, 3.5]}
        }),
        json!([{"lhs": d_of(json!("u")),
                "rhs": faq_node(&["i", "k"], json!({"i": {"from": "x"}, "k": {"from": "z"}}), body)}]),
    );
    let native = program(&doc, Compiler::Native);
    let interpreted = program(&doc, Compiler::Interpreter);
    let u = varied(native.layout().u_len);
    let want = whole_du(&interpreted, &u, &[]);
    let got = whole_du(&native, &u, &[]);
    assert_eq!(
        want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        got.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
    );
    let neg: Vec<f64> = u.iter().map(|x| -x).collect();
    assert_eq!(want, neg, "every read of the empty makearray is 0");
    let cells = LaneKind::Cells {
        sets: vec!["x".to_string(), "z".to_string()],
    };
    for (kind, ext) in [(columns(&["x"]), vec![nx]), (cells, vec![nx, nz])] {
        let lanes = native
            .lanes(kind, 2)
            .expect("an all-empty makearray has a lane form");
        assert_lanes_match(&native, &lanes, &ext, 0.0);
    }
}

/// An array `faq` whose `args` name only its operand arrays (esm-spec
/// §4.3.1) builds lanes, equal to the whole-domain program. `args` holding
/// anything else is a structured lane refusal, not a wrong value or a panic.
#[test]
fn an_array_faq_carrying_args_builds_lanes_only_for_operand_names() {
    let n = 3;
    let faq = |args: serde_json::Value| {
        json!({"op": "faq", "args": args, "output_idx": ["i"],
               "ranges": {"i": {"from": "x"}},
               "expr": {"op": "*", "args": [-1.0, ix("u", vec![json!("i")])]}})
    };
    let doc_with = |rhs: serde_json::Value| {
        model(
            json!({"x": {"kind": "interval", "size": n}}),
            json!({"u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0}}),
            json!([{"lhs": d_of(json!("u")), "rhs": rhs}]),
        )
    };
    let kind = || LaneKind::Cells {
        sets: vec!["x".to_string()],
    };
    let prog = program(&doc_with(faq(json!(["u"]))), Compiler::Native);
    let lanes = prog.lanes(kind(), 2).expect("aligned whole RHS");
    assert_lanes_match(&prog, &lanes, &[n], 0.5);
    let twice = |args| json!({"op": "*", "args": [2.0, faq(args)]});
    let prog = program(&doc_with(twice(json!(["u"]))), Compiler::Native);
    let lanes = prog
        .lanes(kind(), 2)
        .expect("an operand list is no obstacle");
    assert_lanes_match(&prog, &lanes, &[n], 0.5);
    let prog = program(&doc_with(twice(json!([2.0]))), Compiler::Native);
    let err = prog
        .lanes(kind(), 2)
        .expect_err("args that are not operand names have no lane form");
    assert!(err.to_string().contains("lane:"), "{err}");
    assert!(err.to_string().contains("`args`"), "{err}");
}

/// U19 at mixed times, on the plain and the pre-gathered path, with the
/// padding lanes checked: a 0-d observed of `t`, an array observed of `t`
/// over the lane set, a parameter read the pre-gather hoists, and one whose
/// subscript is an array observed of `t` (`c[i, q[i]]`), which the
/// pre-gather must not hoist, since its program does not compute `q`.
#[test]
fn lanes_at_mixed_times_match_the_whole_domain_program() {
    let n = 7;
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}, "y": {"kind": "interval", "size": 2}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "c": {"type": "parameter", "units": "1", "shape": ["x", "y"],
                  "default": [[0.5, 5.0], [1.5, 6.0], [2.5, 7.0], [3.5, 8.0],
                              [4.5, 9.0], [5.5, 10.0], [6.5, 11.0]]},
            "k": {"type": "unknown", "units": "1"},
            "g": {"type": "unknown", "units": "1", "shape": ["x"]},
            "q": {"type": "unknown", "units": "1", "shape": ["x"]}
        }),
        json!([
            {"lhs": "k", "rhs": {"op": "+", "args": [1.0, {"op": "sin", "args": ["t"]}]}},
            faq_eq(ix("g", vec![json!("i")]),
                   json!({"op": "*", "args": [ix("c", vec![json!("i"), json!(1)]), "t"]}),
                   json!({"i": {"from": "x"}}), &["i"]),
            faq_eq(ix("q", vec![json!("i")]),
                   json!({"op": "ifelse", "args": [{"op": ">", "args": ["t", 1.0]}, 2, 1]}),
                   json!({"i": {"from": "x"}}), &["i"]),
            faq_eq(
                d_of(ix("u", vec![json!("i")])),
                json!({"op": "+", "args": [
                    {"op": "*", "args": [-1.0, "k", ix("u", vec![json!("i")])]},
                    ix("g", vec![json!("i")]),
                    ix("c", vec![json!("i"), json!(2)]),
                    ix("c", vec![json!("i"), ix("q", vec![json!("i")])])]}),
                json!({"i": {"from": "x"}}),
                &["i"]
            )
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            3,
        )
        .expect("lanes over a time-dependent program");
    assert_eq!(lanes.n_lane_inputs(), 2, "c[i, 1] and c[i, 2] are hoisted");
    let times = [0.25, 3.0, 0.75, 1.5, 0.25, 2.0, 0.5];
    assert_lanes_match_at(&prog, &lanes, &[n], &|c| times[c], true);
    // Equal times: the one-time program.
    assert_lanes_match_at(&prog, &lanes, &[n], &|_| 1.25, true);
    assert_lanes_match(&prog, &lanes, &[n], 1.25);
}

/// An observed of `t` with no lane form (`f[w] = w·t` along a set that is
/// not a lane set, read in `D(u[i]) = Σ_w f[w]·u[i]`) still builds lanes:
/// it stays one whole-domain value per call. The one-time call equals the
/// whole-domain program; a batch at equal times equals the one-time call;
/// a batch at mixed times is an error naming the observed.
#[test]
fn an_observed_of_t_with_no_lane_form_builds_one_time_lanes() {
    let n = 5;
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}, "w": {"kind": "interval", "size": 3}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "f": {"type": "unknown", "units": "1", "shape": ["w"]}
        }),
        json!([
            faq_eq(ix("f", vec![json!("m")]),
                   json!({"op": "*", "args": ["m", "t"]}),
                   json!({"m": {"from": "w"}}), &["m"]),
            {"lhs": d_of(json!("u")),
             "rhs": faq_node(&["i"], json!({"i": {"from": "x"}, "m": {"from": "w"}}),
                 json!({"op": "*", "args": [ix("f", vec![json!("m")]), ix("u", vec![json!("i")])]}))}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            2,
        )
        .expect("an observed of t with no lane form still builds lanes");
    assert_lanes_match(&prog, &lanes, &[n], 0.75);
    assert_lanes_match_at(&prog, &lanes, &[n], &|_| 0.75, true);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let lay = lanes.layout().clone();
    let u = vec![1.0; lay.u_len];
    let mut du = vec![f64::NAN; lay.u_len];
    let mut ws = lanes.new_workspace();
    let cells = [1, 2];
    let mixed = |r: Result<(), RhsError>| match r {
        Err(e @ RhsError::MixedTimes { .. }) => {
            let msg = e.to_string();
            assert!(msg.contains("the observed `M.f`"), "{msg}");
            assert!(!msg.contains("state derivative"), "{msg}");
        }
        other => panic!("expected a mixed-times error, got {other:?}"),
    };
    mixed(lanes.eval_times_into(&u, &[], &p, &[0.5, 1.0], &fs, &cells, 2, &mut du, &mut ws));
    let mut inputs = lanes.lane_inputs();
    lanes
        .gather_lane_inputs(&mut inputs, &p, 0.5, &fs, &cells, 2)
        .expect("gather");
    mixed(lanes.eval_gathered_times_into(
        &u,
        &[],
        &inputs,
        &p,
        &[0.5, 1.0],
        &cells,
        2,
        &mut du,
        &mut ws,
    ));
    // One lane asked for: the padding lane's time is not compared.
    lanes
        .eval_times_into(&u, &[], &p, &[0.5, 1.0], &fs, &cells, 1, &mut du, &mut ws)
        .expect("one lane is never at mixed times");
}

/// Two observeds of `t`: `s = faq{…}` over the lane set has a lane form
/// and is computed per lane, while `g`, over a set that is not a lane set
/// (read through a contraction), has none and stays one whole-domain value
/// per call. Every call at one time equals the whole-domain program, and a
/// batch at mixed times is an error naming `g` alone.
#[test]
fn only_the_observeds_of_t_with_no_lane_form_stay_whole_domain() {
    let n = 5;
    let body = |k: f64, i: &str| json!({"op": "cos", "args": [{"op": "+", "args": ["t", {"op": "*", "args": [k, i]}]}]});
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}, "w": {"kind": "interval", "size": 3}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "s": {"type": "unknown", "units": "1", "shape": ["x"]},
            "g": {"type": "unknown", "units": "1", "shape": ["w"]}
        }),
        json!([
            {"lhs": "s", "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}), body(0.5, "i"))},
            {"lhs": "g", "rhs": faq_node(&["m"], json!({"m": {"from": "w"}}), body(0.25, "m"))},
            {"lhs": d_of(json!("u")),
             "rhs": faq_node(&["i"], json!({"i": {"from": "x"}, "m": {"from": "w"}}),
                 json!({"op": "*", "args": [ix("s", vec![json!("i")]),
                     ix("g", vec![json!("m")]), ix("u", vec![json!("i")])]}))}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            2,
        )
        .expect("lanes");
    assert_lanes_match(&prog, &lanes, &[n], 0.75);
    assert_lanes_match_at(&prog, &lanes, &[n], &|_| 0.75, true);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let u = vec![1.0; lanes.layout().u_len];
    let mut du = vec![f64::NAN; lanes.layout().u_len];
    let mut ws = lanes.new_workspace();
    match lanes.eval_times_into(&u, &[], &p, &[0.5, 1.0], &fs, &[1, 2], 2, &mut du, &mut ws) {
        Err(e @ RhsError::MixedTimes { .. }) => {
            let msg = e.to_string();
            assert!(msg.contains("M.g"), "{msg}");
            assert!(!msg.contains("M.s"), "{msg}");
        }
        other => panic!("expected a mixed-times error, got {other:?}"),
    }
}

/// An observed of `t` declared with no shape and defined whole by an array
/// `faq` over an interval (the planner's derivative observeds, `_dt_x =
/// faq{…}` over `[1, n]`), where another index set has the same length:
/// its axis is the set the body reads the output index along, so the lane
/// program computes it per lane, and lanes at their own times equal the
/// whole-domain program.
#[test]
fn an_interval_faq_observed_takes_the_set_its_body_reads() {
    let n = 5;
    let doc = model(
        json!({"x": {"kind": "interval", "size": n}, "w": {"kind": "interval", "size": n}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "s": {"type": "unknown", "units": "1", "shape": ["x"]},
            "g": {"type": "unknown", "units": "1"}
        }),
        json!([
            {"lhs": "s", "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                json!({"op": "cos", "args": [{"op": "+", "args": ["t", "i"]}]}))},
            {"lhs": "g", "rhs": faq_node(&["r"], json!({"r": [1, n]}),
                json!({"op": "*", "args": [2.0, ix("s", vec![json!("r")])]}))},
            {"lhs": d_of(json!("u")),
             "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                 json!({"op": "*", "args": [ix("g", vec![json!("i")]), ix("u", vec![json!("i")])]}))}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            2,
        )
        .expect("lanes");
    let times = [0.25, 3.0, 0.75, 1.5, 0.5];
    assert_lanes_match_at(&prog, &lanes, &[n], &|c| times[c], true);
    assert_lanes_match(&prog, &lanes, &[n], 1.25);
}

/// The lane build of one model: `s` an observed of `t` on `x`, `g` an
/// observed declared with no shape defined by `g_rhs`, and `D(u) = g_read *
/// u` on `x`; `x` and `w` both of length 5.
fn interval_faq_doc(g_rhs: serde_json::Value, g_read: serde_json::Value) -> serde_json::Value {
    model(
        json!({"x": {"kind": "interval", "size": 5}, "w": {"kind": "interval", "size": 5}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "s": {"type": "unknown", "units": "1", "shape": ["x"]},
            "g": {"type": "unknown", "units": "1"}
        }),
        json!([
            {"lhs": "s", "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                json!({"op": "cos", "args": [{"op": "+", "args": ["t", "i"]}]}))},
            {"lhs": "g", "rhs": g_rhs},
            {"lhs": d_of(json!("u")),
             "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                 json!({"op": "*", "args": [g_read, ix("u", vec![json!("i")])]}))}
        ]),
    )
}

/// Whether a call of `lanes` at two different times is refused because the
/// observed `name` is computed over the whole domain once per call.
fn computed_whole(lanes: &LaneProgram, prog: &RhsProgram, name: &str) -> bool {
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let lay = lanes.layout().clone();
    let u = vec![1.0; lay.u_len];
    let mut du = vec![f64::NAN; lay.u_len];
    let mut ws = lanes.new_workspace();
    match lanes.eval_times_into(&u, &[], &p, &[0.5, 1.0], &fs, &[1, 2], 2, &mut du, &mut ws) {
        Ok(()) => false,
        Err(e @ RhsError::MixedTimes { .. }) => e.to_string().contains(name),
        Err(e) => panic!("expected a mixed-times error or none, got {e:?}"),
    }
}

/// An interval `faq` observed's axis takes a set only from the subscript
/// its body reads the output index along: one read only reversed keeps its
/// anonymous axis and is computed over the whole domain, and lanes still equal
/// the whole-domain program.
#[test]
fn an_interval_faq_observed_is_named_only_from_a_plain_read() {
    let reversed = faq_node(
        &["r"],
        json!({"r": [1, 5]}),
        json!({"op": "*", "args": [2.0, ix("s", vec![json!({"op": "-", "args": [6, "r"]})])]}),
    );
    let doc = interval_faq_doc(reversed, ix("g", vec![json!("i")]));
    let prog = program(&doc, Compiler::Native);
    let cells = LaneKind::Cells {
        sets: vec!["x".to_string()],
    };
    let lanes = prog.lanes(cells, 2).expect("lanes");
    assert_lanes_match(&prog, &lanes, &[5], 1.25);
    assert!(computed_whole(&lanes, &prog, "M.g"));
}

/// An observed that reads other cells is computed over the whole domain, where a
/// lane array holds only the batch's lanes: one reading an observed computed
/// per lane takes it over the whole domain too, and one reading a state is
/// refused.
#[test]
fn an_observed_computed_over_the_whole_domain_reads_no_lane_array() {
    let doc = |read: &str| {
        model(
            json!({"x": {"kind": "interval", "size": 5}, "k": {"kind": "interval", "size": 5}}),
            json!({
                "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                "s": {"type": "unknown", "units": "1", "shape": ["x"]},
                "q": {"type": "unknown", "units": "1", "shape": ["k"]}
            }),
            json!([
                {"lhs": "s", "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                    json!({"op": "cos", "args": [{"op": "+", "args": ["t", "i"]}]}))},
                {"lhs": "q", "rhs": faq_node(&["j"], json!({"j": {"from": "k"}}),
                    ix(read, vec![json!({"op": "-", "args": [6, "j"]})]))},
                {"lhs": d_of(json!("u")),
                 "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                     json!({"op": "*", "args": [ix("q", vec![json!("i")]), ix("u", vec![json!("i")])]}))}
            ]),
        )
    };
    let prog = program(&doc("s"), Compiler::Native);
    let lanes = prog
        .lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()],
            },
            2,
        )
        .expect("lanes");
    assert_lanes_match(&prog, &lanes, &[5], 1.25);
    assert!(computed_whole(&lanes, &prog, "M.q"));
    let prog = program(&doc("u"), Compiler::Native);
    assert!(
        prog.lanes(
            LaneKind::Cells {
                sets: vec!["x".to_string()]
            },
            2
        )
        .is_err()
    );
}

/// Shape-less elementwise observeds align their operands by index-set name
/// (esm-spec §4.3.4) in the whole-domain program, native and interpreter: a
/// transposed operand, a shape-less operand over a transposed one, and a
/// subset operand on the trailing axis (the conformance fixture
/// `lanes_elementwise_by_name`), checked cell by cell against the formula.
#[test]
fn shapeless_elementwise_observeds_align_by_name_in_the_whole_domain() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/conformance/range_restricted_rhs/fixtures/lanes_elementwise_by_name.esm"
    );
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json");
    let (nlon, nlat) = (4usize, 3usize);
    let t = 0.75f64;
    for compiler in [Compiler::Native, Compiler::Interpreter] {
        let prog = program(&doc, compiler);
        let n = prog.layout().u_len;
        assert_eq!(n, nlon * nlat);
        let u = varied(n);
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let fs = prog.default_forcing();
        let mut du = vec![f64::NAN; n];
        let mut ws = prog.new_workspace();
        prog.eval_into(&u, &[], &p, t, &fs, &mut du, &mut ws)
            .expect("whole-domain eval");
        let block = prog.layout().block("M.A").expect("A");
        for i in 1..=nlon {
            for j in 1..=nlat {
                let s = block.slot(&[i as i64, j as i64]).expect("slot");
                let a = u[s];
                let b = 10.0 * j as f64 + i as f64;
                let c = 0.5 * j as f64;
                let e = t.cos() * a + t.cos() * b + 0.3 * a * a + c + (2.0 * b + c);
                let want = 0.01 * e;
                assert!(
                    (du[s] - want).abs() <= 1e-12 * want.abs(),
                    "{compiler:?} A[{i},{j}]: {} vs {want}",
                    du[s]
                );
            }
        }
    }
}

/// A tile's owned and storage range along its one cut axis.
type TileRanges = ((i64, i64), (i64, i64));

/// Every tile `owned..storage` of `prog` along the cut axis `set` (the only
/// decomposed axis of `dec`) writes its owned rows of every state bit for bit
/// as the whole-domain program does at `t`.
fn tiles_match_whole(
    prog: &RhsProgram,
    dec: &Decomposition,
    set: &str,
    tiles: &[TileRanges],
    t: f64,
) {
    let whole = prog.layout().clone();
    let gu = varied(whole.u_len);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut want = vec![f64::NAN; whole.u_len];
    let mut ws = prog.new_workspace();
    prog.eval_into(&gu, &[], &p, t, &fs, &mut want, &mut ws)
        .expect("whole-domain eval");
    // Every multi-index of the box `b`, first index fastest.
    fn each(b: &[(i64, i64)], f: &mut dyn FnMut(&[i64])) {
        let mut g: Vec<i64> = b.iter().map(|r| r.0).collect();
        if b.iter().any(|r| r.0 > r.1) {
            return;
        }
        loop {
            f(&g);
            let mut d = 0;
            loop {
                if d == b.len() {
                    return;
                }
                g[d] += 1;
                if g[d] <= b[d].1 {
                    break;
                }
                g[d] = b[d].0;
                d += 1;
            }
        }
    }
    for &(owned, storage) in tiles {
        let bx = TileBox {
            owned: vec![(set.to_string(), owned.0..=owned.1)],
            storage: vec![(set.to_string(), storage.0..=storage.1)],
        };
        let tile = prog.tile(dec, &bx).expect("tiles");
        let lay = tile.layout().clone();
        let mut u = vec![f64::NAN; lay.u_len];
        for (b, wb) in lay.u.iter().zip(&whole.u) {
            assert_eq!(b.name, wb.name);
            each(&b.storage, &mut |g| {
                if let (Some(s), Some(w)) = (b.slot(g), wb.slot(g)) {
                    u[s] = gu[w];
                }
            });
        }
        let mut du = vec![f64::NAN; lay.u_len];
        let mut ws = tile.new_workspace();
        tile.eval_into(&u, &[], &p, t, &fs, &mut du, &mut ws)
            .expect("tile eval");
        for (b, wb) in lay.u.iter().zip(&whole.u) {
            each(&b.owned, &mut |g| {
                let (s, w) = (b.slot(g).unwrap(), wb.slot(g).unwrap());
                assert_eq!(
                    du[s].to_bits(),
                    want[w].to_bits(),
                    "tile {owned:?}: {}{g:?}",
                    b.name
                );
            });
        }
    }
}

fn cut(set: &str) -> Decomposition {
    Decomposition {
        axes: vec![AxisCut {
            index_set: set.to_string(),
            period: None,
        }],
        faces: Vec::new(),
    }
}

#[test]
fn an_inferred_observed_over_shared_sizes_tiles_along_its_set() {
    // `E` is declared with no shape and defined over `lon x lat`; `gf_lon`
    // and `ring_y` share those sizes, so only the inferred axes name `E`'s,
    // which makes `E` cut along `lon` like the state that reads it with a
    // one-cell offset.
    let (nlon, nlat) = (8, 3);
    let r2 = json!({"i": {"from": "lon"}, "j": {"from": "lat"}});
    let doc = model(
        json!({
            "lon": {"kind": "interval", "size": nlon},
            "lat": {"kind": "interval", "size": nlat},
            "gf_lon": {"kind": "interval", "size": nlon},
            "ring_y": {"kind": "interval", "size": nlat}
        }),
        json!({
            "A": {"type": "unknown", "units": "1", "shape": ["lon", "lat"], "default": 1.0},
            "E": {"type": "unknown", "units": "1"},
            "k": {"type": "parameter", "units": "1", "default": 0.1}
        }),
        json!([
            {"lhs": "E", "rhs": {"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": r2,
                "expr": {"op": "*", "args": [
                    ix("A", vec![json!("i"), json!("j")]),
                    {"op": "cos", "args": [{"op": "+", "args": ["t", "i", {"op": "*", "args": [0.5, "j"]}]}]}
                ]}}},
            faq_eq(
                d_of(ix("A", vec![json!("i"), json!("j")])),
                json!({"op": "*", "args": [{"op": "-", "args": ["k"]}, ix("A", vec![json!("i"), json!("j")])]}),
                json!({"i": [1, 1], "j": {"from": "lat"}}),
                &["i", "j"]
            ),
            faq_eq(
                d_of(ix("A", vec![json!("i"), json!("j")])),
                json!({"op": "-", "args": [
                    ix("E", vec![json!({"op": "-", "args": ["i", 1]}), json!("j")]),
                    {"op": "*", "args": ["k", ix("A", vec![json!("i"), json!("j")])]}
                ]}),
                json!({"i": [2, nlon], "j": {"from": "lat"}}),
                &["i", "j"]
            )
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    tiles_match_whole(
        &prog,
        &cut("lon"),
        "lon",
        &[((1, 3), (1, 3)), ((4, 6), (3, 6)), ((7, 8), (6, 8))],
        0.7,
    );
}

#[test]
fn indexed_operator_uses_the_callers_subscript() {
    let mut doc = model(
        json!({"x": {"kind": "interval", "size": 8}}),
        json!({"u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0}}),
        json!([faq_eq(
            d_of(ix("u", vec![json!("i")])),
            json!({"op": "apply_operator", "args": [], "name": "outer",
                "bindings": {"v": "u", "p": {"op": "-", "args": ["i", 1]}}}),
            json!({"i": {"from": "x"}}),
            &["i"]
        )]),
    );
    doc["esm"] = json!("2.4.0");
    // outer indexes at p = i - 1, while inner binds its own p to 2.
    doc["models"]["M"]["operators"] = json!({
        "outer": {"params": ["v", "p"], "body": {"op": "index", "args": [
            {"op": "apply_operator", "args": [], "name": "inner",
             "bindings": {"v": "v", "p": 2}}, "p"]}},
        "inner": {"params": ["v", "p"], "body": {"op": "faq", "args": [],
            "output_idx": ["j"], "ranges": {"j": [1, 8]},
            "expr": {"op": "+", "args": [ix("v", vec![json!("j")]), "p"]}}}
    });
    tiles_match_whole(
        &program(&doc, Compiler::Native),
        &cut("x"),
        "x",
        &[((1, 3), (0, 3)), ((4, 6), (3, 6)), ((7, 8), (6, 8))],
        0.0,
    );
}

/// A definition's parameter `i` that shadows a loop symbol `i`, of its own body
/// (`held`) or around the call (`at`, called at `i - 1`), is the argument
/// (esm-spec §9.6.3 constraint 5): the whole-domain program, its tiles and its
/// lanes all read the array at it.
#[test]
fn a_parameter_that_shadows_a_loop_symbol_is_read_at_its_argument() {
    let n = 8;
    let call = |name: &str, i: serde_json::Value| json!({"op": "apply_operator", "args": [], "name": name, "bindings": {"v": "u", "i": i}});
    let built = |rhs: serde_json::Value| {
        let mut doc = model(
            json!({"x": {"kind": "interval", "size": n}}),
            json!({
                "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                "k": {"type": "parameter", "units": "1", "default": 0.5}
            }),
            json!([faq_eq(
                d_of(ix("u", vec![json!("i")])),
                rhs,
                json!({"i": {"from": "x"}}),
                &["i"]
            )]),
        );
        doc["esm"] = json!("2.4.0");
        doc["models"]["M"]["operators"] = json!({
            "at": {"params": ["v", "i"], "body": ix("v", vec![json!("i")])},
            "held": {"params": ["v", "i"], "body": {"op": "+", "args": [
                ix("v", vec![json!("i")]),
                {"op": "faq", "args": [], "output_idx": [], "ranges": {"i": [1, 2]}, "expr": 3.0}
            ]}}
        });
        // Only the outer call binds i to an offset. Each body forwards i by name.
        for (name, next) in [("first", "second"), ("second", "at")] {
            doc["models"]["M"]["operators"][name] = json!({
                "params": ["v", "i"], "body": {"op": "apply_operator", "args": [],
                    "name": next, "bindings": {"v": "v", "i": "i"}}
            });
        }
        program(&doc, Compiler::Native)
    };
    let prog = built(json!({"op": "-", "args": [
        call("held", json!("i")),
        {"op": "*", "args": ["k", call("at", json!({"op": "-", "args": ["i", 1]}))]}
    ]}));
    let u = varied(n);
    let want: Vec<f64> = (0..n)
        .map(|c| u[c] + 6.0 - 0.5 * if c == 0 { 0.0 } else { u[c - 1] })
        .collect();
    assert_eq!(whole_du(&prog, &u, &[]), want);
    tiles_match_whole(
        &prog,
        &cut("x"),
        "x",
        &[((1, 3), (0, 3)), ((4, 6), (3, 6)), ((7, 8), (6, 8))],
        0.0,
    );
    let forwarded = built(call("first", json!({"op": "-", "args": ["i", 1]})));
    let mut shifted = vec![0.0];
    shifted.extend_from_slice(&u[..n - 1]);
    assert_eq!(whole_du(&forwarded, &u, &[]), shifted);

    // A cell lane reads its own cell alone.
    let prog = built(call("held", json!("i")));
    let lanes = prog.lanes(cells_x(), 3).expect("lanes");
    assert_lanes_match(&prog, &lanes, &[n as i64], 0.0);
}

/// An array over one lane set read where another lane set carries the lane
/// (`wy[j]` with the lane on `i`, as reseact's latitude coordinates in its
/// solar zenith angle): every lane reads its own cell's value, with the lane
/// sets in either order. (The Julia lane rewrite read lane 1's.)
#[test]
fn lanes_read_an_array_over_another_lane_set_at_their_own_cells() {
    let (nx, ny) = (3, 4);
    let xy = json!({"i": {"from": "x"}, "j": {"from": "y"}});
    let doc = model(
        json!({"x": {"kind": "interval", "size": nx}, "y": {"kind": "interval", "size": ny}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0},
            "wy": {"type": "unknown", "units": "1", "shape": ["y"]},
            "wx": {"type": "unknown", "units": "1", "shape": ["x"]},
            "cy": {"type": "parameter", "units": "1", "shape": ["y"], "default": [1.0, 10.0, 100.0, 1000.0]},
            "cx": {"type": "parameter", "units": "1", "shape": ["x"], "default": [2.0, 3.0, 5.0]}
        }),
        json!([
            {"lhs": "wy", "rhs": faq_node(&["j"], json!({"j": {"from": "y"}}),
                json!({"op": "*", "args": [2.0, ix("cy", vec![json!("j")])]}))},
            {"lhs": "wx", "rhs": faq_node(&["i"], json!({"i": {"from": "x"}}),
                json!({"op": "+", "args": [1.0, ix("cx", vec![json!("i")])]}))},
            faq_eq(d_of(ix("u", vec![json!("i"), json!("j")])),
                json!({"op": "*", "args": [-1.0, ix("wy", vec![json!("j")]), ix("wx", vec![json!("i")]),
                    ix("u", vec![json!("i"), json!("j")])]}), xy, &["i", "j"])
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    // Capacity 4 fills every batch of the 12 cells; 5 leaves the last one
    // padded.
    for (sets, ext) in [(vec!["x", "y"], [nx, ny]), (vec!["y", "x"], [ny, nx])] {
        for capacity in [4, 5] {
            let lanes = prog
                .lanes(
                    LaneKind::Cells {
                        sets: sets.iter().map(|s| s.to_string()).collect(),
                    },
                    capacity,
                )
                .expect("lanes build");
            assert_lanes_match(&prog, &lanes, &ext, 0.75);
        }
    }
}

/// #840: a document with a state over other index sets than the lane sets.
/// `a(x)` decays (`D(a[i]) = -k·a[i]`); `b(x, z)` is carried (`D(b) = 0`)
/// unless `b_rhs` gives its rows.
fn carried_doc(a_rhs: serde_json::Value, b_rhs: Option<serde_json::Value>) -> serde_json::Value {
    let x = json!({"i": {"from": "x"}});
    let xz = json!({"i": {"from": "x"}, "j": {"from": "z"}});
    let b_eq = match b_rhs {
        Some(r) => faq_eq(
            d_of(ix("b", vec![json!("i"), json!("j")])),
            r,
            xz,
            &["i", "j"],
        ),
        None => json!({"lhs": d_of(json!("b")), "rhs": 0.0}),
    };
    model(
        json!({"x": {"kind": "interval", "size": 4}, "z": {"kind": "interval", "size": 3}}),
        json!({
            "a": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "b": {"type": "unknown", "units": "1", "shape": ["x", "z"], "default": 2.0},
            "k": {"type": "parameter", "units": "1", "default": 0.5}
        }),
        json!([
            faq_eq(d_of(ix("a", vec![json!("i")])), a_rhs, x, &["i"]),
            b_eq
        ]),
    )
}

/// [`carried_doc`] with `b`'s rule `D(b) = b_rhs` over the whole array.
fn carried_whole(a_rhs: serde_json::Value, b_rhs: serde_json::Value) -> serde_json::Value {
    let mut doc = carried_doc(a_rhs, None);
    doc["models"]["M"]["equations"][1]["rhs"] = b_rhs;
    doc
}

fn cells_x() -> LaneKind {
    LaneKind::Cells {
        sets: vec!["x".to_string()],
    }
}

/// #840: `cells` lanes over `x` leave out a state over `x × z` that no lane
/// rule reads and whose rows are zero (`D(b) = 0`): the layout holds `a`
/// alone, and `a`'s rows are bitwise those of the whole-domain program.
#[test]
fn cell_lanes_leave_out_a_carried_state_over_other_sets() {
    let a_rhs = json!({"op": "*", "args": [-1.0, "k", ix("a", vec![json!("i")])]});
    // Every zero form: a literal, a negated zero and a sum of zeros, nested.
    let zero_sum = json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"m": {"from": "z"}},
        "expr": 0.0});
    let docs = [
        carried_doc(a_rhs.clone(), None),
        carried_doc(a_rhs.clone(), Some(json!(0.0))),
        carried_whole(a_rhs.clone(), json!({"op": "-", "args": [0]})),
        carried_doc(a_rhs.clone(), Some(json!({"op": "-", "args": [zero_sum]}))),
    ];
    for doc in &docs {
        let prog = program(doc, Compiler::Native);
        for capacity in [8, 3] {
            let lanes = prog.lanes(cells_x(), capacity).expect("lanes over x");
            let lay = lanes.layout();
            let names: Vec<&str> = lay
                .u
                .iter()
                .chain(&lay.aux)
                .map(|b| b.name.as_str())
                .collect();
            assert_eq!(names, ["M.a"], "the layout holds `a` only");
            assert_eq!(lay.u_len, capacity);
            assert_lanes_match(&prog, &lanes, &[4], 0.75);
        }
    }
}

/// #840: a state over other index sets that a lane rule reads, or whose own
/// rows are not zero, is still refused, by the state and the rule.
#[test]
fn cell_lanes_refuse_a_state_over_other_sets_a_rule_reads() {
    let a_reads_b = json!({"op": "+", "args": [
        {"op": "*", "args": [-1.0, "k", ix("a", vec![json!("i")])]},
        ix("b", vec![json!("i"), json!(2)])]});
    let a_rhs = json!({"op": "*", "args": [-1.0, "k", ix("a", vec![json!("i")])]});
    let b_decays = json!({"op": "*", "args": [-1.0, "k", ix("b", vec![json!("i"), json!("j")])]});
    // A left-hand side's filter that reads `b`.
    let mut filtered_a = carried_doc(a_rhs.clone(), None);
    filtered_a["models"]["M"]["equations"][0]["lhs"]["filter"] =
        json!({"op": ">", "args": [ix("b", vec![json!("i"), json!(1)]), 0.0]});
    // A fold of zeros under `max` is not taken as zero: filtered out, it is
    // -Inf.
    let max_zero = json!({"op": "faq", "args": [], "output_idx": [], "ranges": {"m": {"from": "z"}},
        "expr": 0.0, "reduce": "max"});
    for (doc, rule) in [
        (carried_doc(a_reads_b, None), "D(M.a)"),
        (carried_doc(a_rhs.clone(), Some(b_decays)), "D(M.b)"),
        (carried_doc(a_rhs.clone(), Some(json!(1.0))), "D(M.b)"),
        (filtered_a, "D(M.a)"),
        (carried_doc(a_rhs, Some(max_zero)), "D(M.b)"),
    ] {
        let prog = program(&doc, Compiler::Native);
        let Err(SimulateError::RangeRestriction { code, message: msg }) = prog.lanes(cells_x(), 4)
        else {
            panic!("{rule}: expected range_box_invalid");
        };
        assert_eq!(code, "range_box_invalid", "{msg}");
        assert!(msg.contains("`M.b`"), "names the state: {msg}");
        assert!(msg.contains(&format!("`{rule}`")), "names the rule: {msg}");
    }
}

/// #840: an unused array observed defined by a bare-index left-hand side
/// (`d[j] = faq{j}(b[1, j])`) that reads only the carried `b` is dropped with
/// it.
#[test]
fn cell_lanes_drop_a_bare_index_observed_of_a_carried_state() {
    let a_rhs = json!({"op": "*", "args": [-1.0, "k", ix("a", vec![json!("i")])]});
    let mut doc = carried_doc(a_rhs, None);
    let m = &mut doc["models"]["M"];
    m["variables"]["d"] = json!({"type": "unknown", "units": "1", "shape": ["z"]});
    m["equations"].as_array_mut().unwrap().push(json!({
        "lhs": ix("d", vec![json!("j")]),
        "rhs": {"op": "faq", "args": [], "output_idx": ["j"], "ranges": {"j": {"from": "z"}},
            "expr": ix("b", vec![json!(1), json!("j")])}
    }));
    let prog = program(&doc, Compiler::Native);
    let lanes = prog.lanes(cells_x(), 4).expect("lanes over x");
    let lay = lanes.layout();
    let names: Vec<&str> = lay
        .u
        .iter()
        .chain(&lay.aux)
        .map(|b| b.name.as_str())
        .collect();
    assert_eq!(names, ["M.a"], "the layout holds `a` only");
    assert_lanes_match(&prog, &lanes, &[4], 0.75);
}

/// A selected `xla` program's emission fragment speaks the program's own
/// layout: read through [`earthsci_ast::StateBinding::program`] and written
/// at each block's offset, it gives what `eval_into` gives. The selection
/// keeps `B.acc` in `u` and moves `A.w` to `aux`, so the program's `u` is not
/// the compiled model's state vector (where `A.w` comes first): an offset in
/// the model's layout would land `acc`'s block one place off, past `du`'s end.
#[cfg(feature = "xla")]
#[test]
fn a_selected_xla_programs_fragment_writes_the_programs_own_du() {
    use earthsci_ast::{FragmentArgs, StateBinding, rhs_program_compiled};
    if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
        eprintln!("SKIP: XLA_EXTENSION_DIR is unset");
        return;
    }
    let n = 3;
    let doc = json!({
        "esm": "2.0.0",
        "metadata": {"name": "fragment_select", "authors": ["test"]},
        "index_sets": {"cell": {"kind": "interval", "size": n}},
        "models": {
            "A": {
                "variables": {"w": {"type": "unknown", "units": "1", "default": 0.0}},
                "equations": [{"lhs": d_of(json!("w")), "rhs": 1.0}]
            },
            "B": {
                "variables": {
                    "F": {"type": "parameter", "units": "1", "shape": ["cell"],
                          "default": [1.0, 2.0, 3.0]},
                    "acc": {"type": "unknown", "units": "1", "shape": ["cell"], "default": 0.0}
                },
                "equations": [faq_eq(
                    d_of(ix("acc", vec![json!("i")])),
                    json!({"op": "+", "args": [
                        {"op": "*", "args": ["A.w", ix("acc", vec![json!("i")])]},
                        ix("F", vec![json!("i")])]}),
                    json!({"i": {"from": "cell"}}),
                    &["i"],
                )]
            }
        }
    });
    let prob = esm_problem(
        &doc,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("builds");
    let whole = rhs_program_compiled(&prob, Compiler::Xla).expect("xla program");
    let op = whole
        .select(&RhsSelection {
            writes: Some(vec!["B.acc".to_string()]),
            terms: Some(vec![TermOrigin::Component {
                component: "B".to_string(),
            }]),
        })
        .expect("the selection builds");
    let layout = op.layout().clone();
    assert_eq!(
        (layout.u_len, layout.aux_len),
        (n, 1),
        "`u` is acc, `aux` is w"
    );
    let frag = op.xla_fragment().expect("an xla program has a fragment");
    assert_eq!(frag.du_len(), op.n_states());

    let u = varied(layout.u_len);
    let aux = [0.75];
    let p = op.parameter_vector(&Default::default()).expect("defaults");
    let mut p_padded = p.clone();
    p_padded.resize(frag.params_len(), 0.0);
    let want = whole_du(&op, &u, &aux);

    let b = xla::XlaBuilder::new("selected_fragment");
    let slots = [
        b.parameter(0, xla::ElementType::F64, &[layout.u_len as i64], "u")
            .expect("u"),
        b.parameter(1, xla::ElementType::F64, &[layout.aux_len as i64], "aux")
            .expect("aux"),
    ];
    let pp = b
        .parameter(2, xla::ElementType::F64, &[p_padded.len() as i64], "p")
        .expect("p");
    let t = b.parameter(3, xla::ElementType::F64, &[], "t").expect("t");
    let out = frag
        .emit(
            &b,
            &StateBinding::program(&layout, 0, 1),
            FragmentArgs {
                slots: &slots,
                p: pp,
                t,
                forcing: None,
            },
        )
        .expect("emit");
    assert!(out.checks.is_empty());
    let mut pieces: Vec<xla::XlaOp> = out.blocks.iter().map(|blk| blk.value.clone()).collect();
    let head = pieces.remove(0);
    let comp = head
        .concat_in_dim(&pieces, 0)
        .expect("concat")
        .build()
        .expect("build");
    let client = earthsci_ast::xla_runtime::client().expect("client");
    let exe = client.compile(&comp).expect("compile");
    let res = exe
        .execute::<xla::Literal>(&[
            xla::Literal::vec1(&u),
            xla::Literal::vec1(&aux),
            xla::Literal::vec1(&p_padded),
            xla::Literal::scalar(0.0f64),
        ])
        .expect("execute");
    let flat: Vec<f64> = res[0][0]
        .to_literal_sync()
        .expect("literal")
        .to_vec::<f64>()
        .expect("values");

    let mut got = vec![0.0f64; layout.u_len];
    let mut at = 0;
    for blk in &out.blocks {
        assert!(
            blk.offset + blk.len <= got.len(),
            "{} at {}+{} runs past the program's du of {}",
            blk.name,
            blk.offset,
            blk.len,
            got.len()
        );
        got[blk.offset..blk.offset + blk.len].copy_from_slice(&flat[at..at + blk.len]);
        at += blk.len;
    }
    for (k, (g, w)) in got.iter().zip(&want).enumerate() {
        assert!(
            (g - w).abs() <= 1e-14 * w.abs().max(1.0),
            "du[{k}]: fragment {g} vs eval_into {w}"
        );
    }

    // Any other compiler has no fragment.
    let native = rhs_program(&prob).expect("native program");
    assert!(matches!(
        native.xla_fragment(),
        Err(SimulateError::CompilerUnavailable { .. })
    ));
}

/// An array observed assembled by a makearray whose every region is empty
/// is the zero-element array (esm-spec §4.3.2), its region values never
/// evaluated: every read of it is the zero ghost. Its lane form, over
/// column and cell lanes, answers as the interpreter does.
#[test]
fn an_all_empty_makearray_observed_builds_lanes_equal_to_the_interpreter() {
    let (nx, nz) = (3, 4);
    let ik = || vec![json!("i"), json!("k")];
    for (shape, regions, subs) in [
        (
            json!(["none_x", "none_z"]),
            json!([[[1, 3], [2, 1]], [[5, 4], [1, 4]]]),
            ik(),
        ),
        (
            json!(["none_z"]),
            json!([[[2, 1]], [[4, 3]]]),
            vec![json!("k")],
        ),
    ] {
        let doc = model(
            json!({"x": {"kind": "interval", "size": nx},
                   "z": {"kind": "interval", "size": nz},
                   "none_x": {"kind": "interval", "size": 0},
                   "none_z": {"kind": "interval", "size": 0}}),
            json!({
                "u": {"type": "unknown", "shape": ["x", "z"], "default": 1.0},
                "w": {"type": "unknown", "shape": shape}
            }),
            json!([
                {"lhs": "w", "rhs": {"op": "makearray", "args": [], "regions": regions,
                    "values": [ix("u", vec![json!(1), json!(1)]), 7.0]}},
                {"lhs": d_of(json!("u")),
                 "rhs": faq_node(&["i", "k"], json!({"i": {"from": "x"}, "k": {"from": "z"}}),
                    json!({"op": "-", "args": [ix("w", subs), ix("u", ik())]}))}
            ]),
        );
        let native = program(&doc, Compiler::Native);
        let u = varied(native.layout().u_len);
        let want = whole_du(&program(&doc, Compiler::Interpreter), &u, &[]);
        assert_eq!(
            want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            whole_du(&native, &u, &[])
                .iter()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>()
        );
        assert_eq!(want, u.iter().map(|x| -x).collect::<Vec<_>>());
        let cells = LaneKind::Cells {
            sets: vec!["x".to_string(), "z".to_string()],
        };
        for (kind, ext) in [(columns(&["x"]), vec![nx]), (cells, vec![nx, nz])] {
            let lanes = native
                .lanes(kind, 2)
                .expect("an all-empty makearray observed has a lane form");
            assert_lanes_match(&native, &lanes, &ext, 0.0);
        }
    }
}

fn op(name: &str, args: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"op": name, "args": args})
}

/// The bounds of a region, per axis.
type Cuboid = Vec<(i64, i64)>;

/// The region layouts a lane's lookup is tried on, over `n` cells an axis, and
/// how many axes they have.
fn region_layout(name: &str, n: i64) -> (Vec<Cuboid>, usize) {
    let one = |f: &dyn Fn(i64) -> (i64, i64)| (1..=n).map(|i| vec![f(i)]).collect::<Vec<_>>();
    match name {
        "disjoint" => (one(&|i| (i, i)), 1),
        "default and overrides" => {
            let mut r = vec![vec![(1, n)]];
            r.extend(one(&|i| (i, i)));
            (r, 1)
        }
        "nested" => (one(&|i| (1, n + 1 - i)), 1),
        "staggered" => (one(&|i| (i, (i + 3).min(n))), 1),
        "gaps" => (one(&|i| (i, i)).into_iter().step_by(2).collect(), 1),
        "diagonal" => {
            let mut r = vec![vec![(1, n), (1, n)]];
            r.extend((1..=n).map(|i| vec![(i, i), (i, i)]));
            (r, 2)
        }
        "crossing" => {
            let mut r: Vec<Cuboid> = (1..=n).map(|i| vec![(i, i), (1, n)]).collect();
            r.extend((1..=n).map(|i| vec![(1, n), (i, i)]));
            (r, 2)
        }
        "boxes" => {
            let mut r = vec![vec![(1, n); 3]];
            r.extend((1..=n).map(|i| vec![(i, i), (n + 1 - i, n + 1 - i), (1, i)]));
            (r, 3)
        }
        _ => unreachable!("{name}"),
    }
}

const LINES: [&str; 5] = [
    "disjoint",
    "default and overrides",
    "nested",
    "staggered",
    "gaps",
];

/// `D(u) = makearray(regions, values)[cell] - u`, the value of region `k`
/// (from 1) by `kind`: a number, a term whose numbers and data element differ,
/// a template's instance, a `faq` that reads data at the place in its region,
/// or a `faq` over a data array of the region's own.
fn regions_model(layout: &str, kind: &str, n: i64) -> (serde_json::Value, Vec<String>) {
    let (sets, syms) = (["x", "y", "z"], ["i", "j", "k"]);
    let (regions, d) = region_layout(layout, n);
    let data = |k: usize| -> Vec<f64> {
        (0..n)
            .map(|i| 0.1 + 1.7 * i as f64 + 13.0 * k as f64)
            .collect()
    };
    let mut variables = json!({
        "u": {"type": "unknown", "shape": sets[..d], "default": 1.0},
        "q": {"type": "parameter", "shape": ["x"], "default": data(0)}
    });
    let mut values = Vec::new();
    for (k, r) in regions.iter().enumerate() {
        let k = k + 1;
        let (lo, hi) = r[0];
        let over_region = |start: i64, body: serde_json::Value| {
            let names = ["p", "pp", "ppp"];
            let mut ranges = json!({"p": [start, start + hi - lo]});
            for (s, b) in names[1..].iter().zip(&r[1..]) {
                ranges[*s] = json!([b.0, b.1]);
            }
            faq_node(&names[..d], ranges, body)
        };
        values.push(match kind {
            "number" => json!(1.5 * k as f64),
            "term" => op(
                "+",
                vec![
                    op("*", vec![json!(0.1 * k as f64), ix("q", vec![json!(lo)])]),
                    op("*", vec![json!(k as f64 + 0.5), json!("t")]),
                ],
            ),
            "template" => json!({"op": "apply_operator", "name": "scaled", "args": [],
                "bindings": {"a": 0.3 * k as f64, "b": ix("q", vec![json!(lo)])}}),
            "place" => over_region(1, op("*", vec![ix("q", vec![json!("p")]), json!("t")])),
            "arrays" => {
                let name = format!("a{k}");
                variables[&name] = json!({"type": "parameter", "shape": ["x"], "default": data(k)});
                over_region(lo, op("*", vec![ix(&name, vec![json!("p")]), json!("t")]))
            }
            _ => unreachable!("{kind}"),
        });
    }
    let subs: Vec<serde_json::Value> = syms[..d].iter().map(|s| json!(s)).collect();
    let mut read =
        vec![json!({"op": "makearray", "args": [], "regions": regions, "values": values})];
    read.extend(subs.iter().cloned());
    let mut ranges = json!({});
    let mut index_sets = json!({});
    for (s, set) in syms.iter().zip(sets).take(d) {
        ranges[*s] = json!({"from": set});
        index_sets[set] = json!({"kind": "interval", "size": n});
    }
    let body = op("-", vec![op("index", read), ix("u", subs)]);
    let mut doc = model(
        index_sets,
        variables,
        json!([{"lhs": d_of(json!("u")), "rhs": faq_node(&syms[..d], ranges, body)}]),
    );
    doc["models"]["M"]["operators"] = json!({"scaled": {"params": ["a", "b"], "body":
        op("+", vec![op("*", vec![json!("a"), json!("b")]), op("sin", vec![json!("a")])])}});
    (doc, sets[..d].iter().map(|s| s.to_string()).collect())
}

/// The lanes of [`regions_model`], each equal to the whole domain.
fn regions_lanes(layout: &str, kind: &str, n: i64, capacity: usize) -> LaneProgram {
    let (doc, sets) = regions_model(layout, kind, n);
    let prog = program(&doc, Compiler::Native);
    let ext = vec![n; sets.len()];
    let lanes = prog
        .lanes(LaneKind::Cells { sets }, capacity)
        .unwrap_or_else(|e| panic!("{layout}, {kind}: {e}"));
    assert_lanes_match(&prog, &lanes, &ext, 0.7);
    lanes
}

/// What a lane does to read a makearray does not grow with its regions: the
/// operations of a call, the instructions that make them, and the array reads
/// each lane is given.
#[test]
fn a_lanes_work_does_not_grow_with_the_regions_of_a_makearray() {
    let work = |layout: &str, kind: &str, n: i64| {
        let lanes = regions_lanes(layout, kind, n, 4);
        let c = lanes.tape_census();
        (
            c.arithmetic,
            c.moves,
            c.dispatches,
            c.behind_jumps,
            lanes.n_lane_inputs(),
        )
    };
    for kind in ["number", "term", "template", "place"] {
        for layout in LINES {
            let small = work(layout, kind, 64);
            assert_eq!(small, work(layout, kind, 256), "{layout}, {kind}");
            assert!(small.0 <= 4 * 32, "{layout}, {kind}: {small:?}");
        }
        for (layout, small, large) in [
            ("diagonal", 20, 40),
            ("crossing", 20, 40),
            ("boxes", 17, 20),
        ] {
            let (small, large) = (work(layout, kind, small), work(layout, kind, large));
            assert_eq!(small, large, "{layout}, {kind}");
        }
    }
}

/// Regions with data arrays of their own cannot share a branch. A lane is
/// given none of their elements ahead, and all but a fixed part of the work is
/// behind a jump (how much of that a lane runs: `range::lanes::regions`).
#[test]
fn a_lane_does_not_read_the_arrays_of_the_regions_it_is_not_in() {
    let work = |layout: &str, n: i64| {
        let lanes = regions_lanes(layout, "arrays", n, 4);
        let c = lanes.tape_census();
        (c.arithmetic - c.behind_jumps, lanes.n_lane_inputs())
    };
    for layout in LINES {
        let small = work(layout, 64);
        assert_eq!(small, work(layout, 128), "{layout}");
        assert_eq!(small.1, 1, "{layout}: the region's number alone");
    }
    for (layout, n) in [("diagonal", 20), ("crossing", 20), ("boxes", 17)] {
        assert_eq!(work(layout, n).1, 1, "{layout}");
    }
}

/// How many regions a makearray has, and how many lanes a call, decide how a
/// lane finds its region, and not what it computes.
#[test]
fn a_region_read_holds_at_any_size_and_capacity() {
    for capacity in [1, 3, 64] {
        for kind in ["number", "term", "template", "place", "arrays"] {
            for n in [3, 16, 24, 40] {
                regions_lanes("staggered", kind, n, capacity);
                regions_lanes("nested", kind, n, capacity);
            }
            regions_lanes("crossing", kind, 7, capacity);
            regions_lanes("crossing", kind, 11, capacity);
        }
    }
}

/// Column lanes, whose own loop runs along an axis the regions cut.
#[test]
fn a_column_lane_looks_regions_up_along_both_axes() {
    for kind in ["number", "term", "template", "place", "arrays"] {
        for layout in ["diagonal", "crossing"] {
            let (doc, _) = regions_model(layout, kind, 9);
            let prog = program(&doc, Compiler::Native);
            for set in ["x", "y"] {
                let lanes = prog.lanes(columns(&[set]), 4).expect("column lanes");
                assert_lanes_match(&prog, &lanes, &[9], 0.7);
            }
        }
    }
}

/// The regions of a 24-cell line whose value may read `q` past its end at the
/// last cell: `k` of them, each its own expression, or all one.
fn past_the_end(k: i64, alike: bool, guarded: bool) -> serde_json::Value {
    let n = 24;
    let width = n / k;
    let next = |by: i64| ix("q", vec![op("+", vec![json!("j"), json!(by)])]);
    let mut regions = Vec::new();
    let mut values = Vec::new();
    for m in 1..=k {
        let last = m == k;
        regions.push(json!([[
            (m - 1) * width + 1,
            if last { n } else { m * width }
        ]]));
        let value = if alike {
            op("*", vec![json!(m as f64), next(i64::from(last))])
        } else if last {
            next(1)
        } else {
            (0..m).fold(ix("q", vec![json!("j")]), |e, _| {
                op("+", vec![op("*", vec![e, json!(2.0)]), json!("t")])
            })
        };
        values.push(if guarded && (last || alike) {
            when_positive(value)
        } else {
            value
        });
    }
    let array = json!({"op": "makearray", "args": [], "regions": regions, "values": values});
    op("index", vec![array, json!("j")])
}

/// `value` where the state is positive, else 7.
fn when_positive(value: serde_json::Value) -> serde_json::Value {
    let positive = op(">", vec![ix("u", vec![json!("j")]), json!(0)]);
    op("ifelse", vec![positive, value, json!(7.0)])
}

/// A 2-D makearray of overlapping regions whose values read past the end of `q`
/// under a guard, `count` of them in a fixed pseudo-random layout. `forms`
/// different expressions; every third region holds none.
fn guarded_boxes(count: usize, forms: usize, seed: u64) -> serde_json::Value {
    let (nx, ny) = (7i64, 6i64);
    let mut seed = seed;
    let mut below = |n: i64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as i64 % n
    };
    let mut regions = Vec::new();
    let mut values = Vec::new();
    for r in 0..count {
        let (a, c) = (1 + below(nx), 1 + below(ny));
        let (b, d) = ((a + below(4)).min(nx), (c + below(3)).min(ny));
        regions.push(json!([[a, b], [c, d]]));
        let by = below(4);
        let at = vec![op("+", vec![json!("p"), json!(by)]), json!("s")];
        let mut read = ix("q", at);
        for _ in 0..r % forms {
            read = op("+", vec![op("*", vec![read, json!(0.5)]), json!("t")]);
        }
        let guard = op(">", vec![ix("u", vec![json!("p"), json!("s")]), json!(0)]);
        let value = match r % 3 {
            0 => op(
                "*",
                vec![json!(r as f64), ix("u", vec![json!("p"), json!("s")])],
            ),
            _ => op("ifelse", vec![guard, read, json!(r as f64)]),
        };
        let ranges = json!({"p": [a, b], "s": [c, d]});
        values.push(faq_node(&["p", "s"], ranges, value));
    }
    let q: Vec<Vec<f64>> = (0..nx)
        .map(|i| (0..ny).map(|j| 1.0 + i as f64 + 0.1 * j as f64).collect())
        .collect();
    let array = json!({"op": "makearray", "args": [], "regions": regions, "values": values});
    let body = json!({"op": "index", "args": [array, "i", "j"]});
    model(
        json!({"x": {"kind": "interval", "size": nx}, "y": {"kind": "interval", "size": ny}}),
        json!({"u": {"type": "unknown", "shape": ["x", "y"], "default": 1.0},
               "q": {"type": "parameter", "shape": ["x", "y"], "default": q}}),
        json!([{"lhs": d_of(json!("u")), "rhs":
            faq_node(&["i", "j"], json!({"i": {"from": "x"}, "j": {"from": "y"}}), body)}]),
    )
}

/// Regions that overlap in two dimensions, few and many, with one expression
/// or several: a lane raises at a cell exactly when the whole domain raises
/// with that cell's state alone past its guard.
#[test]
fn overlapping_boxes_raise_where_the_whole_domain_does() {
    let (nx, ny) = (7usize, 6usize);
    let mut met = [0; 2];
    for (count, forms) in [(3, 1), (12, 2), (40, 1), (40, 3), (60, 20)] {
        for seed in 1..=4 {
            let doc = guarded_boxes(count, forms, seed);
            let prog = program(&doc, Compiler::Native);
            let p = (prog.parameter_vector(&Default::default())).expect("defaults");
            let fs = prog.default_forcing();
            let whole = |u: &[f64]| {
                let mut du = vec![f64::NAN; nx * ny];
                prog.eval_into(u, &[], &p, 0.5, &fs, &mut du, &mut prog.new_workspace())
                    .map(|_| du)
            };
            // Where the flat position `k` of the state is, as a cell.
            let cell = |k: usize| [(k % nx + 1) as i32, (k / nx + 1) as i32];
            let mut wants = Vec::new();
            for k in 0..nx * ny {
                for (x, other) in [(1.0, -1.0), (-1.0, -1.0), (f64::NAN, -1.0)] {
                    let mut u = vec![other; nx * ny];
                    u[k] = x;
                    let want = whole(&u).map(|du| du[k]).ok();
                    met[usize::from(want.is_none())] += 1;
                    wants.push((k, x, want));
                }
            }
            for capacity in [1, 4, 64] {
                let sets = vec!["x".to_string(), "y".to_string()];
                let lanes = (prog.lanes(LaneKind::Cells { sets }, capacity))
                    .unwrap_or_else(|e| panic!("{count} regions: {e}"));
                let mut ws = lanes.new_workspace();
                for (k, x, want) in &wants {
                    let mut du = vec![f64::NAN; capacity];
                    let cells = cell(*k);
                    let got = lanes.eval_into(
                        &vec![*x; capacity],
                        &[],
                        &p,
                        0.5,
                        &fs,
                        &cells,
                        1,
                        &mut du,
                        &mut ws,
                    );
                    let at = format!(
                        "{count} regions, {forms} forms, seed {seed}, capacity {capacity}, \
                         cell {cells:?}, u = {x}"
                    );
                    match want {
                        Some(want) => {
                            got.unwrap_or_else(|e| panic!("{at}: {e}"));
                            assert_eq!(du[0].to_bits(), want.to_bits(), "{at}");
                        }
                        None => {
                            let err = got.expect_err(&at).to_string();
                            assert!(err.contains("E_TREEWALK_CONSTARRAY_OOB"), "{at}: {err}");
                        }
                    }
                }
            }
        }
    }
    println!("{} cells with a value, {} that raise", met[0], met[1]);
    assert!(met.iter().all(|&n| n > 100), "{met:?}");
}

/// What a lane does for the reads that may raise in regions a later one
/// overwrites grows with how deep those regions overlap, not with how many
/// there are; and it does nothing for regions with no such read.
#[test]
fn checking_overwritten_regions_does_not_grow_with_their_number() {
    let lanes = |n: i64, by: i64, parts: &dyn Fn(i64) -> Vec<(i64, i64, bool)>| {
        let value = |a: i64, b: i64, reads: bool| {
            let read = ix("q", vec![op("+", vec![json!("p"), json!(by)])]);
            let guard = op(">", vec![ix("u", vec![json!("p")]), json!(0)]);
            let value = if by < 0 {
                // A sum over the first elements.
                let sum = faq_node(&[], json!({"k": [1, 3]}), ix("q", vec![json!("k")]));
                op("*", vec![sum, json!(a as f64)])
            } else {
                op("ifelse", vec![guard, read, json!(a as f64)])
            };
            faq_node(
                &["p"],
                json!({"p": [a, b]}),
                if reads { value } else { json!(a as f64) },
            )
        };
        let parts = parts(n);
        let regions: Vec<_> = parts.iter().map(|(a, b, _)| json!([[a, b]])).collect();
        let values: Vec<_> = parts.iter().map(|&(a, b, r)| value(a, b, r)).collect();
        let array = json!({"op": "makearray", "args": [], "regions": regions, "values": values});
        let q: Vec<f64> = (1..=n).map(|i| i as f64).collect();
        let doc = model(
            json!({"x": {"kind": "interval", "size": n}}),
            json!({"u": {"type": "unknown", "shape": ["x"], "default": 1.0},
                   "q": {"type": "parameter", "shape": ["x"], "default": q}}),
            json!([{"lhs": d_of(json!("u")), "rhs": faq_node(&["j"],
                json!({"j": {"from": "x"}}), ix_expr(array, json!("j")))}]),
        );
        let kind = LaneKind::Cells {
            sets: vec!["x".to_string()],
        };
        let lanes = program(&doc, Compiler::Native)
            .lanes(kind, 4)
            .expect("lanes");
        let c = lanes.tape_census();
        (c.arithmetic, c.moves, c.dispatches, lanes.n_lane_inputs())
    };
    type Parts = fn(i64) -> Vec<(i64, i64, bool)>;
    let layouts: [(&str, Parts); 4] = [
        ("one a cell, overwritten whole", |n| {
            let single = (1..=n).map(|k| (k, k, true));
            single.chain(std::iter::once((1, n, false))).collect()
        }),
        ("one region, overwritten in part", |n| {
            let first = std::iter::once((1, n, true));
            first.chain((n / 4..=n).map(|k| (k, k, false))).collect()
        }),
        ("pairs, each overwritten in part", |n| {
            (1..n).map(|k| (k, k + 1, true)).collect()
        }),
        ("eight a cell, overwritten in part", |n| {
            (1..=n).map(|k| (k, n.min(k + 7), true)).collect()
        }),
    ];
    let mut grows = Vec::new();
    for (name, parts) in layouts {
        // Every such read is past the end of `q`; and then none is.
        let work = [64, 256].map(|n| lanes(n, n, &parts));
        let proven = [64, 256].map(|n| lanes(n, 0, &parts));
        println!(
            "{name}: 64 cells {:?}, 256 cells {:?}; in range {proven:?}",
            work[0], work[1]
        );
        if work[0] != work[1] || proven[0] != proven[1] {
            grows.push(name);
        }
        if proven[0].0 > 32 || proven[0].0 >= work[0].0 {
            grows.push(name);
        }
    }
    assert!(grows.is_empty(), "{grows:?}");
    // Nor for one that reads in range over a loop of its own.
    let alone = lanes(64, -1, &|n| (1..=n).map(|k| (k, k, true)).collect());
    let pairs = lanes(64, -1, &layouts[2].1);
    assert_eq!(pairs.0, alone.0, "{pairs:?}, {alone:?}");
}

/// A read past the end of a const array raises in a lane exactly where it
/// raises over the whole domain: where it is taken, however many branches the
/// read of its makearray has.
#[test]
fn a_lane_raises_where_the_whole_domain_does() {
    let n = 24usize;
    let next = ix("q", vec![op("+", vec![json!("j"), json!(1)])]);
    let far = |k: i64| ix("q", vec![op("+", vec![json!("p"), json!(k)])]);
    let split = |parts: Vec<(i64, i64, serde_json::Value)>| {
        let regions: Vec<_> = parts.iter().map(|(a, b, _)| json!([[a, b]])).collect();
        let values: Vec<_> = (parts.iter())
            .map(|(a, b, e)| faq_node(&["p"], json!({"p": [a, b]}), e.clone()))
            .collect();
        let array = json!({"op": "makearray", "args": [], "regions": regions, "values": values});
        op("index", vec![array, json!("j")])
    };
    // (name, right-hand side, read through an array observed, raises when
    // the state is positive, and when it is not)
    let mut cases = vec![
        ("plain".to_string(), next.clone(), false, true, true),
        (
            "guarded".into(),
            when_positive(next.clone()),
            false,
            true,
            false,
        ),
        (
            "guarded template".into(),
            when_positive(json!({"op": "apply_operator", "name": "twice", "args": [],
                                 "bindings": {"x": next}})),
            false,
            true,
            false,
        ),
        (
            "one-sided at the ends".into(),
            split(vec![
                (2, 23, op("-", vec![far(1), far(-1)])),
                (1, 1, far(1)),
                (24, 24, far(-1)),
            ]),
            false,
            false,
            false,
        ),
        (
            // Evaluated over its whole region, the overwritten cell included.
            "overwritten".into(),
            split(vec![(1, 24, far(1)), (24, 24, json!(2.0))]),
            false,
            true,
            true,
        ),
        (
            "overwritten by many".into(),
            split(
                std::iter::once((1, 24, far(1)))
                    .chain((5..=24).map(|k| (k, k, json!(k as f64))))
                    .collect(),
            ),
            false,
            true,
            true,
        ),
        (
            "guarded and overwritten whole by many".into(),
            split(
                std::iter::once((
                    1,
                    24,
                    op(
                        "ifelse",
                        vec![
                            op(">", vec![ix("u", vec![json!("p")]), json!(0)]),
                            far(1),
                            json!(0),
                        ],
                    ),
                ))
                .chain((1..=24).map(|k| (k, k, json!(k as f64))))
                .collect(),
            ),
            false,
            true,
            false,
        ),
        (
            "overwritten whole by many".into(),
            split(
                std::iter::once((20, 24, far(1)))
                    .chain((1..=24).map(|k| (k, k, json!(k as f64))))
                    .collect(),
            ),
            false,
            true,
            true,
        ),
        (
            "one-sided at the ends, many".into(),
            split(
                [
                    (2, 23, op("-", vec![far(1), far(-1)])),
                    (1, 1, far(1)),
                    (24, 24, far(-1)),
                ]
                .into_iter()
                .chain((4..=20).map(|k| (k, k, op("*", vec![json!(k as f64), far(2)]))))
                .collect(),
            ),
            false,
            false,
            false,
        ),
        (
            "overwritten whole".into(),
            split(vec![
                (20, 24, far(1)),
                (1, 8, json!(1.0)),
                (9, 16, json!("t")),
                (17, 24, json!(3.0)),
            ]),
            false,
            true,
            true,
        ),
    ];
    // Reads that stay in the lane program, each past the end of `q` at the last
    // cell alone: (name, value at `p`, raises when the state is not positive).
    let positive = || op(">", vec![ix("u", vec![json!("p")]), json!(0)]);
    let guard = |value| op("ifelse", vec![positive(), value, json!(0.5)]);
    let q: Vec<f64> = (1..=n).map(|i| 10.0 + i as f64).collect();
    let literal = json!({"op": "const", "args": [], "value": q});
    let next_of =
        |array| json!({"op": "index", "args": [array, op("+", vec![json!("p"), json!(1)])]});
    let lazy = [
        ("guarded", guard(far(1)), false),
        ("inline literal", next_of(literal.clone()), true),
        ("guarded inline literal", guard(next_of(literal)), false),
        (
            "array of an operator",
            json!({"op": "apply_operator", "name": "next", "args": [],
                   "bindings": {"a": "q", "i": "p"}}),
            true,
        ),
        (
            "guarded, in an inner makearray",
            json!({"op": "index", "args": [{"op": "makearray", "args": [],
                "regions": [[[1, 24]], [[20, 24]]],
                "values": [
                    faq_node(&["r"], json!({"r": [1, 24]}), op("ifelse", vec![
                        op(">", vec![ix("u", vec![json!("r")]), json!(0)]),
                        ix("q", vec![op("+", vec![json!("r"), json!(1)])]),
                        json!(0.5)])),
                    3.0]}, "p"]}),
            false,
        ),
    ];
    for (name, value, other) in lazy {
        // One region under a few others, under many, and under its cover; each
        // overwritten in part, whole, or not where it raises.
        for (how, first, over) in [
            ("a later region", 1, vec![(20, 24)]),
            ("no later region there", 1, vec![(5, 8)]),
            ("many, in part", 1, (5..=24).map(|k| (k, k)).collect()),
            ("many, whole", 1, (1..=24).map(|k| (k, k)).collect()),
            ("many, but not there", 1, (1..=23).map(|k| (k, k)).collect()),
            ("staggered", 10, (1..=23).map(|k| (k, k + 1)).collect()),
        ] {
            let parts = std::iter::once((first, 24, value.clone()))
                .chain((over.into_iter()).map(|(a, b)| (a, b, json!(a as f64))));
            let name = format!("{name}, overwritten by {how}");
            cases.push((name, split(parts.collect()), false, true, other));
        }
        let single = (1..=24).map(|k| (k, k, value.clone()));
        let whole = single.chain(std::iter::once((1, 24, json!(2.0)))).collect();
        cases.push((
            format!("{name}, one a cell"),
            split(whole),
            false,
            true,
            other,
        ));
        let pairs = (1..=23).map(|k| (k, k + 1, op("*", vec![json!(k as f64), value.clone()])));
        let pairs = pairs.chain(std::iter::once((24, 24, json!(2.0)))).collect();
        cases.push((
            format!("{name}, two a cell"),
            split(pairs),
            false,
            true,
            other,
        ));
    }
    for k in [2, 8, 12, 24] {
        cases.push((
            format!("{k} branches"),
            past_the_end(k, false, false),
            false,
            true,
            true,
        ));
        let guarded = past_the_end(k, false, true);
        cases.push((
            format!("{k} guarded branches"),
            guarded.clone(),
            false,
            true,
            false,
        ));
        // A reader's condition does not guard an observed it does not take.
        cases.push((
            format!("observed, {k} unguarded branches"),
            past_the_end(k, false, false),
            true,
            true,
            true,
        ));
        // The observed's own condition holds; its reader's does not.
        cases.push((
            format!("observed, {k} branches"),
            guarded,
            true,
            true,
            false,
        ));
    }
    for k in [12, 24] {
        let alike = |guarded| past_the_end(k, true, guarded);
        cases.push((format!("{k} alike"), alike(false), false, true, true));
        cases.push((
            format!("{k} alike, guarded"),
            alike(true),
            false,
            true,
            false,
        ));
    }
    for (name, body, observed, positive_raises, other_raises) in cases {
        let line = || json!({"j": {"from": "x"}});
        let q: Vec<f64> = (1..=n).map(|i| 10.0 + i as f64).collect();
        let mut variables = json!({
            "u": {"type": "unknown", "shape": ["x"], "default": 1.0},
            "q": {"type": "parameter", "shape": ["x"], "default": q}
        });
        let mut equations = Vec::new();
        let rhs = if observed {
            variables["F"] = json!({"type": "unknown", "shape": ["x"]});
            equations.push(json!({"lhs": "F", "rhs": faq_node(&["j"], line(),
                op("*", vec![json!("t"), body]))}));
            let negative = op("<", vec![ix("u", vec![json!("j")]), json!(0)]);
            op(
                "ifelse",
                vec![negative, ix("F", vec![json!("j")]), json!(3.0)],
            )
        } else {
            body
        };
        equations.push(json!({"lhs": d_of(json!("u")), "rhs": faq_node(&["j"], line(), rhs)}));
        let mut doc = model(
            json!({"x": {"kind": "interval", "size": n}}),
            variables,
            json!(equations),
        );
        doc["models"]["M"]["operators"] = json!({"twice": {"params": ["x"], "body": op("*", vec![json!(2.0), json!("x")])},
                "next": {"params": ["a", "i"],
                    "body": ix("a", vec![op("+", vec![json!("i"), json!(1)])])}});
        let interpreted = program(&doc, Compiler::Interpreter);
        let prog = program(&doc, Compiler::Native);
        let p = prog
            .parameter_vector(&Default::default())
            .expect("defaults");
        let fs = prog.default_forcing();
        for (value, raises) in [
            (1.0, positive_raises),
            (-1.0, other_raises),
            (f64::NAN, other_raises),
        ] {
            let u = vec![value; n];
            let whole = |prog: &RhsProgram| {
                let mut du = vec![f64::NAN; n];
                prog.eval_into(&u, &[], &p, 0.5, &fs, &mut du, &mut prog.new_workspace())
                    .map(|_| du)
            };
            for r in [whole(&interpreted), whole(&prog)] {
                assert_eq!(r.is_err(), raises, "{name}, u = {value}: {r:?}");
            }
            let want = whole(&prog);
            for capacity in [1, 4, 64] {
                let kind = LaneKind::Cells {
                    sets: vec!["x".to_string()],
                };
                let lanes = prog
                    .lanes(kind, capacity)
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                let mut ws = lanes.new_workspace();
                let lu = vec![value; capacity];
                let mut inputs = lanes.lane_inputs();
                for (cell, gathered) in (1..=n).flat_map(|c| [(c, false), (c, true)]) {
                    let mut du = vec![f64::NAN; capacity];
                    let cells = vec![cell as i32; capacity];
                    let got = if gathered {
                        lanes
                            .gather_lane_inputs(&mut inputs, &p, 0.5, &fs, &cells, 1)
                            .map(|_| ())
                            .and_then(|()| {
                                lanes
                                    .eval_gathered_into(
                                        &lu,
                                        &[],
                                        &inputs,
                                        &p,
                                        0.5,
                                        &cells,
                                        1,
                                        &mut du,
                                        &mut ws,
                                    )
                                    .map(|_| ())
                            })
                    } else {
                        lanes
                            .eval_into(&lu, &[], &p, 0.5, &fs, &cells, 1, &mut du, &mut ws)
                            .map(|_| ())
                    };
                    let at = format!(
                        "{name}, u = {value}, capacity {capacity}, cell {cell}, gathered {gathered}"
                    );
                    if raises && cell == n {
                        let err = got.expect_err(&at).to_string();
                        assert!(err.contains("E_TREEWALK_CONSTARRAY_OOB"), "{at}: {err}");
                    } else {
                        got.unwrap_or_else(|e| panic!("{at}: {e}"));
                        if let Ok(want) = &want {
                            assert_eq!(du[0].to_bits(), want[cell - 1].to_bits(), "{at}");
                        }
                    }
                }
            }
        }
    }
}

/// An observed that nothing reads, in the three kinds of program: `y[i] =
/// tbl[u[i]]`, read by no derivative, with `u` of one cell past the end of `tbl`.
///
/// This records what they do today, not what they should. An arrayed observed
/// is evaluated at every element of its range whether or not a consumer reads it
/// (esm-spec §4.3.3, "An arrayed observed's reads happen over its whole range"),
/// so all three should raise. The whole-domain program does. A tile and a lane
/// program leave out an observed that nothing reads (`clip_rules` in `range/tile.rs`),
/// so they return. Whoever closes that gap sets `raises` for all three.
#[test]
fn an_observed_nothing_reads_raises_in_the_whole_domain_alone() {
    let r = json!({"i": {"from": "x"}});
    let u = || ix("u", vec![json!("i")]);
    let doc = model(
        json!({"x": {"kind": "interval", "size": 4}, "rows": {"kind": "interval", "size": 4}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
            "y": {"type": "unknown", "units": "1", "shape": ["x"]},
            "tbl": {"type": "parameter", "units": "1", "shape": ["rows"],
                    "default": [10.0, 20.0, 30.0, 40.0]}
        }),
        json!([
            {"lhs": "y", "rhs": faq_node(&["i"], r.clone(), ix("tbl", vec![u()]))},
            {"lhs": d_of(json!("u")),
             "rhs": faq_node(&["i"], r, json!({"op": "-", "args": [u()]}))}
        ]),
    );
    let prog = program(&doc, Compiler::Native);
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let whole_box = TileBox {
        owned: vec![("x".to_string(), 1..=4)],
        storage: vec![("x".to_string(), 1..=4)],
    };
    let tile = prog.tile(&cut("x"), &whole_box).expect("tiles");
    let lanes = prog.lanes(columns(&["x"]), 4).expect("lanes");
    for (u, raises) in [([1.0, 2.0, 3.0, 4.0], false), ([1.0, 2.0, 3.0, 9.0], true)] {
        let mut du = [[f64::NAN; 4]; 3];
        let [whole, tiled, laned] = &mut du;
        let results = [
            prog.eval_into(&u, &[], &p, 0.0, &fs, whole, &mut prog.new_workspace()),
            tile.eval_into(&u, &[], &p, 0.0, &fs, tiled, &mut tile.new_workspace()),
            lanes.eval_into(
                &u,
                &[],
                &p,
                0.0,
                &fs,
                &[1, 2, 3, 4],
                4,
                laned,
                &mut lanes.new_workspace(),
            ),
        ];
        let programs = [("whole domain", raises), ("tile", false), ("lanes", false)];
        for ((name, raises), got) in programs.iter().zip(&results) {
            match got {
                Ok(()) => assert!(!raises, "{name}"),
                Err(RhsError::Fault { code, .. }) => {
                    assert!(
                        *raises && *code == "E_TREEWALK_CONSTARRAY_OOB",
                        "{name}: {code}"
                    )
                }
                Err(e) => panic!("{name}: {e}"),
            }
        }
        if !raises {
            assert_eq!(du, [u.map(|x| -x); 3]);
        }
    }
}

/// The `unread_rows` pass changes no result and no fault, in each kind of
/// program. Of `mid[i, e]` the derivative reads row 2 alone. Its other rows hold
/// arithmetic, which the pass leaves out, and in row 5 a read of `tbl` at a
/// position the state gives, which it does not.
#[test]
fn unread_rows_changes_no_result_and_no_fault() {
    const N: usize = 64;
    let op = |o: &str, args: serde_json::Value| json!({"op": o, "args": args});
    let r = json!({"i": {"from": "x"}, "e": {"from": "e"}});
    let u = || ix("u", vec![json!("i"), json!("e")]);
    let at = |v: &str| ix(v, vec![json!("i"), json!("e")]);
    let row = |e: usize| op("==", json!(["e", e]));
    let read = ix("tbl", vec![op("+", json!([u(), 1]))]);
    let doc = model(
        json!({"x": {"kind": "interval", "size": N}, "e": {"kind": "interval", "size": 6},
               "rows": {"kind": "interval", "size": 4}}),
        json!({
            "u": {"type": "unknown", "units": "1", "shape": ["x", "e"], "default": 1.0},
            "far": {"type": "unknown", "units": "1", "shape": ["x", "e"]},
            "mid": {"type": "unknown", "units": "1", "shape": ["x", "e"]},
            "tbl": {"type": "parameter", "units": "1", "shape": ["rows"],
                    "default": [10.0, 20.0, 30.0, 40.0]}
        }),
        json!([
            {"lhs": "far", "rhs": faq_node(&["i", "e"], r.clone(),
                op("^", json!([op("exp", json!([u()])), op("sqrt", json!([u()]))])))},
            {"lhs": "mid", "rhs": faq_node(&["i", "e"], r.clone(),
                op("ifelse", json!([row(5), read, op("log", json!([at("far")]))])))},
            {"lhs": d_of(json!("u")), "rhs": faq_node(&["i", "e"], r,
                op("ifelse", json!([row(2), at("mid"), op("-", json!([u()]))])))}
        ]),
    );
    let whole_box = TileBox {
        owned: vec![("x".to_string(), 1..=N as i64)],
        storage: vec![("x".to_string(), 1..=N as i64)],
    };
    let cells: Vec<i32> = (1..=N as i32).collect();
    let run = |on: bool, past: bool| {
        let options = ProblemOptions {
            compiler: Some(Compiler::Native),
            passes: PassSwitches::new().with("unread_rows", on).unwrap(),
            ..Default::default()
        };
        let prob = esm_problem(&doc, (0.0, 1.0), options).expect("builds");
        let prog = rhs_program(&prob).expect("program");
        let p = prog.parameter_vector(&Default::default()).expect("p");
        let fs = prog.default_forcing();
        let tile = prog.tile(&cut("x"), &whole_box).expect("tiles");
        let lanes = prog.lanes(columns(&["x"]), N).expect("lanes");
        // `u[x, e]` at 1 to 3, and one cell of row 5 past the table.
        let mut u: Vec<f64> = (0..6 * N).map(|k| 1.0 + (k % 3) as f64).collect();
        if past {
            u[4 * N + 7] = 9.0;
        }
        let bits = |r: Result<(), RhsError>, du: Vec<f64>| match r {
            Ok(()) => Ok(du.iter().map(|x| x.to_bits()).collect::<Vec<_>>()),
            Err(RhsError::Fault { code, .. }) => Err(code),
            Err(e) => panic!("{e}"),
        };
        let mut du = vec![0.0; 6 * N];
        let whole = prog.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut prog.new_workspace());
        let whole = bits(whole, du);
        let mut du = vec![0.0; 6 * N];
        let tiled = tile.eval_into(&u, &[], &p, 0.0, &fs, &mut du, &mut tile.new_workspace());
        let tiled = bits(tiled, du);
        // A lane program holds the lanes of an element together, as the whole
        // state holds its first axis.
        let mut du = vec![0.0; 6 * N];
        let mut ws = lanes.new_workspace();
        let laned = lanes.eval_into(&u, &[], &p, 0.0, &fs, &cells, N, &mut du, &mut ws);
        let fired = |records: &[earthsci_ast::PassRecord]| {
            let r = records.iter().find(|r| r.name == "unread_rows");
            r.expect("a record").fired
        };
        let fired = [fired(tile.passes()), fired(lanes.passes())];
        ([whole, tiled, bits(laned, du)], fired)
    };
    for past in [false, true] {
        let (on, fired) = run(true, past);
        let (off, none) = run(false, past);
        assert_eq!(on, off, "past the table: {past}");
        assert!(fired.iter().all(|&n| n > 0) && none == [0, 0], "{fired:?}");
        for got in &on {
            assert_eq!(
                got.as_ref().err(),
                past.then_some(&"E_TREEWALK_CONSTARRAY_OOB")
            );
        }
        assert!(on.iter().all(|got| *got == on[0]), "one result for all");
    }
}
