//! A field `ic(aw) ~ aw0` whose observed `aw0 = rh * c` over `lev` is written
//! elementwise (no `faq`), over parameters (EarthSciAST#841, esm-spec
//! §11.4.2): the start is `0.01 rh` per element, repeated along `bin` when
//! `aw` is over `lev × bin`, at any sizes (size-1 index sets included), and
//! over `lev`, `aw0`'s own shape.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemInput, ProblemOptions, esm_problem, initial_state};
use serde_json::{Value, json};

fn doc(nlev: usize, nbin: usize, rh: &[f64], with_bin: bool) -> Value {
    let (shape, idx, ranges) = if with_bin {
        (
            json!(["lev", "bin"]),
            json!(["i", "j"]),
            json!({"i": {"from": "lev"}, "j": {"from": "bin"}}),
        )
    } else {
        (json!(["lev"]), json!(["i"]), json!({"i": {"from": "lev"}}))
    };
    let mut aw_ij = vec![json!("aw")];
    aw_ij.extend(idx.as_array().unwrap().iter().cloned());
    json!({
        "esm": "2.5.0",
        "metadata": {"name": "m"},
        "index_sets": {
            "lev": {"kind": "interval", "size": nlev},
            "bin": {"kind": "interval", "size": nbin}
        },
        "models": {"K": {
            "variables": {
                "aw": {"type": "unknown", "shape": shape},
                "aw0": {"type": "unknown", "shape": ["lev"]},
                "rh": {"type": "parameter", "shape": ["lev"], "default": rh},
                "c": {"type": "parameter", "default": 0.01}
            },
            "equations": [
                {"lhs": {"op": "D", "args": ["aw"], "wrt": "t"},
                 "rhs": {"op": "faq", "args": [], "output_idx": idx, "ranges": ranges,
                         "expr": {"op": "-", "args": [{"op": "index", "args": aw_ij}]}}},
                {"lhs": {"op": "ic", "args": ["aw"]}, "rhs": "aw0"},
                {"lhs": "aw0", "rhs": {"op": "*", "args": ["rh", "c"]}}
            ]
        }}
    })
}

#[test]
fn a_field_ic_reads_an_elementwise_observed() {
    for (nlev, nbin) in [(1, 1), (2, 3), (3, 2)] {
        let rh: Vec<f64> = if nlev == 1 {
            vec![36.5]
        } else {
            (0..nlev).map(|k| 90.0 - 10.0 * k as f64).collect()
        };
        for with_bin in [true, false] {
            let d = doc(nlev, nbin, &rh, with_bin);
            let prob = esm_problem(
                ProblemInput::Json(&d),
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(Compiler::Native),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{nlev}x{nbin} with_bin={with_bin}: {e}"));
            let reps = if with_bin { nbin } else { 1 };
            let want: Vec<f64> = (0..reps)
                .flat_map(|_| rh.iter().map(|r| r * 0.01))
                .collect();
            assert_eq!(
                initial_state(&prob).unwrap(),
                want,
                "{nlev}x{nbin} with_bin={with_bin}"
            );
        }
    }
}

/// `doc` with `ic(aw)` replaced by `ic`, `aw` given the default `-1`, and the
/// extra elementwise observeds `extra` over `lev`.
fn doc_with(
    nlev: usize,
    nbin: usize,
    rh: &[f64],
    with_bin: bool,
    ic: Value,
    extra: &[(&str, Value)],
) -> Value {
    let mut d = doc(nlev, nbin, rh, with_bin);
    let m = &mut d["models"]["K"];
    m["variables"]["aw"]["default"] = json!(-1.0);
    m["equations"][1]["rhs"] = ic;
    for (name, rhs) in extra {
        m["variables"][*name] = json!({"type": "unknown", "shape": ["lev"]});
        m["equations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"lhs": name, "rhs": rhs}));
    }
    d
}

fn start(d: &Value) -> Vec<f64> {
    let prob = esm_problem(
        ProblemInput::Json(d),
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{e}"));
    initial_state(&prob).unwrap()
}

/// An `ic` that sets some of `aw`'s cells (`faq` over `i` in `[1, nlev - 1]`,
/// or a filter `i < nlev`) reads the elementwise observed by name, as every
/// `ic` does (esm-spec §11.4.2); the cells it does not set keep `aw`'s default.
#[test]
fn a_partial_field_ic_reads_an_elementwise_observed() {
    let rh = [90.0, 80.0, 70.0];
    for with_bin in [true, false] {
        let (idx, ranges) = if with_bin {
            (
                json!(["i", "j"]),
                json!({"i": [1, 2], "j": {"from": "bin"}}),
            )
        } else {
            (json!(["i"]), json!({"i": [1, 2]}))
        };
        for reads in ["aw0", "aw1"] {
            let ic = json!({"op": "faq", "args": [], "output_idx": idx, "ranges": ranges,
                            "expr": {"op": "index", "args": [reads, "i"]}});
            let d = doc_with(
                3,
                2,
                &rh,
                with_bin,
                ic,
                &[("aw1", json!({"op": "*", "args": ["aw0", 2.0]}))],
            );
            let f = |r: f64| {
                if reads == "aw1" {
                    r * 0.01 * 2.0
                } else {
                    r * 0.01
                }
            };
            let col = vec![f(rh[0]), f(rh[1]), -1.0];
            let want: Vec<f64> = (0..if with_bin { 2 } else { 1 })
                .flat_map(|_| col.iter().copied())
                .collect();
            assert_eq!(start(&d), want, "with_bin={with_bin} reads={reads}");
        }
    }
    let ic = json!({"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": {"from": "lev"}},
                    "filter": {"op": "<", "args": ["i", 3]},
                    "expr": {"op": "index", "args": ["aw0", "i"]}});
    let d = doc_with(3, 2, &rh, false, ic, &[]);
    assert_eq!(start(&d), vec![rh[0] * 0.01, rh[1] * 0.01, 0.0]);
}

/// `ic(aw) ~ aw1` with `aw1 = aw0 * 2` and `aw0 = rh * c`, both elementwise.
#[test]
fn a_field_ic_reads_a_two_level_elementwise_chain() {
    for (nlev, nbin) in [(1, 1), (2, 3), (3, 2)] {
        let rh: Vec<f64> = (0..nlev).map(|k| 90.0 - 10.0 * k as f64).collect();
        for with_bin in [true, false] {
            let d = doc_with(
                nlev,
                nbin,
                &rh,
                with_bin,
                json!("aw1"),
                &[("aw1", json!({"op": "*", "args": ["aw0", 2.0]}))],
            );
            let reps = if with_bin { nbin } else { 1 };
            let want: Vec<f64> = (0..reps)
                .flat_map(|_| rh.iter().map(|r| r * 0.01 * 2.0))
                .collect();
            assert_eq!(start(&d), want, "{nlev}x{nbin} with_bin={with_bin}");
        }
    }
}
