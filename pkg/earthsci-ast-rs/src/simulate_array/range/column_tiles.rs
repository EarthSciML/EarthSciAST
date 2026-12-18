//! A whole-domain evaluation in column tiles (EarthSciAST #1037).
//!
//! A column program lifted over a horizontal grid (`lift_over`) is lowered
//! to one tape over the whole `[x, y, …]` box, and its slab holds every
//! intermediate of the column computation over every column at once: 38 GB
//! for RRTM longwave over 125 × 85 columns. Each of those intermediates is
//! per-column, so nothing but the inputs and the result needs to exist for
//! more than a few columns at a time.
//!
//! When a whole-domain tape's slab is large ([`MIN_SLAB_BYTES`]) and the
//! program is column-local over some index sets — every state carries them
//! and no rule reads another cell along them — [`RhsProgram::eval_into`]
//! runs the program's column lane program ([`super::cells`]) over every
//! cell of those sets, a tile of columns at a time, instead of the
//! whole-domain tape. The tile targets [`TILE_SLAB_BYTES`], and the compiled
//! lane and gather slabs must together be smaller than the whole-domain slab.
//!
//! This is an execution strategy, not a change of meaning: a lane program
//! is bitwise equal to the whole-domain program at every cell (API_SPEC
//! §5.8), so every element of `du` is the value the whole-domain tape
//! computes. Two internal differences from the public `cell_program`:
//!
//! - a 0-d state whose own rows are zero (a clock the program only reads)
//!   is held in every lane, each lane holding its one value
//!   ([`super::lanes::build`]'s `automatic` mode);
//! - a call that faults is evaluated again over the whole domain, so the
//!   fault reported is the one the whole-domain program reports first
//!   (CONFORMANCE_SPEC §5.19), not the first tile's.
//!
//! The sets are found, not declared: the index sets every state carries,
//! each over its whole extent and on one axis of each block, and the
//! largest subset of them the lane compiler accepts. A program that is not
//! column-local over any of them (a staggered dynamics core, a stencil
//! along the horizontal) is evaluated whole, as before.

use super::cells::{CellProgram, CellWorkspace};
use super::{RhsProgram, TileBlock, index_set_sizes};

/// A whole-domain slab smaller than this is evaluated whole.
pub(super) const MIN_SLAB_BYTES: usize = 256 << 20;
/// The slab a tile aims at.
pub(super) const TILE_SLAB_BYTES: usize = 64 << 20;

/// The column tiling of one program.
pub(super) struct ColumnTiles {
    pub(super) cells: CellProgram,
    /// Every cell of the tiled sets, `[D, n]` column-major, first set
    /// fastest: the order the whole-domain layout stores them in.
    pub(super) all: Vec<i32>,
}

impl std::fmt::Debug for ColumnTiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColumnTiles")
            .field("sets", &self.cells.sets())
            .field("capacity", &self.cells.capacity())
            .finish()
    }
}

/// A workspace's buffers for a tiled evaluation.
pub(super) struct TiledWs {
    pub(super) ws: CellWorkspace,
}

