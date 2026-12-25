//! A `makearray` nested in an expression of a component mounted with
//! `lift_over` (esm-spec §4.7 item 2): every lifted column is bit for bit the
//! column alone, and neither the lifted document nor its work at a cell grows
//! with the number of regions beyond the column's own.
#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{
    Compiler, EsmFile, LaneKind, ProblemOptions, RhsProgram, esm_problem, load_string, rhs_program,
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The lifted columns.
const NX: usize = 3;
const NZ: usize = 6;
const NS: usize = 3;

fn op(name: &str, args: Vec<Value>) -> Value {
    json!({"op": name, "args": args})
}

fn index(base: Value, subs: &[Value]) -> Value {
    op("index", [&[base], subs].concat())
}

fn faq(outputs: &[&str], ranges: Value, expr: Value) -> Value {
    json!({"op": "faq", "args": [], "output_idx": outputs, "ranges": ranges, "expr": expr})
}

fn makearray(regions: Value, values: Vec<Value>) -> Value {
    json!({"op": "makearray", "args": [], "regions": regions, "values": values})
}

/// `D(y) = rhs` over `shape`, with held states to read: `c` over `z`, `e` over
/// `(z, s)` and the scalar `g`.
fn column(nz: usize, shape: &[&str], rhs: Value) -> Value {
    let held = |name: &str| json!({"lhs": {"op": "D", "args": [name], "wrt": "t"}, "rhs": 0});
    let state = |shape: &[&str]| json!({"type": "unknown", "shape": shape, "default": 1.0});
    json!({
        "esm": "2.6.0",
        "metadata": {"name": "column", "authors": ["test"]},
        "index_sets": {
            "z": {"kind": "interval", "size": nz},
            "s": {"kind": "interval", "size": NS}
        },
        "models": {"Col": {
            "variables": {
                "y": state(shape), "c": state(&["z"]), "e": state(&["z", "s"]),
                "g": {"type": "unknown", "default": 1.0}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["y"], "wrt": "t"}, "rhs": rhs},
                held("c"), held("e"), held("g")
            ]
        }}
    })
}

fn lift_onto(column: &Value, x: Value) -> EsmFile {
    let dir = tempfile::tempdir().expect("tempdir");
    let leaf = dir.path().join("column.esm");
    std::fs::write(&leaf, column.to_string()).unwrap();
    let mut index_sets = column["index_sets"].clone();
    index_sets["x"] = x;
    let host = json!({
        "esm": column["esm"],
        "metadata": {"name": "host", "authors": ["test"]},
        "index_sets": index_sets,
        "models": {"Col": {"ref": leaf.to_string_lossy(), "lift_over": ["x"]}}
    });
    load_string(&host.to_string()).expect("lifted column loads")
}

fn lift(column: &Value) -> EsmFile {
    lift_onto(column, json!({"kind": "interval", "size": NX}))
}

fn program(file: &EsmFile, compiler: Compiler) -> RhsProgram {
    let opts = ProblemOptions {
        compiler: Some(compiler),
        ..Default::default()
    };
    rhs_program(&esm_problem(file, (0.0, 1.0), opts).expect("esm_problem")).expect("rhs_program")
}

/// Element `k` of a state in column `x`.
fn input(name: &str, x: usize, k: usize) -> f64 {
    let name = name.bytes().map(f64::from).sum::<f64>();
    (name + 1.7 * x as f64 + 0.3 * k as f64).sin() * 3.1
}

/// The state and `D(Col.y)`, where column `x` of `columns` holds the inputs of
/// column `first + x`.
fn eval(prog: &RhsProgram, first: usize, columns: usize) -> (Vec<f64>, Vec<f64>) {
    let mut u = vec![0.0; prog.n_states()];
    let mut y = 0..0;
    for b in prog.state_layout() {
        let n = b.shape.iter().product::<usize>().max(1);
        for i in 0..n {
            u[b.flat_offset + i] = input(&b.name, first + i % columns, i / columns);
        }
        if b.name == "Col.y" {
            y = b.flat_offset..b.flat_offset + n;
        }
    }
    let p = prog.parameter_vector(&HashMap::new()).expect("parameters");
    let mut du = vec![0.0; prog.n_states()];
    prog.eval_into(
        &u,
        &[],
        &p,
        0.25,
        &prog.default_forcing(),
        &mut du,
        &mut prog.new_workspace(),
    )
    .expect("eval");
    (u, du[y].to_vec())
}

