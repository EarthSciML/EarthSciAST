//! `cell_program` (API_SPEC §5.8) over array observeds that are prefix scans
//! along an axis that is not a cell set (esm-spec §4.3.1): an exclusive
//! forward scan `L[k, b, s] = Π_{i < s} m[k, b, i]^w[i]` and the exclusive
//! reverse scan `R` over `i > s`, the pair a product reduction's derivative
//! reads its exclusion products from (EarthSciASTDiff spec §3.5.1).
//! Reverse scans and scalarized reverse windows both fold from the top of
//! their range, matching the whole-domain program bit for bit.

#![cfg(not(target_arch = "wasm32"))]

use earthsci_ast::{Compiler, ProblemOptions, esm_problem, rhs_program};
use serde_json::{Value, json};

const NLEV: i64 = 4;
const NBIN: i64 = 3;
const NION: i64 = 7;

fn ix(v: &str, subs: &[&str]) -> Value {
    let mut args = vec![json!(v)];
    args.extend(subs.iter().map(|s| json!(s)));
    json!({"op": "index", "args": args})
}

fn scan(cmp: &str) -> Value {
    json!({"op": "faq", "args": [], "output_idx": ["k", "b", "s"], "reduce": "*",
        "ranges": {"k": {"from": "lev"}, "b": {"from": "bin"}, "s": {"from": "ion"}, "i": {"from": "ion"}},
        "filter": {"op": cmp, "args": ["i", "s"]},
        "expr": {"op": "^", "args": [ix("m", &["k", "b", "i"]), ix("w", &["i"])]}})
}

fn doc() -> Value {
    let kbc = json!({"k": {"from": "lev"}, "b": {"from": "bin"}, "c": {"from": "ion"}});
    let f = |e: Value| json!({"op": "faq", "args": [], "output_idx": ["k", "b", "c"], "ranges": kbc, "expr": e});
    json!({
        "esm": "2.0.0",
        "metadata": {"name": "cell_program_scans", "authors": ["test"]},
        "index_sets": {
            "lev": {"kind": "interval", "size": NLEV},
            "bin": {"kind": "interval", "size": NBIN},
            "ion": {"kind": "interval", "size": NION}
        },
        "models": {"M": {
            "variables": {
                "m": {"type": "unknown", "units": "1", "shape": ["lev", "bin", "ion"], "default": 1.0},
                "w": {"type": "parameter", "units": "1", "shape": ["ion"],
                      "default": [1.5, 0.5, 2.0, 1.0, 3.0, 0.25, 1.25]},
                "L": {"type": "unknown"},
                "R": {"type": "unknown"}
            },
            "equations": [
                {"lhs": "L", "rhs": scan("<")},
                {"lhs": "R", "rhs": scan(">")},
                {"lhs": f(json!({"op": "D", "args": [ix("m", &["k", "b", "c"])], "wrt": "t"})),
                 "rhs": f(json!({"op": "*", "args": [-1, ix("L", &["k", "b", "c"]), ix("R", &["k", "b", "c"])]}))}
            ]
        }}
    })
}

#[test]
fn a_reverse_scan_observed_is_the_whole_domain_value_bit_for_bit() {
    check_reverse_window(&doc(), true, None);
}

#[test]
fn a_reverse_scan_from_layers_to_interfaces_uses_one_scan() {
    let mut model = doc();
    model["index_sets"]["interface"] = json!({"kind": "interval", "size": NION + 1});
    let equations = &mut model["models"]["M"]["equations"];
    let mut suffix = scan(">=");
    suffix["ranges"]["s"] = json!({"from": "interface"});
    suffix["reduce"] = json!("+");
    equations[1]["rhs"] = suffix;
    // Read both faces of each layer, including the empty suffix at the top.
    equations[2]["rhs"]["expr"] = json!({
        "op": "-", "args": [ix("R", &["k", "b", "c"]),
            {"op": "index", "args": ["R", "k", "b", {"op": "+", "args": ["c", 1]}]}]
    });
    check_reverse_window(&model, true, None);

    let equations = &mut model["models"]["M"]["equations"];
    equations[1]["rhs"]["reduce"] = json!("*");
    // Expose the upper interface directly so the top layer reads the empty
    // product without rounding it in another operation.
    equations[2]["rhs"]["expr"] = json!({
        "op": "index", "args": ["R", "k", "b", {"op": "+", "args": ["c", 1]}]
    });
    check_reverse_window(&model, true, Some(1.0));
}

#[test]
fn reflection_preserves_a_nested_contraction_that_shadows_the_outer_index() {
    let mut model = doc();
    // Reading s makes this a per-element window. The nested i runs over a
    // different interval so reflecting its reads would change the result.
    model["models"]["M"]["equations"][1]["rhs"]["expr"] = json!({
        "op": "*", "args": [ix("m", &["k", "b", "i"]), "s",
            {"op": "faq", "args": [], "output_idx": [], "reduce": "*",
             "ranges": {"i": [1, 2]}, "expr": ix("w", &["i"])}]
    });
    check_reverse_window(&model, false, None);
}

fn check_reverse_window(model: &Value, expect_scan: bool, top: Option<f64>) {
    let prob = esm_problem(
        model,
        (0.0, 1.0),
        ProblemOptions {
            compiler: Some(Compiler::Native),
            ..Default::default()
        },
    )
    .expect("builds");
    let prog = rhs_program(&prob).expect("program");
    let n = prog.layout().u_len;
    assert_eq!(n as i64, NLEV * NBIN * NION);
    // Magnitudes spread over many decades, so a product associated another
    // way differs in its low bits.
    let u: Vec<f64> = (0..n)
        .map(|k| 10f64.powi((k * 7 % 13) as i32 - 6) * (1.0 + (k * 7919 % 101) as f64 / 101.0))
        .collect();
    let aux = vec![0.0; prog.layout().aux_len];
    let p = prog
        .parameter_vector(&Default::default())
        .expect("defaults");
    let fs = prog.default_forcing();
    let mut whole = vec![f64::NAN; n];
    let mut ws = prog.new_workspace();
    prog.eval_into(&u, &aux, &p, 0.0, &fs, &mut whole, &mut ws)
        .expect("whole-domain eval");
    let sets = vec!["lev".to_string(), "bin".to_string()];
    for capacity in [1, 3, 16] {
        let cp = prog.cell_program(&sets, capacity).expect("cell program");
        if expect_scan {
            let census = cp.tape_census();
            assert_eq!(
                census.instructions.get("Scan").copied().unwrap_or(0)
                    + census.micro_ops.get("Scan").copied().unwrap_or(0),
                1,
                "expected a reverse scan at capacity {capacity}"
            );
        }
        let mut cells = Vec::new();
        for k in 1..=NLEV as i32 {
            for b in 1..=NBIN as i32 {
                cells.extend([k, b]);
            }
        }
        let mut du = vec![f64::NAN; n];
        let mut cws = cp.new_workspace();
        cp.eval_cells_into(&u, &aux, &p, 0.0, &fs, &cells, &mut du, &mut cws)
            .expect("cell eval");
        if let Some(top) = top {
            // The layer axis is last in the column-major state layout.
            assert!(du[n - (NLEV * NBIN) as usize..].iter().all(|&v| v == top));
        }
        for s in 0..n {
            assert_eq!(
                du[s].to_bits(),
                whole[s].to_bits(),
                "capacity {capacity}, slot {s}"
            );
        }
    }
}