/// The column tiling of `prog`, when its whole-domain slab is at least
/// `min_slab` bytes and some index sets tile it into at least two tiles of
/// about `tile_slab` bytes each.
pub(super) fn plan(prog: &RhsProgram, min_slab: usize, tile_slab: usize) -> Option<ColumnTiles> {
    let inner = &*prog.inner;
    let tape = inner.tape.as_ref()?;
    let slab = tape.slab.total_elems.saturating_mul(8);
    if slab < min_slab.max(1) {
        return None;
    }
    let sizes = index_set_sizes(inner.flat.as_deref()?);
    let blocks: Vec<&TileBlock> = inner
        .layout
        .u
        .iter()
        .chain(&inner.layout.aux)
        .filter(|b| !b.sets.is_empty())
        .collect();
    // The sets of the largest block that every block carrying one holds
    // once, over the whole set. A block without one (a surface field
    // beside a column, a 0-d clock) is the lane compiler's to accept or
    // refuse.
    let largest = blocks.iter().max_by_key(|b| b.len())?;
    let candidates: Vec<String> = largest
        .sets
        .iter()
        .filter(|s| {
            !s.is_empty()
                && sizes.get(*s).is_some_and(|&n| n > 1)
                && blocks.iter().all(|b| {
                    let mut on = b.sets.iter().enumerate().filter(|(_, x)| x == s);
                    match (on.next(), on.next()) {
                        (Some((d, _)), None) => b.storage[d] == (1, sizes[*s]),
                        (None, _) => true,
                        _ => false,
                    }
                })
        })
        .cloned()
        .collect();
    // The largest subsets first; the first the lane compiler accepts wins.
    let k = candidates.len().min(8);
    let mut subsets: Vec<Vec<String>> = (1u32..1 << k)
        .map(|m| {
            (0..k)
                .filter(|i| m & (1 << i) != 0)
                .map(|i| candidates[i].clone())
                .collect()
        })
        .collect();
    subsets.sort_by_key(|s: &Vec<String>| std::cmp::Reverse(s.len()));
    for sets in subsets {
        let n_cells: i64 = sets.iter().map(|s| sizes[s]).product();
        let n_cells = usize::try_from(n_cells).ok()?;
        let per_cell = slab.div_ceil(n_cells).max(1);
        let capacity = (tile_slab / per_cell).clamp(1, n_cells);
        if capacity * 2 > n_cells {
            continue;
        }
        let Ok(cells) = prog.cell_program_inner(&sets, capacity, true) else {
            continue;
        };
        let extents: Vec<i64> = sets.iter().map(|s| sizes[s]).collect();
        let mut all = Vec::with_capacity(n_cells * sets.len());
        let mut cell = vec![1i64; sets.len()];
        for _ in 0..n_cells {
            all.extend(cell.iter().map(|&c| c as i32));
            for (c, &e) in cell.iter_mut().zip(&extents) {
                *c += 1;
                if *c <= e {
                    break;
                }
                *c = 1;
            }
        }
        return Some(ColumnTiles { cells, all });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Compiler, ProblemOptions, esm_problem, rhs_program};
    use serde_json::{Value, json};
    use std::collections::HashMap;

    const NX: usize = 4;
    const NY: usize = 3;
    const NLEV: usize = 5;

    fn ix(v: &str, subs: &[Value]) -> Value {
        let mut args = vec![json!(v)];
        args.extend(subs.iter().cloned());
        json!({"op": "index", "args": args})
    }

    fn table(sub: Value) -> Value {
        json!({"op": "index", "args": [
            {"op": "apply_operator", "args": [], "name": "refp", "bindings": {}}, sub]})
    }

    /// A column program lifted over `[x, y]`: a column sum over `lev`
    /// weighted by a closed constant table (an operator reference), a 0-d
    /// clock the program only reads (through a 0-d observed), interface
    /// values assembled by a `makearray` over `lev_nodes`, and a surface
    /// state. `shift` adds a read of the neighbouring column along
    /// `x` and `y`, which no column tile can serve. A temperature above
    /// 1000 reads the table out of range, a fault.
    fn doc(shift: bool) -> Value {
        let ijk = json!({"i": {"from": "x"}, "j": {"from": "y"}, "k": {"from": "lev"}});
        let ij = json!({"i": {"from": "x"}, "j": {"from": "y"}});
        let ijn = json!({"i": {"from": "x"}, "j": {"from": "y"}, "kn": {"from": "lev_nodes"}});
        let (i, j, k) = (json!("i"), json!("j"), json!("k"));
        let t = ix("T", &[i.clone(), j.clone(), k.clone()]);
        let sub =
            json!({"op": "ifelse", "args": [{"op": ">", "args": [t.clone(), 1000.0]}, 9, "k"]});
        let colsum = json!({"op": "faq", "args": [], "output_idx": ["i", "j"], "ranges": ij.clone(),
            "expr": {"op": "faq", "args": [], "output_idx": [], "ranges": {"k": {"from": "lev"}},
                "reduce": "+", "expr": {"op": "*", "args": [
                    ix("T", &[i.clone(), j.clone(), k.clone()]), ix("w", std::slice::from_ref(&k)),
                    table(k.clone())]}}});
        let mut dps = json!({"op": "-", "args": [
            {"op": "*", "args": [1e-6, ix("colsum", &[i.clone(), j.clone()])]},
            {"op": "*", "args": [1e-3, ix("ps", &[i.clone(), j.clone()])]}]});
        if shift {
            dps = json!({"op": "+", "args": [dps,
                {"op": "*", "args": [1e-7, ix("ps", &[json!({"op": "+", "args": ["i", 1]}),
                    json!({"op": "+", "args": ["j", 1]})])]}]});
        }
        let dt = json!({"op": "+", "args": [
            {"op": "*", "args": [-0.01, t]},
            {"op": "*", "args": [1e-4, ix("colsum", &[i.clone(), j.clone()])]},
            {"op": "*", "args": [1e-3, "g"]},
            {"op": "*", "args": [1e-5, ix("te", &[i.clone(), j.clone(), k.clone()])]},
            table(sub)]});
        // Interface temperatures over `lev_nodes`, assembled from regions:
        // the bottom and top rows copy a layer, the inner ones average two.
        let edge = |lev: Value, kn: (i64, i64)| {
            json!({"op": "faq", "args": [], "output_idx": ["a", "b", "c"],
                "ranges": {"a": {"from": "x"}, "b": {"from": "y"}, "c": [kn.0, kn.1]},
                "expr": ix("T", &[json!("a"), json!("b"), lev])})
        };
        let n = NLEV as i64;
        let te = json!({"op": "makearray", "args": [],
            "regions": [[[1, NX], [1, NY], [1, 1]], [[1, NX], [1, NY], [2, n]],
                        [[1, NX], [1, NY], [n + 1, n + 1]]],
            "values": [edge(json!(1), (1, 1)),
                {"op": "faq", "args": [], "output_idx": ["a", "b", "c"],
                 "ranges": {"a": {"from": "x"}, "b": {"from": "y"}, "c": [2, n]},
                 "expr": {"op": "*", "args": [0.5, {"op": "+", "args": [
                     ix("T", &[json!("a"), json!("b"), json!("c")]),
                     ix("T", &[json!("a"), json!("b"), json!({"op": "-", "args": ["c", 1]})])]}]}},
                edge(json!(n), (n + 1, n + 1))]});
        // The path from each interface to the top: a filtered sum over the
        // layers above, zero at the top interface.
        let path = json!({"op": "makearray", "args": [],
            "regions": [[[1, NX], [1, NY], [1, n]], [[1, NX], [1, NY], [n + 1, n + 1]]],
            "values": [{"op": "faq", "args": [], "output_idx": ["a", "b", "c"],
                "ranges": {"a": {"from": "x"}, "b": {"from": "y"}, "l": {"from": "lev"},
                           "c": {"from": "lev"}},
                "filter": {"op": ">=", "args": ["l", "c"]}, "reduce": "+",
                "expr": {"op": "*", "args": [ix("T", &[json!("a"), json!("b"), json!("l")]),
                    ix("w", &[json!("l")])]}}, 0]});
        let faq = |out: &[&str], ranges: &Value, e: Value| json!({"op": "faq", "args": [], "output_idx": out, "ranges": ranges, "expr": e});
        let d = |v: &str, out: &[&str], ranges: &Value, rhs: Value| {
            let subs: Vec<Value> = out.iter().map(|s| json!(s)).collect();
            json!({"lhs": faq(out, ranges, json!({"op": "D", "args": [ix(v, &subs)], "wrt": "t"})),
                   "rhs": faq(out, ranges, rhs)})
        };
        json!({
            "esm": "2.0.0",
            "metadata": {"name": "column_tiles", "authors": ["test"]},
            "index_sets": {
                "x": {"kind": "interval", "size": NX},
                "y": {"kind": "interval", "size": NY},
                "lev": {"kind": "interval", "size": NLEV},
                "lev_nodes": {"kind": "interval", "size": NLEV + 1}
            },
            "models": {"M": {
                "operators": {"refp": {"params": [], "body":
                    {"op": "const", "args": [], "value": [0.9, 0.8, 0.6, 0.4, 0.2]}}},
                "variables": {
                    "T": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev"], "default": 280.0},
                    "ps": {"type": "unknown", "units": "1", "shape": ["x", "y"], "default": 1.0e5},
                    "clk": {"type": "unknown", "units": "1", "default": 3.0},
                    "g": {"type": "unknown", "units": "1"},
                    "colsum": {"type": "unknown", "units": "1", "shape": ["x", "y"]},
                    "te": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev_nodes"]},
                    "path": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev_nodes"]},
                    "P": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev_nodes"], "default": 0.0},
                    "E": {"type": "unknown", "units": "1", "shape": ["x", "y", "lev_nodes"], "default": 0.0},
                    "w": {"type": "parameter", "units": "1", "shape": ["lev"],
                          "default": [1.0, 1.5, 2.25, 3.0, 4.5]}
                },
                "equations": [
                    {"lhs": "g", "rhs": {"op": "*", "args": [2.0, "clk"]}},
                    {"lhs": "colsum", "rhs": colsum},
                    {"lhs": "te", "rhs": te},
                    {"lhs": "path", "rhs": path},
                    d("T", &["i", "j", "k"], &ijk, dt),
                    d("ps", &["i", "j"], &ij, dps),
                    d("P", &["i", "j", "kn"], &ijn, ix("path", &[i.clone(), j.clone(), json!("kn")])),
                    d("E", &["i", "j", "kn"], &ijn, ix("te", &[i.clone(), j.clone(), json!("kn")])),
                    {"lhs": {"op": "D", "args": ["clk"], "wrt": "t"}, "rhs": 0.0}
                ]
            }}
        })
    }

    fn program(d: &Value) -> RhsProgram {
        let prob = esm_problem(
            d,
            (0.0, 1.0),
            ProblemOptions {
                compiler: Some(Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        rhs_program(&prob).expect("program")
    }

    /// Two builds of `d`: one evaluated whole, one tiled `capacity` columns
    /// at a time (`None` when the plan finds no tiling).
    fn pair(d: &Value, capacity_bytes: usize) -> (RhsProgram, RhsProgram, Option<Vec<String>>) {
        let whole = program(d);
        whole.inner.tiles.set(None).expect("undecided");
        let tiled = program(d);
        let tiles = plan(&tiled, 0, capacity_bytes);
        let sets = tiles.as_ref().map(|t| t.cells.sets().to_vec());
        tiled.inner.tiles.set(tiles).expect("undecided");
        (whole, tiled, sets)
    }

    fn state(prog: &RhsProgram, hot: &[usize]) -> Vec<f64> {
        let n = prog.n_states();
        let mut u: Vec<f64> = (0..n)
            .map(|k| 250.0 + ((k * 7919) % 101) as f64 / 3.0 + (k as f64).sqrt() * 1e-3)
            .collect();
        let t = prog.layout().block("M.T").expect("M.T").clone();
        for &h in hot {
            u[t.base + h] = 2000.0;
        }
        u
    }

    fn eval(prog: &RhsProgram, u: &[f64], keep: bool) -> Result<Vec<f64>, String> {
        let p = prog.parameter_vector(&HashMap::new()).expect("params");
        let mut ws = prog.new_workspace();
        ws.set_keep_unwritten(keep);
        let mut du = vec![if keep { 0.0 } else { f64::NAN }; prog.n_states()];
        prog.eval_into(u, &[], &p, 0.25, &prog.default_forcing(), &mut du, &mut ws)
            .map_err(|e| e.to_string())?;
        // A second call on the same workspace is the same.
        let mut again = vec![f64::NAN; prog.n_states()];
        ws.set_keep_unwritten(false);
        prog.eval_into(
            u,
            &[],
            &p,
            0.25,
            &prog.default_forcing(),
            &mut again,
            &mut ws,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(bits(&du), bits(&again));
        Ok(du)
    }

    /// The first block of `prog` where `a` and `b` differ (debugging aid).
    fn first_diff(prog: &RhsProgram, a: &[f64], b: &[f64]) -> Option<String> {
        prog.layout().u.iter().find_map(|blk| {
            (blk.base..blk.base + blk.len())
                .find(|&i| a[i].to_bits() != b[i].to_bits())
                .map(|i| format!("{} at {}: {:e} vs {:e}", blk.name, i - blk.base, a[i], b[i]))
        })
    }

    fn bits(v: &[f64]) -> Vec<u64> {
        v.iter().map(|x| x.to_bits()).collect()
    }

    #[test]
    fn census_counts_tiled_setup_once() {
        let mut d = doc(false);
        d["models"]["M"]["operators"]["refp"]["body"] = json!({
            "op": "faq", "args": [], "output_idx": ["k"], "ranges": {"k": [1, NLEV]},
            "expr": {"op": "exp", "args": ["k"]}
        });
        let (_, tiled, _) = pair(&d, 1);
        let tiles = tiled.column_tiles().expect("program is tiled");
        let batch = tiles.cells.tape_census();
        assert!(batch.primed_arithmetic > 0);
        let census = tiled.tape_census().unwrap();
        assert_eq!(census.primed_arithmetic, batch.primed_arithmetic);
        assert_eq!(census.arithmetic, batch.arithmetic * (NX * NY) as u64);
    }

    #[test]
    fn a_tiled_evaluation_is_the_whole_domain_one_bit_for_bit() {
        let d = doc(false);
        let slab = program(&d).inner.tape.as_ref().unwrap().slab.total_elems * 8;
        let per_cell = slab.div_ceil(NX * NY);
        let xy = Some(vec!["x".to_string(), "y".to_string()]);
        // One column per tile, five (the last tile padded), and more than
        // half the columns, where tiles along `x` alone (each lane a whole
        // `[y, lev]` slice) are the largest set that still cuts the slab.
        for (columns, want) in [(1, xy.clone()), (5, xy), (7, Some(vec!["x".to_string()]))] {
            let (whole, tiled, sets) = pair(&d, per_cell * columns);
            assert_eq!(sets, want);
            assert!(matches!(
                tiled.new_workspace().exec,
                super::super::WsExec::Tiled(_)
            ));
            let u = state(&whole, &[]);
            for keep in [false, true] {
                let a = eval(&whole, &u, keep).expect("whole");
                let b = eval(&tiled, &u, keep).expect("tiled");
                assert_eq!(first_diff(&whole, &a, &b), None);
            }
        }
    }

    #[test]
    fn a_tiled_workspace_reports_the_tapes_it_uses() {
        let mut d = doc(false);
        let model = &mut d["models"]["M"];
        model["variables"]["diagnostic"] = json!({"type": "unknown", "units": "1"});
        model["equations"].as_array_mut().unwrap().push(json!({
            "lhs": "diagnostic", "rhs": {"op": "+", "args": ["clk", 1.0]}
        }));
        let prog = program(&d);
        let whole = prog.passes().to_vec();
        let tiles = plan(&prog, 0, 1).expect("column tiling");
        let tiled = tiles.cells.passes().to_vec();
        assert_ne!(whole, tiled);
        prog.inner.tiles.set(Some(tiles)).expect("undecided");
        assert!(matches!(
            prog.new_workspace().exec,
            super::super::WsExec::Tiled(_)
        ));
        assert_eq!(prog.passes(), tiled);
        assert_eq!(prog.whole_domain_passes(), whole);
    }

    #[test]
    fn a_reverse_window_keeps_its_output_axis_whole() {
        let mut d = doc(false);
        let model = &mut d["models"]["M"];
        model["variables"]["w"]["default"] = json!([1e16, -1e16, 1.0, 0.0, 0.0]);
        let region = &mut model["equations"][3]["rhs"]["values"][0];
        region["filter"]["args"] = json!(["l", "a"]);
        region["expr"]["args"][0] = ix("T", &[json!("a"), json!("b"), json!("c")]);
        let (whole, tiled, sets) = pair(&d, 1);
        assert_eq!(sets, Some(vec!["y".to_string()]));
        let u = vec![1.0; whole.n_states()];
        let a = eval(&whole, &u, false).unwrap();
        let b = eval(&tiled, &u, false).unwrap();
        assert_eq!(a[whole.layout().block("M.P").unwrap().base].to_bits(), 0);
        assert_eq!(first_diff(&whole, &a, &b), None);
    }

    #[test]
    fn a_dropped_output_only_observed_can_fault() {
        let mut d = doc(false);
        let model = &mut d["models"]["M"];
        model["variables"]["lookup"] = json!({"type": "parameter", "units": "1", "default": 1});
        model["variables"]["diagnostic"] = json!({"type": "unknown", "units": "1"});
        model["equations"].as_array_mut().unwrap().push(json!({
            "lhs": "diagnostic", "rhs": table(json!("lookup"))
        }));
        let (_, prog, sets) = pair(&d, 1);
        assert_eq!(sets, None);
        let u = state(&prog, &[]);
        let forcing = prog.default_forcing();
        let mut ws = prog.new_workspace();
        let mut du = vec![0.0; u.len()];
        let p = prog.parameter_vector(&HashMap::new()).unwrap();
        prog.eval_into(&u, &[], &p, 0.0, &forcing, &mut du, &mut ws)
            .unwrap();
        let p = prog
            .parameter_vector(&HashMap::from([("M.lookup".to_string(), 9.0)]))
            .unwrap();
        let error = prog
            .eval_into(&u, &[], &p, 0.0, &forcing, &mut du, &mut ws)
            .unwrap_err();
        assert!(
            error.to_string().contains("E_TREEWALK_CONSTARRAY_OOB"),
            "{error}"
        );
    }

    #[test]
    fn carried_derivatives_must_be_safe_to_elide() {
        let mut d = doc(false);
        d["index_sets"]["other"] = json!({"kind": "interval", "size": 2});
        let model = &mut d["models"]["M"];
        model["variables"]["carried"] = json!({
            "type": "unknown", "units": "1", "shape": ["other"], "default": 1.0
        });
        let ranges = json!({"q": {"from": "other"}});
        let lhs = json!({"op": "faq", "args": [], "output_idx": ["q"], "ranges": ranges,
            "expr": {"op": "D", "args": [ix("carried", &[json!("q")])], "wrt": "t"}});
        let rhs = json!({"op": "faq", "args": [], "output_idx": ["q"], "ranges": ranges,
            "expr": 0.0});
        let equations = model["equations"].as_array_mut().unwrap();
        let at = equations.len();
        equations.push(json!({"lhs": lhs, "rhs": rhs}));
        let (_, _, sets) = pair(&d, 1);
        assert!(sets.is_some(), "positive zero can be carried");

        d["models"]["M"]["equations"][at]["rhs"]["expr"] = json!(-0.0);
        let (_, prog, sets) = pair(&d, 1);
        assert_eq!(sets, None);
        let u = state(&prog, &[]);
        let du = eval(&prog, &u, false).unwrap();
        let block = prog.layout().block("M.carried").unwrap();
        assert!(
            du[block.base..block.base + block.len()]
                .iter()
                .all(|v| v.to_bits() == (-0.0_f64).to_bits())
        );

        let rhs = &mut d["models"]["M"]["equations"][at]["rhs"];
        rhs["expr"] = json!(0.0);
        rhs["filter"] = json!({"op": ">", "args": [table(json!(9)), 0.0]});
        let (_, prog, sets) = pair(&d, 1);
        assert_eq!(sets, None);
        let error = eval(&prog, &u, false).unwrap_err();
        assert!(error.contains("E_TREEWALK_CONSTARRAY_OOB"), "{error}");
    }

    #[test]
    fn a_forcing_slot_duplicated_in_both_slabs_can_make_tiling_larger() {
        let ranges = json!({"i": {"from": "x"}});
        let level = json!({"op": "ifelse", "args": [{"op": "<", "args": ["t", 0.5]}, 1, 2]});
        let d = json!({
            "esm": "2.0.0",
            "metadata": {"name": "duplicate_forcing", "authors": ["test"]},
            "index_sets": {
                "x": {"kind": "interval", "size": 8},
                "z": {"kind": "interval", "size": 64}
            },
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                    "F": {"type": "parameter", "units": "1", "shape": ["x", "z"], "default": 1.0,
                        "update": {"kind": "schedule", "interval": 60.0, "handler": {"handler_id": "reload"}}}
                },
                "equations": [{
                    "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": ranges,
                        "expr": {"op": "D", "args": [ix("u", &[json!("i")])], "wrt": "t"}},
                    "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": ranges,
                        "expr": {"op": "+", "args": [ix("F", &[json!("i"), json!(1)]),
                            ix("F", &[json!("i"), level])]}}
                }]
            }}
        });
        let prog = program(&d);
        assert!(prog.cell_program(&["x".to_string()], 1).is_ok());
        assert!(plan(&prog, 0, 1).is_none());
    }

    #[test]
    fn a_tiled_fault_is_the_whole_domain_fault() {
        let d = doc(false);
        let (whole, tiled, sets) = pair(&d, 1);
        assert!(sets.is_some());
        // Hot cells in the last column and in the first: the first tile
        // meets the first column's, the whole-domain program reports the
        // one its order meets first.
        let last = NX * NY - 1;
        let u = state(&whole, &[last, NX * NY * 2]);
        let a = eval(&whole, &u, false).expect_err("faults");
        let b = eval(&tiled, &u, false).expect_err("faults");
        assert_eq!(a, b);
        // The workspace still evaluates once the state is back in range.
        let u = state(&whole, &[]);
        assert_eq!(
            bits(&eval(&whole, &u, false).unwrap()),
            bits(&eval(&tiled, &u, false).unwrap())
        );
    }

    #[test]
    fn a_program_that_reads_other_columns_is_not_tiled() {
        let (_, tiled, sets) = pair(&doc(true), 1);
        assert_eq!(sets, None);
        assert!(matches!(
            tiled.new_workspace().exec,
            super::super::WsExec::Tape(_)
        ));
    }

    #[test]
    fn the_public_cell_program_still_refuses_a_0d_state() {
        let prog = program(&doc(false));
        let sets = vec!["x".to_string(), "y".to_string()];
        let err = prog
            .cell_program(&sets, 2)
            .expect_err("refused")
            .to_string();
        assert!(err.contains("clk"), "{err}");
        assert!(prog.cell_program_inner(&sets, 2, true).is_ok());
    }

    #[test]
    fn a_small_slab_is_evaluated_whole() {
        let prog = program(&doc(false));
        assert!(plan(&prog, MIN_SLAB_BYTES, TILE_SLAB_BYTES).is_none());
        assert!(matches!(
            prog.new_workspace().exec,
            super::super::WsExec::Tape(_)
        ));
    }
}
