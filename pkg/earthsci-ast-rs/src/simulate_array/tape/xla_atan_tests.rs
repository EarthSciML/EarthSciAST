//! `atan` and `atan2(y, 1)` through the XLA emitter ([`super::xla_emit`]),
//! against the per-cell oracle (`f64::atan`).
//!
//! XLA:CPU in `xla_extension` 0.11.0 rewrites an `atan2` by the constant 1
//! into a vectorized `atan` that is wrong in most lanes at the default vector
//! width; the emitter used to spell `atan(x)` as exactly that `atan2(x, 1)`.
//! Each value below sits at many positions in the state (the 0.11.0 kernel's
//! error depends on the lane), and the specials (signed zeros, infinities,
//! NaN, huge arguments whose square overflows) are covered once each.

use super::test_support::{compile, d_eq, doc, idx};
use crate::simulate_array::ArrayCompiled;
use crate::xla_runtime::{CompileRhsError, CompiledRhs};
use serde_json::json;
use std::collections::HashMap;

fn states() -> Vec<f64> {
    let mut v = vec![
        0.0,
        -0.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        1e300,
        -1e300,
        1.5e154,
        -1.5e154,
        1e-300,
        -1e-300,
        f64::MAX,
        -f64::MAX,
    ];
    // Ordinary arguments, then the same few values over and over so each
    // lands in every lane of a 4-wide vector.
    v.extend((-400..=400).map(|k| k as f64 * 0.025));
    v.extend((-40..=40).map(|k| 10f64.powf(k as f64 * 0.2)));
    v.extend((-40..=40).map(|k| -(10f64.powf(k as f64 * 0.2))));
    for _ in 0..16 {
        v.extend([
            1.0,
            -1.0,
            0.5,
            3.0f64.sqrt(),
            1.0 / 3.0f64.sqrt(),
            2.0,
            10.0,
        ]);
    }
    v
}

#[test]
fn atan_and_atan2_by_one_match_the_oracle_in_every_lane() {
    if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
        eprintln!("SKIP: XLA_EXTENSION_DIR is unset, so there is no XLA runtime to test against");
        return;
    }
    let u0 = states();
    let n = u0.len() as i64;
    let u = || idx(json!("u"), &[json!("i")]);
    let w = || idx(json!("w"), &[json!("i")]);
    let compiled = compile(doc(
        json!({
            "u": {"type": "unknown", "shape": ["i"]},
            "w": {"type": "unknown", "shape": ["i"]}
        }),
        vec![
            d_eq("u", n, json!({"op": "atan", "args": [u()]})),
            d_eq("w", n, json!({"op": "atan2", "args": [w(), 1.0]})),
        ],
    ));
    // Both blocks hold the same arguments.
    let state: Vec<f64> = u0.iter().chain(u0.iter()).copied().collect();
    assert_matches_oracle(&compiled, &state);
}

#[test]
fn atan2_by_one_from_a_fixed_table_index_matches_the_oracle() {
    if std::env::var_os("XLA_EXTENSION_DIR").is_none() {
        eprintln!("SKIP: XLA_EXTENSION_DIR is unset, so there is no XLA runtime to test against");
        return;
    }
    let state = states();
    let runs = json!({"op": "const", "args": [], "value": [1.0, 2.0]});
    let compiled = compile(doc(
        json!({"rise": {"type": "unknown", "shape": ["i"]}}),
        vec![d_eq(
            "rise",
            state.len() as i64,
            json!({"op": "atan2", "args": [
                idx(json!("rise"), &[json!("i")]), idx(runs, &[json!(1)])
            ]}),
        )],
    ));
    let prog = assert_matches_oracle(&compiled, &state);
    assert_eq!(prog.opcode_count("LoadElem"), 1);
}

fn assert_matches_oracle(compiled: &ArrayCompiled, state: &[f64]) -> CompiledRhs {
    let prog = match CompiledRhs::compile(compiled) {
        Ok(p) => p,
        Err(CompileRhsError::Refused(e)) => panic!("refused rule {}: {}", e.rule, e.reason),
        Err(CompileRhsError::Runtime(m)) => panic!("xla runtime: {m}"),
    };
    assert_eq!(state.len(), compiled.state_variable_names().len());
    let params: HashMap<String, f64> = HashMap::new();
    let pv = compiled.debug_resolve_params(&params);
    let got = prog.eval(state, &pv, 0.0).expect("compiled eval");
    let (want, _) = compiled.debug_eval_rhs(state, 0.0, &params);
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        let x = state[i];
        assert!(
            w.to_bits() == x.atan().to_bits() || (w.is_nan() && x.is_nan()),
            "the oracle is f64::atan"
        );
        let ok = if w.is_nan() {
            g.is_nan()
        } else if *w == 0.0 || w.is_infinite() {
            g.to_bits() == w.to_bits()
        } else {
            // A few ulp: the emitter's `transcendental` class.
            (g - w).abs() <= 4.0 * f64::EPSILON * w.abs()
        };
        assert!(
            ok,
            "element {i}: atan({x:e}) compiled {g:e} vs oracle {w:e}"
        );
    }
    prog
}
