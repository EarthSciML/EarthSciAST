//! Table reads whose subscripts each vary along some axes of the result only:
//! the walk by rows of the innermost axis ([`super::ir::Instr::DataGather`]) against the
//! per-cell oracle, for every number of axes.

use super::test_support::{
    AbOptions, Scratches, ab_harness, compile, d_eq_over, doc, idx, minus, no_params, plus,
    seeded_state,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};

fn floor(a: serde_json::Value) -> serde_json::Value {
    json!({"op": "floor", "args": [a]})
}

/// A table read whose subscripts each vary along one axis of a box of one to
/// five axes, as an absorption table's do (`table[k[level], g]` over columns,
/// `g` and levels), through every executor and both storage orders. A subscript
/// outside the table in a taken arm faults as the oracle does; one outside only
/// in untaken arms does not.
#[test]
fn table_reads_along_some_axes_agree_for_every_rank() {
    let axes = ["i", "j", "k", "l", "m"];
    let sizes = [3, 2, 2, 3, 2];
    for rank in 1..=5usize {
        let out = &axes[..rank];
        let ranges: serde_json::Map<_, _> = (0..rank)
            .map(|d| (axes[d].to_string(), json!([1, sizes[d]])))
            .collect();
        let at: Vec<serde_json::Value> = out.iter().map(|a| json!(a)).collect();
        // One state along each axis in turn, and the axis itself.
        let along = |axis: usize, k: i64| {
            plus(
                floor(idx(json!(format!("s{axis}")), &[json!(axes[axis])])),
                json!(k),
            )
        };
        for (k, faults) in [(2, false), (3, true)] {
            let first = 0;
            let last = rank - 1;
            let subs = [along(first, k), json!(axes[last]), along(last, 2)];
            let table = json!([
                [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]],
                [[1.5, 2.5, 3.5], [4.5, 5.5, 6.5], [7.5, 8.5, 9.5]],
                [[0.1, 0.2, 0.3], [0.4, 0.5, 0.6], [0.7, 0.8, 0.9]]
            ]);
            let positive = |axis: usize| json!({"op": ">", "args": [idx(json!(format!("s{axis}")), &[json!(axes[axis])]), 0.0]});
            let body = json!({"op": "ifelse", "args": [
                positive(first),
                {"op": "ifelse", "args": [positive(last), idx(json!("C"), &subs), 1.0]},
                0.0]});
            let mut vars = json!({
                "u": {"type": "unknown", "shape": out},
                "C": {"type": "unknown", "shape": ["a", "b", "c"]}
            });
            let mut eqs = vec![
                json!({"lhs": "C", "rhs": {"op": "const", "args": [], "value": table}}),
                d_eq_over(
                    "u",
                    out,
                    json!(ranges),
                    plus(
                        body,
                        json!({"op": "*", "args": [0.5, idx(json!("u"), &at)]}),
                    ),
                ),
            ];
            for axis in HashSet::from([first, last]) {
                let name = format!("s{axis}");
                vars[&name] = json!({"type": "unknown", "shape": [axes[axis]]});
                let own = idx(json!(name.as_str()), &[json!(axes[axis])]);
                eqs.push(d_eq_over(
                    &name,
                    &[axes[axis]],
                    json!({axes[axis]: [1, sizes[axis]]}),
                    minus(json!(0), own),
                ));
            }
            let compiled = compile(doc(vars, eqs));
            let opts = AbOptions {
                params: &no_params(),
                seeds: 6,
                lo: -2.0,
                hi: 2.0,
                times: &[0.0],
                scratches: Scratches::FreshWithFaults,
                row_major_and_split: true,
            };
            ab_harness(&compiled, &opts);
            let n = compiled.state_variable_names().len();
            let latched = (0..6).any(|seed| {
                crate::simulate_array::take_const_array_oob();
                let state = seeded_state(n, seed, -2.0, 2.0);
                compiled.debug_eval_rhs(&state, 0.0, &HashMap::new());
                crate::simulate_array::take_const_array_oob().is_some()
            });
            assert_eq!(latched, faults, "rank {rank}, + {k}");
        }
    }
}