fn assert_columns_match(what: &str, column: &Value) {
    let (lifted, alone) = (lift(column), load_string(&column.to_string()).expect(what));
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let (_, got) = eval(&program(&lifted, compiler), 0, NX);
        let alone = program(&alone, compiler);
        for x in 0..NX {
            let (_, want) = eval(&alone, x, 1);
            assert_eq!(got.len(), NX * want.len(), "{what}");
            for (k, w) in want.iter().enumerate() {
                let g = got[x + NX * k];
                assert_eq!(
                    g.to_bits(),
                    w.to_bits(),
                    "{what}, {compiler:?}, column {x}, element {k}: {g} for {w}"
                );
            }
        }
    }
}

/// `D(y) = makearray(…) - y`, so an element of no region gives `0 - y`.
fn minus_y(array: Value) -> Value {
    op("-", vec![array, json!("y")])
}

/// A `faq` of `n` elements from `c[1 + shift]` on, over a range from `start`.
fn slice(start: i64, n: i64, shift: i64, factor: f64) -> Value {
    let at = op("+", vec![json!("p"), json!(1 - start + shift)]);
    faq(
        &["p"],
        json!({"p": [start, start + n - 1]}),
        op("*", vec![json!(factor), index(json!("c"), &[at])]),
    )
}

/// The sum of the column's `c`, one number per column.
fn total() -> Value {
    faq(
        &[],
        json!({"k": {"from": "z"}}),
        index(json!("c"), &[json!("k")]),
    )
}

#[test]
fn a_literal_region_uses_offsets_from_its_own_start() {
    let array = makearray(
        json!([[[1, 6]], [[3, 4]]]),
        vec![
            json!("g"),
            json!({"op": "const", "args": [], "value": [10, 20]}),
        ],
    );
    let doc = column(NZ, &["z"], minus_y(array));
    // The unlifted region reads a whole literal, which native lowering refuses.
    let alone = program(
        &load_string(&doc.to_string()).unwrap(),
        Compiler::Interpreter,
    );
    let lifted = lift(&doc);
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let (_, got) = eval(&program(&lifted, compiler), 0, NX);
        for x in 0..NX {
            let (_, want) = eval(&alone, x, 1);
            assert_eq!(
                got.iter().skip(x).step_by(NX).copied().collect::<Vec<_>>(),
                want
            );
        }
    }
}

#[test]
fn a_nested_makearray_over_one_axis_is_the_columns_own() {
    let n = NZ as i64;
    let cases = [
        (
            "overlapping regions, the last wins",
            makearray(
                json!([[[1, 6]], [[2, 5]], [[3, 6]], [[4, 4]]]),
                vec![
                    slice(1, n, 0, 1.5),
                    slice(1, 4, 0, 2.5),
                    slice(3, 4, 2, 3.5),
                    json!(7.25),
                ],
            ),
        ),
        (
            "gaps, and a region of no element",
            makearray(
                json!([[[2, 2]], [[4, 6]], [[3, 2]]]),
                vec![
                    slice(1, 1, 3, 1.5),
                    slice(2, 3, 1, 2.5),
                    slice(1, 1, 0, 9.0),
                ],
            ),
        ),
        (
            "scalar values over single elements",
            makearray(
                json!([[[1, 6]], [[1, 1]], [[6, 6]]]),
                vec![
                    slice(1, n, 0, 1.5),
                    op("*", vec![json!("g"), total()]),
                    index(json!("c"), &[json!(2)]),
                ],
            ),
        ),
        (
            "numbers alone",
            makearray(json!([[[1, 6]], [[3, 4]]]), vec![json!(0.1), json!(-0.0)]),
        ),
        (
            "nothing of the component",
            makearray(
                json!([[[1, 6]], [[3, 4]]]),
                vec![
                    faq(
                        &["p"],
                        json!({"p": [1, 6]}),
                        op("*", vec![json!("p"), json!(0.1)]),
                    ),
                    json!(2),
                ],
            ),
        ),
        (
            "a reduction in each element",
            makearray(
                json!([[[1, 6]], [[3, 5]]]),
                vec![
                    slice(1, n, 0, 1.0),
                    faq(
                        &["i"],
                        json!({"i": [1, 3]}),
                        faq(
                            &[],
                            json!({"j": {"from": "s"}}),
                            index(json!("e"), &[json!("i"), json!("j")]),
                        ),
                    ),
                ],
            ),
        ),
        (
            "a region of no element over the whole axis's",
            makearray(
                json!([[[1, 6]], [[2, 1]]]),
                vec![slice(1, n, 0, 1.5), slice(1, 1, 0, 9.0)],
            ),
        ),
        (
            "an elementwise value",
            makearray(
                json!([[[1, 6]], [[2, 2]]]),
                vec![op("*", vec![json!("c"), json!("g")]), json!(1.0)],
            ),
        ),
    ];
    for (what, array) in cases {
        assert_columns_match(what, &column(NZ, &["z"], minus_y(array)));
    }
}

#[test]
fn a_nested_makearray_over_two_axes_is_the_columns_own() {
    let block = |z: [i64; 2], s: [i64; 2], factor: f64| {
        faq(
            &["i", "j"],
            json!({"i": z, "j": s}),
            op(
                "*",
                vec![json!(factor), index(json!("e"), &[json!("i"), json!("j")])],
            ),
        )
    };
    let row = faq(
        &["i"],
        json!({"i": [1, 4]}),
        index(json!("c"), &[json!("i")]),
    );
    let array = makearray(
        json!([
            [[1, 5], [1, 3]],
            [[2, 6], [2, 3]],
            [[3, 6], [1, 1]],
            [[1, 2], [3, 3]],
            [[4, 4], [2, 2]]
        ]),
        vec![
            block([1, 5], [1, 3], 1.5),
            block([1, 5], [2, 3], 2.5),
            row,
            json!(4.0),
            op("+", vec![json!("g"), total()]),
        ],
    );
    let doc = column(NZ, &["z", "s"], minus_y(array));
    assert_columns_match("two axes", &doc);
}

/// Read by a `faq` that writes out the result's loops, one of which a region
/// value reads: that value is its element at the cell. The column alone has no
/// such form, so this compares with the elements.
#[test]
fn a_region_value_may_read_the_results_own_loop() {
    let array = makearray(
        json!([[[1, 6]], [[2, 4]], [[3, 3]]]),
        vec![
            index(json!("c"), &[json!("i")]),
            op("*", vec![json!("i"), index(json!("c"), &[json!("i")])]),
            total(),
        ],
    );
    let rhs = faq(
        &["i"],
        json!({"i": {"from": "z"}}),
        op("-", vec![array, index(json!("y"), &[json!("i")])]),
    );
    let lifted = lift(&column(NZ, &["z"], rhs));
    for compiler in [Compiler::Interpreter, Compiler::Native] {
        let (_, got) = eval(&program(&lifted, compiler), 0, NX);
        for x in 0..NX {
            let c = |k: usize| input("Col.c", x, k);
            for k in 0..NZ {
                let v = match k {
                    2 => (1..NZ).fold(c(0), |sum, k| sum + c(k)),
                    1 | 3 => (k + 1) as f64 * c(k),
                    _ => c(k),
                };
                let want = v - input("Col.y", x, k);
                assert_eq!(got[x + NX * k], want, "{compiler:?} ({x}, {k})");
            }
        }
    }
}

/// A lift axis of named members has positions, not a `size`.
#[test]
fn a_lift_axis_of_members_lifts_the_array() {
    let array = makearray(
        json!([[[1, 6]], [[2, 4]]]),
        vec![slice(1, 6, 0, 1.5), slice(1, 3, 1, 2.5)],
    );
    let doc = column(NZ, &["z"], minus_y(array));
    let members = lift_onto(
        &doc,
        json!({"kind": "categorical", "members": ["a", "b", "c"]}),
    );
    assert_eq!(
        eval(&program(&members, Compiler::Native), 0, NX),
        eval(&program(&lift(&doc), Compiler::Native), 0, NX)
    );
}

/// `factor * c` over the region `lo..=hi` itself.
fn here(lo: i64, hi: i64, factor: f64) -> Value {
    let read = index(json!("c"), &[json!("p")]);
    faq(
        &["p"],
        json!({"p": [lo, hi]}),
        op("*", vec![json!(factor), read]),
    )
}

/// Batches of columns, and of single cells, read the lifted array where they
/// are.
#[test]
fn batches_read_the_lifted_array_at_their_own_cells() {
    let x = || "x".to_string();
    for (kind, n) in [
        (LaneKind::Columns { sets: vec![x()] }, NX),
        (
            LaneKind::Cells {
                sets: vec![x(), "z".to_string()],
            },
            NX * NZ,
        ),
    ] {
        let by_cell = n > NX;
        // A single cell of (x, z) has no state over x alone to read.
        let point = if by_cell { json!(7.5) } else { json!("g") };
        let array = makearray(
            json!([[[1, 5]], [[2, 4]], [[3, 3]]]),
            vec![here(1, 5, 1.5), here(2, 4, 2.5), point],
        );
        let doc = column(NZ, &["z"], minus_y(array));
        let prog = program(&lift(&doc), Compiler::Native);
        let (u, want) = eval(&prog, 0, NX);
        let p = prog.parameter_vector(&HashMap::new()).unwrap();
        let what = format!("{kind:?}");
        let lanes = prog.lanes(kind, n).expect(&what);
        let layout = lanes.layout();
        // Lane `l` is column `l % NX`, and level `l / NX` of single cells.
        let cells: Vec<i32> = (0..n)
            .flat_map(|l| match by_cell {
                true => vec![(l % NX) as i32 + 1, (l / NX) as i32 + 1],
                false => vec![l as i32 + 1],
            })
            .collect();
        let mut lane_u = vec![0.0; layout.u_len];
        let mut y = 0;
        for b in &layout.u {
            let whole = (prog.state_layout().iter())
                .find(|w| w.name == b.name)
                .unwrap();
            // The axes past the lanes' own, whole in each lane.
            let own = if by_cell { whole.shape.len().min(2) } else { 1 };
            let stride: usize = whole.shape[..own].iter().product();
            let inner: usize = whole.shape[own..].iter().product();
            for l in 0..n {
                for k in 0..inner {
                    lane_u[n * (b.offset + k) + l] = u[whole.flat_offset + l % stride + stride * k];
                }
            }
            if b.name == "Col.y" {
                y = n * b.offset;
            }
        }
        let mut du = vec![0.0; layout.u_len];
        lanes
            .eval_into(
                &lane_u,
                &[],
                &p,
                0.25,
                &prog.default_forcing(),
                &cells,
                n,
                &mut du,
                &mut lanes.new_workspace(),
            )
            .expect(&what);
        assert_eq!(du[y..y + NX * NZ], want[..], "{what}");
    }
}

/// The counts at 8 and at 512 regions, a default over the whole axis and one
/// region per element: the same arithmetic and selects at a cell, and a
/// document that is a constant factor larger than the column's own.
#[test]
fn work_at_a_cell_and_document_size_do_not_grow_with_the_regions() {
    let numbers = |k: usize, _: [usize; 2]| json!(1.5 + k as f64);
    let arrays = |k: usize, [lo, hi]: [usize; 2]| {
        let n = (hi - lo + 1) as i64;
        slice(1, n, lo as i64 - 1, k as f64 + 0.5)
    };
    let scalars = |k: usize, [lo, _]: [usize; 2]| match k {
        0 => json!(0.5),
        _ => op(
            "*",
            vec![json!(k as f64 + 0.5), index(json!("c"), &[json!(lo)])],
        ),
    };
    type Fill<'a> = &'a dyn Fn(usize, [usize; 2]) -> Value;
    let fills: [(&str, Fill); 3] = [
        ("numbers", &numbers),
        ("arrays", &arrays),
        ("scalars", &scalars),
    ];
    let counts = fills.map(|(what, fill)| {
        let counts = [8usize, 512].map(|n| {
            let regions: Vec<[usize; 2]> = std::iter::once([1, n])
                .chain((1..=n).map(|k| [k, k]))
                .collect();
            let values = (regions.iter().enumerate())
                .map(|(k, &r)| fill(k, r))
                .collect();
            let bounds: Vec<_> = regions.iter().map(|r| [r]).collect();
            let doc = column(n, &["z"], minus_y(makearray(json!(bounds), values)));
            let lifted = lift(&doc);
            let census = program(&lifted, Compiler::Native)
                .tape_census()
                .expect("a native census");
            let size = |f: &EsmFile| earthsci_ast::to_json(f).unwrap().len();
            let alone = load_string(&doc.to_string()).unwrap();
            let per_cell = (census.arithmetic + census.selects) as f64 / (NX * n) as f64;
            (per_cell, size(&lifted) as f64 / size(&alone) as f64)
        });
        println!("{what}: {counts:?}");
        (what, counts)
    });
    for (what, counts) in counts {
        let [(work, _), (work_512, growth)] = counts;
        assert!(
            work_512 <= work,
            "{what}: {work} then {work_512} operations a cell"
        );
        assert!(
            growth < 3.0,
            "{what}: {growth} times the column's own document"
        );
    }
}
