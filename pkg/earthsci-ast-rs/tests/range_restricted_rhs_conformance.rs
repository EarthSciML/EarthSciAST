//! The `range_restricted_rhs` conformance suite (CONFORMANCE_SPEC §5.50,
//! `tests/conformance/range_restricted_rhs/README.md`): every case of the
//! manifest, under `Compiler::Native`, each checked bitwise against the same
//! selected program evaluated over the whole domain.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use earthsci_ast::{
    AxisCut, AxisRead, Compiler, Decomposition, ElementReads, ForcingSet, LaneKind, ProblemOptions,
    ReadAt, ReadKind, RhsProgram, RhsSelection, SharePosition, SimulateError, TermOrigin,
    TileBlock, TileBox, TileLayout, esm_problem, rhs_program,
};
use serde_json::Value;

use crate::common;

fn suite_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("RANGE_RESTRICTED_RHS_DIR") {
        return PathBuf::from(dir);
    }
    common::repo_fixture("conformance/range_restricted_rhs")
}

fn manifest() -> Value {
    common::read_json(suite_dir().join("manifest.json"))
}

/// The manifest's state generator: `0.5 + h(v, k)`.
fn state_value(var: &str, k: u32) -> f64 {
    let mut f: u32 = 0x811c_9dc5;
    for b in var.as_bytes() {
        f ^= u32::from(*b);
        f = f.wrapping_mul(0x0100_0193);
    }
    let mut x = f.wrapping_add(0x9e37_79b1u32.wrapping_mul(k));
    x ^= x >> 16;
    x = x.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 13;
    x = x.wrapping_mul(0xc2b2_ae35);
    x ^= x >> 16;
    0.5 + f64::from(x) / 4_294_967_296.0
}

/// The global `(u, aux)` of `prog` in its whole-domain layout.
fn global_state(prog: &RhsProgram) -> (Vec<f64>, Vec<f64>) {
    let lay = prog.layout();
    let fill = |blocks: &[TileBlock], n: usize| {
        let mut x = vec![0.0; n];
        for v in blocks {
            for k in 0..v.len() {
                x[v.base + k] = state_value(&v.name, k as u32 + 1);
            }
        }
        x
    };
    (fill(&lay.u, lay.u_len), fill(&lay.aux, lay.aux_len))
}

fn selection(c: &Value) -> RhsSelection {
    let sel = &c["selection"];
    let writes = match &sel["writes"] {
        Value::Array(a) => Some(a.iter().map(|x| x.as_str().unwrap().to_string()).collect()),
        _ => None,
    };
    let terms = match &sel["terms"] {
        Value::Array(a) => Some(
            a.iter()
                .map(|x| serde_json::from_value::<TermOrigin>(x.clone()).unwrap())
                .collect(),
        ),
        _ => None,
    };
    RhsSelection { writes, terms }
}

fn decomposition(c: &Value) -> Decomposition {
    let d = &c["decomposition"];
    Decomposition {
        axes: d["axes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| AxisCut {
                index_set: a["index_set"].as_str().unwrap().to_string(),
                period: a["period"].as_i64(),
            })
            .collect(),
        faces: d["faces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f[0].as_str().unwrap().to_string(),
                    f[1].as_str().unwrap().to_string(),
                )
            })
            .collect(),
    }
}

fn tile_box(t: &Value) -> TileBox {
    let ranges = |b: &Value| {
        b.as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v[0].as_i64().unwrap()..=v[1].as_i64().unwrap()))
            .collect()
    };
    TileBox {
        owned: ranges(&t["owned"]),
        storage: ranges(&t["storage"]),
    }
}

fn program(c: &Value) -> Result<RhsProgram, SimulateError> {
    let path = suite_dir().join(c["document"].as_str().unwrap());
    let mut opts = ProblemOptions {
        compiler: Some(Compiler::Native),
        ..Default::default()
    };
    if let Some(m) = c["metaparameters"].as_object() {
        for (k, v) in m {
            opts.metaparameters.insert(k.clone(), v.as_i64().unwrap());
        }
    }
    // Array parameters as forcing slots, so that a test can change them.
    if c["kind"] == "element_reads" {
        opts.runtime_array_parameters = true.into();
    }
    let prob = esm_problem(path.as_path(), (0.0, 1.0), opts)?;
    let prog = rhs_program(&prob)?;
    prog.select(&selection(c))
}

/// The whole-domain reference `G` of `op` at the generated state.
fn reference(op: &RhsProgram) -> Vec<f64> {
    reference_at(op, 0.0)
}

/// [`reference`] at time `t`.
fn reference_at(op: &RhsProgram, t: f64) -> Vec<f64> {
    let (u, aux) = global_state(op);
    let p = op.parameter_vector(&Default::default()).expect("defaults");
    let fs = op.default_forcing();
    let mut du = vec![f64::NAN; op.layout().u_len];
    let mut ws = op.new_workspace();
    op.eval_into(&u, &aux, &p, t, &fs, &mut du, &mut ws)
        .expect("whole-domain evaluation");
    du
}

/// The period of an axis on `set` under `dec` (a face set takes its cell
/// set's period).
fn period_of(dec: &Decomposition, set: &str) -> Option<i64> {
    let cell = dec
        .faces
        .iter()
        .find(|(f, _)| f == set)
        .map(|(_, c)| c.as_str())
        .unwrap_or(set);
    dec.axes
        .iter()
        .find(|a| a.index_set == cell)
        .and_then(|a| a.period)
}

/// The global multi-index of each element of `storage` (column-major), or
/// `None` for a dead cell: per the README, an in-domain cell is itself, a cell
/// outside `1..N` on a periodic axis is its wrapped index, any other is dead.
fn storage_cells(
    storage: &[(i64, i64)],
    global: &[(i64, i64)],
    periods: &[Option<i64>],
) -> Vec<Option<Vec<i64>>> {
    let n: usize = storage
        .iter()
        .map(|(lo, hi)| (hi - lo + 1) as usize)
        .product();
    let mut out = Vec::with_capacity(n.max(1));
    if storage.is_empty() {
        out.push(Some(Vec::new()));
        return out;
    }
    for k in 0..n {
        let mut rem = k;
        let mut g = Vec::with_capacity(storage.len());
        let mut dead = false;
        for d in 0..storage.len() {
            let ext = (storage[d].1 - storage[d].0 + 1) as usize;
            let x = storage[d].0 + (rem % ext) as i64;
            rem /= ext;
            let (lo, hi) = global[d];
            if x >= lo && x <= hi {
                g.push(x);
            } else if let Some(p) = periods[d] {
                g.push((x - 1).rem_euclid(p) + 1);
            } else {
                dead = true;
                g.push(x);
            }
        }
        out.push((!dead).then_some(g));
    }
    out
}

fn slot_of(lay: &TileLayout, name: &str, g: &[i64]) -> usize {
    lay.block(name).unwrap().slot(g).unwrap()
}

/// Fill a tile's `(u_S, aux_S)` from the global state.
fn fill_tile(
    tile: &TileLayout,
    whole: &TileLayout,
    dec: &Decomposition,
    gu: &[f64],
    gaux: &[f64],
) -> (Vec<f64>, Vec<f64>) {
    let fill = |blocks: &[TileBlock], n: usize| {
        let mut x = vec![f64::NAN; n];
        for v in blocks {
            let (w, src) = match whole.u.iter().find(|b| b.name == v.name) {
                Some(w) => (w, gu),
                None => (whole.aux.iter().find(|b| b.name == v.name).unwrap(), gaux),
            };
            let periods: Vec<Option<i64>> = (0..v.storage.len())
                .map(|d| v.sets.get(d).and_then(|s| period_of(dec, s)))
                .collect();
            for (k, g) in storage_cells(&v.storage, &w.storage, &periods)
                .into_iter()
                .enumerate()
            {
                if let Some(g) = g {
                    x[v.base + k] = src[w.slot(&g).unwrap()];
                }
            }
        }
        x
    };
    (fill(&tile.u, tile.u_len), fill(&tile.aux, tile.aux_len))
}

/// Every owned cell (global multi-index) of each `u` variable of a tile.
fn owned_cells(tile: &TileLayout) -> Vec<(String, Vec<i64>)> {
    let mut out = Vec::new();
    for v in &tile.u {
        let n: usize = v
            .owned
            .iter()
            .map(|(lo, hi)| (hi - lo + 1) as usize)
            .product();
        for k in 0..n.max(1) {
            let mut rem = k;
            let g: Vec<i64> = v
                .owned
                .iter()
                .map(|&(lo, hi)| {
                    let ext = (hi - lo + 1) as usize;
                    let x = lo + (rem % ext) as i64;
                    rem /= ext;
                    x
                })
                .collect();
            out.push((v.name.clone(), g));
        }
    }
    out
}

fn halo_rows(v: &Value) -> BTreeSet<(String, String, i64, i64)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["variable"].as_str().unwrap().to_string(),
                r["index_set"].as_str().unwrap().to_string(),
                r["lo"].as_i64().unwrap(),
                r["hi"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn code_of(e: &SimulateError) -> String {
    match e {
        SimulateError::RangeRestriction { code, .. } => code.to_string(),
        SimulateError::CompilerUnavailable { .. } => "compiler_unavailable".to_string(),
        other => {
            let s = other.to_string();
            if s.contains("compiler_refused_rule") || s.contains("CompilerRefusedRule") {
                "compiler_refused_rule".to_string()
            } else {
                s
            }
        }
    }
}

fn check_error(e: &SimulateError, expect: &Value) -> Result<(), String> {
    let code = expect["code"].as_str().unwrap();
    let got = code_of(e);
    let msg = e.to_string();
    if got != code && !msg.contains(code) {
        return Err(format!("expected {code}, got {got}: {msg}"));
    }
    for key in ["variable", "index_set"] {
        if let Some(name) = expect[key].as_str()
            && !msg.contains(name)
        {
            return Err(format!(
                "the {code} message does not name {key} `{name}`: {msg}"
            ));
        }
    }
    Ok(())
}

fn tile_partition(c: &Value) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let dec = decomposition(c);
    let halo = op.halo(&dec).map_err(|e| format!("halo: {e}"))?;
    let got: BTreeSet<_> = halo
        .reach
        .iter()
        .map(|((v, s), &(lo, hi))| (v.clone(), s.clone(), lo, hi))
        .collect();
    let want = halo_rows(&c["halo"]);
    if got != want {
        return Err(format!("halo: got {got:?}, want {want:?}"));
    }
    let g = reference(&op);
    let (gu, gaux) = global_state(&op);
    let p = op.parameter_vector(&Default::default()).expect("defaults");
    let fs = op.default_forcing();
    let whole = op.layout().clone();
    for tiling in c["tilings"].as_array().unwrap() {
        let tid = tiling["id"].as_str().unwrap();
        let shared = tiling["shared_storage"].as_bool().unwrap_or(false);
        let mut written = vec![0u32; whole.u_len];
        let mut shared_du: Option<Vec<f64>> = None;
        let mut shared_cells: Vec<(String, Vec<i64>)> = Vec::new();
        let mut shared_layout: Option<TileLayout> = None;
        for t in tiling["tiles"].as_array().unwrap() {
            let tile = op
                .tile(&dec, &tile_box(t))
                .map_err(|e| format!("{tid}: tile {t}: {e}"))?;
            let lay = tile.layout().clone();
            let (u, aux) = fill_tile(&lay, &whole, &dec, &gu, &gaux);
            let (u0, aux0) = (u.clone(), aux.clone());
            let mut du = match shared_du.take() {
                Some(d) if shared => d,
                _ => vec![f64::NAN; lay.u_len],
            };
            let mut ws = tile.new_workspace();
            tile.eval_into(&u, &aux, &p, 0.0, &fs, &mut du, &mut ws)
                .map_err(|e| format!("{tid}: eval {t}: {e}"))?;
            if u.iter().zip(&u0).any(|(a, b)| a.to_bits() != b.to_bits())
                || aux
                    .iter()
                    .zip(&aux0)
                    .any(|(a, b)| a.to_bits() != b.to_bits())
            {
                return Err(format!("{tid}: the call changed its inputs"));
            }
            let cells = owned_cells(&lay);
            for (name, gi) in &cells {
                let ts = slot_of(&lay, name, gi);
                let gs = slot_of(&whole, name, gi);
                if du[ts].to_bits() != g[gs].to_bits() {
                    return Err(format!(
                        "{tid}: tile {t}: {name}{gi:?} = {} but the whole domain gives {}",
                        du[ts], g[gs]
                    ));
                }
                written[gs] += 1;
            }
            if shared {
                shared_cells.extend(cells);
                shared_layout = Some(lay);
                shared_du = Some(du);
            } else {
                let owned: std::collections::HashSet<usize> =
                    cells.iter().map(|(n, gi)| slot_of(&lay, n, gi)).collect();
                for (k, x) in du.iter().enumerate() {
                    if !owned.contains(&k) && !x.is_nan() {
                        return Err(format!(
                            "{tid}: tile {t} wrote du[{k}] = {x} outside its owned rows"
                        ));
                    }
                }
            }
        }
        if let (Some(du), Some(lay)) = (shared_du, shared_layout) {
            let owned: std::collections::HashSet<usize> = shared_cells
                .iter()
                .map(|(n, gi)| slot_of(&lay, n, gi))
                .collect();
            for (k, x) in du.iter().enumerate() {
                if !owned.contains(&k) && !x.is_nan() {
                    return Err(format!(
                        "{tid}: the shared du_S has du[{k}] = {x} outside every owned row"
                    ));
                }
            }
        }
        if let Some(k) = written.iter().position(|&n| n != 1) {
            return Err(format!(
                "{tid}: element {k} of G was written {} times",
                written[k]
            ));
        }
    }
    Ok(())
}

fn tile_one(c: &Value, expect_ok: bool) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let dec = decomposition(c);
    let res = op.tile(&dec, &tile_box(&c["tile"]));
    match (res, expect_ok) {
        (Ok(tile), true) => {
            let g = reference(&op);
            let (gu, gaux) = global_state(&op);
            let whole = op.layout().clone();
            let lay = tile.layout().clone();
            let (u, aux) = fill_tile(&lay, &whole, &dec, &gu, &gaux);
            let mut du = vec![f64::NAN; lay.u_len];
            let mut ws = tile.new_workspace();
            let p = op.parameter_vector(&Default::default()).expect("defaults");
            let fs = op.default_forcing();
            tile.eval_into(&u, &aux, &p, 0.0, &fs, &mut du, &mut ws)
                .map_err(|e| format!("eval: {e}"))?;
            for (name, gi) in owned_cells(&lay) {
                let (ts, gs) = (slot_of(&lay, &name, &gi), slot_of(&whole, &name, &gi));
                if du[ts].to_bits() != g[gs].to_bits() {
                    return Err(format!("{name}{gi:?} = {} but G = {}", du[ts], g[gs]));
                }
            }
            Ok(())
        }
        (Err(e), true) => Err(format!("tile: {e}")),
        (Ok(_), false) => Err("tile succeeded; an error was expected".to_string()),
        (Err(e), false) => check_error(&e, &c["expect_error"]),
    }
}

fn halo_case(c: &Value, expect_ok: bool) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    match (op.halo(&decomposition(c)), expect_ok) {
        (Ok(h), true) => {
            let got: BTreeSet<_> = h
                .reach
                .iter()
                .map(|((v, s), &(lo, hi))| (v.clone(), s.clone(), lo, hi))
                .collect();
            let want = halo_rows(&c["halo"]);
            if got == want {
                Ok(())
            } else {
                Err(format!("halo: got {got:?}, want {want:?}"))
            }
        }
        (Err(e), true) => Err(format!("halo: {e}")),
        (Ok(h), false) => Err(format!("halo succeeded ({h:?}); an error was expected")),
        (Err(e), false) => check_error(&e, &c["expect_error"]),
    }
}

/// The multi-index of element `k` (0-based, column-major) of the box `b`.
fn multi_index(mut k: usize, b: &[(i64, i64)]) -> Vec<i64> {
    b.iter()
        .map(|&(lo, hi)| {
            let n = (hi - lo + 1) as usize;
            let x = lo + (k % n) as i64;
            k /= n;
            x
        })
        .collect()
}

/// Whole-domain inputs a test can change one element of.
#[derive(Clone)]
struct Inputs {
    u: Vec<f64>,
    aux: Vec<f64>,
    fs: ForcingSet,
}

impl Inputs {
    /// The global state of trial `seed` (0: the manifest's).
    fn new(op: &RhsProgram, seed: u32) -> Inputs {
        let (mut u, mut aux) = global_state(op);
        let lay = op.layout();
        for (blocks, x) in [(&lay.u, &mut u), (&lay.aux, &mut aux)] {
            for v in blocks {
                for k in 0..v.len() {
                    x[v.base + k] = state_value(&v.name, k as u32 + 1 + 1000 * seed);
                }
            }
        }
        Inputs {
            u,
            aux,
            fs: op.default_forcing(),
        }
    }

    /// Set the elements `at` of `name` to what `f` makes of their values.
    fn change(&mut self, op: &RhsProgram, name: &str, at: &[usize], f: impl Fn(f64) -> f64) {
        let lay = op.layout();
        for (blocks, x) in [(&lay.u, &mut self.u), (&lay.aux, &mut self.aux)] {
            if let Some(v) = blocks.iter().find(|v| v.name == name) {
                at.iter().for_each(|k| x[v.base + k] = f(x[v.base + k]));
                return;
            }
        }
        let slot = self.fs.slots().iter().position(|s| s.name == name);
        let slot = slot.unwrap_or_else(|| panic!("no input `{name}`"));
        let mut buf = self.fs.buffer(slot).to_vec();
        at.iter().for_each(|&k| buf[k] = f(buf[k]));
        self.fs = self.fs.replace(slot, buf.into()).unwrap();
    }

    fn eval(&self, op: &RhsProgram) -> Vec<f64> {
        let p = op.parameter_vector(&Default::default()).expect("defaults");
        let mut du = vec![f64::NAN; op.layout().u_len];
        let mut ws = op.new_workspace();
        op.eval_into(&self.u, &self.aux, &p, 0.0, &self.fs, &mut du, &mut ws)
            .expect("whole-domain evaluation");
        du
    }
}

/// The report's elements at one cell, listed out, with whether each
/// variable's are exact.
fn listed(
    r: &ElementReads,
    op: &RhsProgram,
    sets: &[String],
    cell: &[i32],
) -> BTreeMap<String, (Vec<usize>, bool)> {
    r.at_cells(sets, cell)
        .into_iter()
        .map(|(name, e)| {
            let n = input_len(op, &name);
            let at = e.at.unwrap_or_else(|| (0..n).collect());
            assert!(at.windows(2).all(|w| w[0] < w[1]) && at.iter().all(|&k| k < n));
            (name, (at, e.exact))
        })
        .collect()
}

fn input_len(op: &RhsProgram, name: &str) -> usize {
    op.layout().block(name).map_or_else(
        || {
            let s = op.forcing_slots().iter().find(|s| s.name == name);
            s.unwrap_or_else(|| panic!("no input `{name}`")).len()
        },
        TileBlock::len,
    )
}

/// Every element of every output of `op`: with every state element and every
/// array parameter element the report does not list set to NaN, the output
/// keeps its bits. Returns how many outputs were checked.
fn unread_elements_do_not_matter(op: &RhsProgram) -> Result<usize, String> {
    let report = op
        .element_reads()
        .map_err(|e| format!("element_reads: {e}"))?;
    let lay = op.layout().clone();
    let base = Inputs::new(op, 0);
    let want = base.eval(op);
    let mut inputs: Vec<String> = lay
        .u
        .iter()
        .chain(&lay.aux)
        .map(|b| b.name.clone())
        .collect();
    inputs.extend(
        op.forcing_slots()
            .iter()
            .filter(|s| !s.shape.is_empty())
            .map(|s| s.name.clone()),
    );
    let mut checked = 0;
    for v in &lay.u {
        let mut own = report.clone();
        own.reads.retain(|r| r.output == v.name);
        for k in 0..v.len() {
            let at = multi_index(k, &v.storage);
            let cell: Vec<i32> = at.iter().map(|&x| x as i32).collect();
            let sets = &v.sets[..];
            let cell = if sets.len() == cell.len() {
                &cell[..]
            } else {
                &[]
            };
            let sets = if cell.is_empty() { &[] } else { sets };
            let read = listed(&own, op, sets, cell);
            let mut x = base.clone();
            for name in &inputs {
                let have = read.get(name).map_or(&[][..], |(at, _)| at);
                let rest: Vec<usize> = (0..input_len(op, name))
                    .filter(|k| have.binary_search(k).is_err())
                    .collect();
                x.change(op, name, &rest, |_| f64::NAN);
            }
            let got = x.eval(op)[v.base + k];
            if got.to_bits() != want[v.base + k].to_bits() {
                return Err(format!(
                    "{}{at:?} reads an element the report does not list: {got} for {}; it lists \
                     {read:?}",
                    v.name,
                    want[v.base + k]
                ));
            }
            checked += 1;
        }
    }
    Ok(checked)
}

/// How far `r` reaches along each decomposed or face set, as `halo` reports
/// it: the offsets of the elements read from the output's own index.
fn reach(
    r: &ElementReads,
    op: &RhsProgram,
    dec: &Decomposition,
) -> BTreeMap<(String, String), (i64, i64)> {
    let lay = op.layout();
    let cell_of = |s: &str| -> Option<String> {
        let face = dec
            .faces
            .iter()
            .find(|(f, _)| f == s)
            .map(|(_, c)| c.as_str());
        let c = face.unwrap_or(s);
        dec.axes
            .iter()
            .any(|a| a.index_set == c)
            .then(|| c.to_string())
    };
    let mut out = BTreeMap::new();
    for e in r.reads.iter().filter(|e| e.kind == ReadKind::State) {
        let of = &lay.block(&e.output).unwrap().sets;
        for (d, s) in lay.block(&e.variable).unwrap().sets.iter().enumerate() {
            let Some(cell) = cell_of(s) else { continue };
            let slot = out
                .entry((e.variable.clone(), s.clone()))
                .or_insert((0i64, 0i64));
            let Some(o) = of.iter().position(|x| cell_of(x).as_ref() == Some(&cell)) else {
                continue;
            };
            let mut add = |x: i64, g: i64| {
                let mut k = g - x;
                if let Some(p) = period_of(dec, s) {
                    k = k.rem_euclid(p);
                    if k > p / 2 {
                        k -= p;
                    }
                }
                *slot = (slot.0.max(-k), slot.1.max(k));
            };
            match &e.axes()[d] {
                AxisRead::Runs { axis, runs } => {
                    assert_eq!(*axis, o, "{e:?}");
                    for r in runs {
                        for x in r.lo..=r.hi {
                            match r.at {
                                ReadAt::Offset(k) => add(x, x + k),
                                ReadAt::Element(g) => add(x, g),
                            }
                        }
                    }
                }
                AxisRead::Fixed(s) => {
                    for x in e.cells[o].iter().flat_map(|r| r.0..=r.1) {
                        s.iter().flat_map(|r| r.0..=r.1).for_each(|g| add(x, g));
                    }
                }
                AxisRead::Every => panic!("`halo` bounded {e:?}"),
            }
        }
    }
    out
}

/// The report beside `halo` (where it does not refuse) and against the NaN
/// check, for the program of any case.
fn reads_of_any_case(c: &Value) -> Result<(usize, bool), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let checked = unread_elements_do_not_matter(&op)?;
    let mut compared = false;
    if c["decomposition"].is_object()
        && let dec = decomposition(c)
        && let Ok(h) = op.halo(&dec)
    {
        let got = reach(&op.element_reads().unwrap(), &op, &dec);
        if got != h.reach {
            return Err(format!(
                "halo is {:?}, the element reads reach {got:?}: {:#?}",
                h.reach,
                op.element_reads().unwrap().reads
            ));
        }
        compared = true;
    }
    Ok((checked, compared))
}

fn element_reads_case(c: &Value) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let report = op
        .element_reads()
        .map_err(|e| format!("element_reads: {e}"))?;
    let sets = names(&c["sets"]);
    let output = c["output"].as_str().unwrap();
    let mut report = report;
    report.reads.retain(|r| r.output == output);
    let v = op.layout().block(output).unwrap();
    let exact = c["exact"].as_bool().unwrap();
    let mut all_exact = true;
    for want in c["cells"].as_array().unwrap() {
        let cell: Vec<i32> = want["cell"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap() as i32)
            .collect();
        let got = listed(&report, &op, &sets, &cell);
        let shape = |name: &str| -> Vec<(i64, i64)> {
            match op.layout().block(name) {
                Some(b) => b.storage.clone(),
                None => {
                    let s = op.forcing_slots().iter().find(|s| s.name == name).unwrap();
                    s.shape.iter().map(|&n| (1, n as i64)).collect()
                }
            }
        };
        let expected: BTreeMap<String, Vec<Vec<i64>>> = want["reads"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, at)| {
                let mut at: Vec<Vec<i64>> = match at.as_array() {
                    None => (0..input_len(&op, name))
                        .map(|k| multi_index(k, &shape(name)))
                        .collect(),
                    Some(a) => a
                        .iter()
                        .map(|g| {
                            g.as_array()
                                .unwrap()
                                .iter()
                                .map(|x| x.as_i64().unwrap())
                                .collect()
                        })
                        .collect(),
                };
                at.sort();
                (name.clone(), at)
            })
            .filter(|(_, at)| !at.is_empty())
            .collect();
        let indices: BTreeMap<String, Vec<Vec<i64>>> = got
            .iter()
            .map(|(name, (at, _))| {
                let mut at: Vec<_> = at.iter().map(|&k| multi_index(k, &shape(name))).collect();
                at.sort();
                (name.clone(), at)
            })
            .collect();
        if indices != expected {
            return Err(format!(
                "cell {cell:?}: reads {indices:?}, expected {expected:?}"
            ));
        }
        // Where the elements are exactly those read, each one matters: a
        // change of it changes the output in one of a few trial states.
        let at: Vec<i64> = cell.iter().map(|&x| i64::from(x)).collect();
        let slot = v.slot(&at).unwrap();
        for (name, (at, is_exact)) in &got {
            all_exact &= is_exact;
            if !is_exact {
                continue;
            }
            for &k in at {
                let changes = (0..6).any(|seed| {
                    let x = Inputs::new(&op, seed);
                    let mut y = x.clone();
                    y.change(&op, name, &[k], |z| z + 0.3125);
                    x.eval(&op)[slot].to_bits() != y.eval(&op)[slot].to_bits()
                });
                if !changes {
                    return Err(format!(
                        "cell {cell:?}: element {k} of `{name}` is reported as exactly read and \
                         does not change the output"
                    ));
                }
            }
        }
    }
    if all_exact != exact {
        return Err(format!(
            "exact is {all_exact}, expected {exact}: {:#?}",
            report.reads
        ));
    }
    Ok(())
}

/// The subscript evaluations of the report follow the lengths of the axes,
/// whatever the number of cells: each grid takes `work` times the first's.
fn element_reads_cost(c: &Value) -> Result<(), String> {
    let mut counts = Vec::new();
    for g in c["grids"].as_array().unwrap() {
        let mut c = c.clone();
        c["metaparameters"] = serde_json::json!({"NX": g["NX"], "NY": g["NY"]});
        let op = program(&c).map_err(|e| format!("build: {e}"))?;
        let report = op
            .element_reads()
            .map_err(|e| format!("element_reads: {e}"))?;
        counts.push((report.evaluations(), g["work"].as_u64().unwrap()));
    }
    let first = counts[0].0;
    if first == 0 || counts.iter().any(|&(n, work)| n != first * work) {
        return Err(format!(
            "(subscript evaluations, expected multiple): {counts:?}"
        ));
    }
    Ok(())
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

fn selection_sum(c: &Value) -> Result<(), String> {
    let mut whole_case = c.clone();
    whole_case["selection"] = serde_json::json!({"writes": "all", "terms": "all"});
    let full = program(&whole_case).map_err(|e| format!("build: {e}"))?;
    let f = reference(&full);
    let flay = full.layout().clone();
    let mut sum = vec![0.0f64; f.len()];
    let mut abs = vec![0.0f64; f.len()];
    for opv in c["operators"].as_array().unwrap() {
        let mut oc = c.clone();
        oc["selection"] = serde_json::json!({"writes": opv["writes"], "terms": opv["terms"]});
        let op = program(&oc).map_err(|e| format!("select {}: {e}", opv["name"]))?;
        if op.aux() != names(&opv["aux"]).as_slice() {
            return Err(format!(
                "{}: aux {:?}, want {}",
                opv["name"],
                op.aux(),
                opv["aux"]
            ));
        }
        let gk = reference(&op);
        for v in &op.layout().u {
            let fv = flay.block(&v.name).unwrap();
            for k in 0..v.len() {
                sum[fv.base + k] += gk[v.base + k];
                abs[fv.base + k] += gk[v.base + k].abs();
            }
        }
    }
    let rel = c["tolerance"]["rel"].as_f64().unwrap();
    for k in 0..f.len() {
        if (sum[k] - f[k]).abs() > rel * abs[k] {
            return Err(format!(
                "element {k}: sum of operators {} vs F {}",
                sum[k], f[k]
            ));
        }
    }
    Ok(())
}

fn selection_case(c: &Value, expect_ok: bool) -> Result<(), String> {
    match (program(c), expect_ok) {
        (Ok(op), true) => {
            if op.aux() != names(&c["aux"]).as_slice() {
                return Err(format!("aux {:?}, want {}", op.aux(), c["aux"]));
            }
            let g = reference(&op);
            for name in names(&c["zero_rows"]) {
                let v = op
                    .layout()
                    .block(&name)
                    .ok_or(format!("{name} is not written"))?;
                if g[v.base..v.base + v.len()].iter().any(|&x| x != 0.0) {
                    return Err(format!("{name} is not zero"));
                }
            }
            Ok(())
        }
        (Err(e), true) => Err(format!("select: {e}")),
        (Ok(_), false) => Err("select succeeded; an error was expected".to_string()),
        (Err(e), false) => check_error(&e, &c["expect_error"]),
    }
}

fn lane_kind(c: &Value) -> LaneKind {
    let sets = names(&c["lane_sets"]);
    match c["lane_kind"].as_str().unwrap() {
        "cells" => LaneKind::Cells { sets },
        _ => LaneKind::Columns { sets },
    }
}

/// The global multi-index of element `k` (column-major over the block's
/// non-lane sets) of `name` in a lane at `cell`.
fn lane_global(
    whole: &TileLayout,
    name: &str,
    lane_sets: &[String],
    cell: &[i64],
    k: usize,
) -> Vec<i64> {
    let w = whole.block(name).unwrap();
    let mut rem = k;
    let mut g = Vec::with_capacity(w.storage.len());
    for (d, &(lo, hi)) in w.storage.iter().enumerate() {
        let set = w.sets.get(d).map(String::as_str).unwrap_or("");
        if let Some(pos) = lane_sets.iter().position(|s| s == set) {
            g.push(cell[pos]);
        } else {
            let ext = (hi - lo + 1) as usize;
            g.push(lo + (rem % ext) as i64);
            rem /= ext;
        }
    }
    g
}

fn lanes_case(c: &Value) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let cap = c["capacity"].as_u64().unwrap() as usize;
    let lane_sets = names(&c["lane_sets"]);
    let lanes = op
        .lanes(lane_kind(c), cap)
        .map_err(|e| format!("lanes: {e}"))?;
    let g = reference(&op);
    let (gu, gaux) = global_state(&op);
    let p = op.parameter_vector(&Default::default()).expect("defaults");
    let fs = op.default_forcing();
    let whole = op.layout().clone();
    let d = lane_sets.len();
    let lay = lanes.layout().clone();
    if lay.sets != lane_sets || lay.capacity != cap {
        return Err(format!(
            "lane layout sets {:?} / capacity {}",
            lay.sets, lay.capacity
        ));
    }
    let cell_of = |cells: &[i32], l: usize| -> Vec<i64> {
        (0..d).map(|a| i64::from(cells[l * d + a])).collect()
    };
    let n_elems = |b: &earthsci_ast::LaneBlock| b.extents.iter().product::<usize>();
    let gather = |cells: &[i32], n: usize| {
        let mut u = vec![f64::NAN; lay.u_len];
        let mut aux = vec![f64::NAN; lay.aux_len];
        for (blocks, dst) in [(&lay.u, &mut u), (&lay.aux, &mut aux)] {
            for b in blocks {
                let w = whole.block(&b.name).unwrap();
                let src: &[f64] = if whole.u.iter().any(|x| x.name == b.name) {
                    &gu
                } else {
                    &gaux
                };
                for l in 0..n {
                    let cell = cell_of(cells, l);
                    for e in 0..n_elems(b) {
                        let gi = lane_global(&whole, &b.name, &lane_sets, &cell, e);
                        dst[(b.offset + e) * cap + l] = src[w.slot(&gi).unwrap()];
                    }
                }
            }
        }
        (u, aux)
    };
    // Lane `l`'s reference: `G`, or the whole-domain program at its time.
    let matches_at = |cells: &[i32], n: usize, du: &[f64], gs: &[&[f64]]| -> Result<(), String> {
        for b in &lay.u {
            let w = whole.block(&b.name).unwrap();
            for l in 0..n {
                let cell = cell_of(cells, l);
                for e in 0..n_elems(b) {
                    let gi = lane_global(&whole, &b.name, &lane_sets, &cell, e);
                    let (got, want) = (du[(b.offset + e) * cap + l], gs[l][w.slot(&gi).unwrap()]);
                    if got.to_bits() != want.to_bits() {
                        return Err(format!(
                            "lane {} {}{gi:?}: {got} vs G {want}",
                            l + 1,
                            b.name
                        ));
                    }
                }
            }
        }
        Ok(())
    };
    let matches = |cells: &[i32], n: usize, du: &[f64]| matches_at(cells, n, du, &vec![&g[..]; n]);
    for bt in c["batches"].as_array().unwrap() {
        let bid = bt["id"].as_str().unwrap();
        let n = bt["n"].as_u64().unwrap() as usize;
        let cells: Vec<i32> = bt["cells"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|t| {
                t.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_i64().unwrap() as i32)
                    .collect::<Vec<_>>()
            })
            .collect();
        let (u, aux) = gather(&cells, n);
        let mut du = vec![f64::NAN; lay.u_len];
        let mut ws = lanes.new_workspace();
        if let Some(times) = bt["times"].as_array() {
            let ts: Vec<f64> = times.iter().map(|x| x.as_f64().unwrap()).collect();
            if let Some(names) = bt["expect_mixed_times"].as_array() {
                // Lanes at different times, refused naming each observed.
                let refused = |r: Result<(), earthsci_ast::RhsError>, how: &str| match r {
                    Err(e @ earthsci_ast::RhsError::MixedTimes { .. }) => {
                        let msg = e.to_string();
                        match names.iter().find(|x| !msg.contains(x.as_str().unwrap())) {
                            Some(x) => Err(format!("{bid}{how}: `{msg}` does not name {x}")),
                            None => Ok(()),
                        }
                    }
                    other => Err(format!(
                        "{bid}{how}: expected a mixed-times error, got {other:?}"
                    )),
                };
                refused(
                    lanes.eval_times_into(&u, &aux, &p, &ts, &fs, &cells, n, &mut du, &mut ws),
                    "",
                )?;
                let mut inputs = lanes.lane_inputs();
                lanes
                    .gather_lane_inputs(&mut inputs, &p, ts[0], &fs, &cells, n)
                    .map_err(|e| format!("{bid}: gather_lane_inputs: {e}"))?;
                refused(
                    lanes.eval_gathered_times_into(
                        &u, &aux, &inputs, &p, &ts, &cells, n, &mut du, &mut ws,
                    ),
                    " (pre-gathered)",
                )?;
                continue;
            }
            // A time per lane (U19): lane `l` against the whole-domain
            // program at `times[l]`, plain and pre-gathered.
            let refs: Vec<Vec<f64>> = ts[..n].iter().map(|&t| reference_at(&op, t)).collect();
            let gs: Vec<&[f64]> = refs.iter().map(Vec::as_slice).collect();
            lanes
                .eval_times_into(&u, &aux, &p, &ts, &fs, &cells, n, &mut du, &mut ws)
                .map_err(|e| format!("{bid}: eval at a time per lane: {e}"))?;
            matches_at(&cells, n, &du, &gs).map_err(|e| format!("{bid}: {e}"))?;
            let mut inputs = lanes.lane_inputs();
            lanes
                .gather_lane_inputs(&mut inputs, &p, ts[0], &fs, &cells, n)
                .map_err(|e| format!("{bid}: gather_lane_inputs: {e}"))?;
            let mut du2 = vec![f64::NAN; lay.u_len];
            lanes
                .eval_gathered_times_into(&u, &aux, &inputs, &p, &ts, &cells, n, &mut du2, &mut ws)
                .map_err(|e| format!("{bid}: pre-gathered eval at a time per lane: {e}"))?;
            matches_at(&cells, n, &du2, &gs).map_err(|e| format!("{bid} (pre-gathered): {e}"))?;
            continue;
        }
        lanes
            .eval_into(&u, &aux, &p, 0.0, &fs, &cells, n, &mut du, &mut ws)
            .map_err(|e| format!("{bid}: eval: {e}"))?;
        matches(&cells, n, &du).map_err(|e| format!("{bid}: {e}"))?;
        let mut inputs = lanes.lane_inputs();
        lanes
            .gather_lane_inputs(&mut inputs, &p, 0.0, &fs, &cells, n)
            .map_err(|e| format!("{bid}: gather_lane_inputs: {e}"))?;
        let mut du2 = vec![f64::NAN; lay.u_len];
        lanes
            .eval_gathered_into(&u, &aux, &inputs, &p, 0.0, &cells, n, &mut du2, &mut ws)
            .map_err(|e| format!("{bid}: pre-gathered eval: {e}"))?;
        matches(&cells, n, &du2).map_err(|e| format!("{bid} (pre-gathered): {e}"))?;
        if c["negative_control"]["batch"].as_str() == Some(bid) {
            let sw = c["negative_control"]["swap_lanes"].as_array().unwrap();
            let (a, b2) = (
                sw[0].as_u64().unwrap() as usize - 1,
                sw[1].as_u64().unwrap() as usize - 1,
            );
            let (mut su, mut saux) = (u.clone(), aux.clone());
            for (blocks, dst) in [(&lay.u, &mut su), (&lay.aux, &mut saux)] {
                for b in blocks {
                    for e in 0..n_elems(b) {
                        dst.swap((b.offset + e) * cap + a, (b.offset + e) * cap + b2);
                    }
                }
            }
            let mut du3 = vec![f64::NAN; lay.u_len];
            lanes
                .eval_into(&su, &saux, &p, 0.0, &fs, &cells, n, &mut du3, &mut ws)
                .map_err(|e| format!("{bid}: swapped eval: {e}"))?;
            if matches(&cells, n, &du3).is_ok() {
                return Err(format!(
                    "{bid}: swapping lanes {} and {} did not change the result",
                    a + 1,
                    b2 + 1
                ));
            }
        }
    }
    Ok(())
}

/// An operator with 0-d states: each share against the whole-domain program's
/// term of that cell, and the shares of every cell against its total.
fn lanes_shares(c: &Value, rel: f64) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let lane_sets = names(&c["lane_sets"]);
    let terms = c["shares"].as_object().unwrap();
    let whole = op.layout().clone();
    let (gu, gaux) = global_state(&op);
    let p = op.parameter_vector(&Default::default()).expect("defaults");
    let fs = op.default_forcing();
    for bt in c["batches"].as_array().unwrap() {
        let bid = bt["id"].as_str().unwrap();
        let cap = bt["capacity"].as_u64().unwrap() as usize;
        let n = bt["n"].as_u64().unwrap() as usize;
        let lanes = op
            .lanes_with_shares(lane_kind(c), cap)
            .map_err(|e| format!("{bid}: lanes_with_shares: {e}"))?;
        let lay = lanes.layout().clone();
        let given = bt["given"].as_object().unwrap();
        for b in lay.u.iter().chain(&lay.aux) {
            if b.share != terms.contains_key(&b.name) {
                return Err(format!("{}: share is {}", b.name, b.share));
            }
        }
        for name in terms.keys().chain(given.keys()) {
            let b = lay.block(name).ok_or(format!("no block of {name}"))?;
            if !b.sets.is_empty() {
                return Err(format!("{name}: its block is over {:?}", b.sets));
            }
        }
        for name in names(&c["left_out"]) {
            if lay.block(&name).is_some() {
                return Err(format!("{name} has a block"));
            }
        }
        let cells: Vec<Vec<i64>> = (bt["cells"].as_array().unwrap().iter())
            .map(|t| serde_json::from_value(t.clone()).unwrap())
            .collect();
        let flat: Vec<i32> = cells.iter().flatten().map(|&x| x as i32).collect();
        let times: Vec<f64> = match bt.get("times") {
            Some(t) => serde_json::from_value(t.clone()).unwrap(),
            None => vec![0.0; cap],
        };
        let value = |name: &str, l: usize| given.get(name).map(|v| v[l].as_f64().unwrap());
        // Each lane's state is that of its cell in a whole domain holding the
        // lane's values of the given states. What no rule reads, and every
        // lane past `n`, is NaN.
        let gather = |blocks: &[earthsci_ast::LaneBlock], len: usize, of: &[f64]| {
            let mut x = vec![f64::NAN; len];
            for b in blocks
                .iter()
                .filter(|b| !b.share || given.contains_key(&b.name))
            {
                for l in 0..n {
                    for e in 0..b.extents.iter().product::<usize>() {
                        x[(b.offset + e) * cap + l] = value(&b.name, l).unwrap_or_else(|| {
                            let at = lane_global(&whole, &b.name, &lane_sets, &cells[l], e);
                            of[whole.block(&b.name).unwrap().slot(&at).unwrap()]
                        });
                    }
                }
            }
            x
        };
        let u = gather(&lay.u, lay.u_len, &gu);
        let aux = gather(&lay.aux, lay.aux_len, &gaux);
        let wholes: Vec<Vec<f64>> = (0..n)
            .map(|l| {
                let (mut u, mut aux) = (gu.clone(), gaux.clone());
                for name in given.keys() {
                    let of = if whole.u.iter().any(|b| b.name == *name) {
                        &mut u
                    } else {
                        &mut aux
                    };
                    of[whole.block(name).unwrap().base] = value(name, l).unwrap();
                }
                let mut du = vec![f64::NAN; whole.u_len];
                op.eval_into(
                    &u,
                    &aux,
                    &p,
                    times[l],
                    &fs,
                    &mut du,
                    &mut op.new_workspace(),
                )
                .expect("whole-domain evaluation");
                du
            })
            .collect();
        let check = |du: &[f64], how: &str| -> Result<(), String> {
            for b in &lay.u {
                let of = terms.get(&b.name).map_or(&*b.name, |t| t.as_str().unwrap());
                for l in 0..n {
                    for e in 0..b.extents.iter().product::<usize>() {
                        let at = lane_global(&whole, of, &lane_sets, &cells[l], e);
                        let want = wholes[l][whole.block(of).unwrap().slot(&at).unwrap()];
                        let got = du[(b.offset + e) * cap + l];
                        if got.to_bits() != want.to_bits() {
                            return Err(format!(
                                "{bid}{how}: lane {} of {}: {got}, not {want}",
                                l + 1,
                                b.name
                            ));
                        }
                    }
                }
                if b.share && bt["every_cell"] == true {
                    let shares = &du[b.offset * cap..][..n];
                    let total = wholes[0][whole.block(&b.name).unwrap().base];
                    let size: f64 = shares.iter().map(|x| x.abs()).sum();
                    if (shares.iter().sum::<f64>() - total).abs() > rel * size {
                        return Err(format!("{bid}{how}: the shares of {} miss {total}", b.name));
                    }
                }
            }
            Ok(())
        };
        let mut ws = lanes.new_workspace();
        let mut du = vec![f64::NAN; lay.u_len];
        lanes
            .eval_times_into(&u, &aux, &p, &times, &fs, &flat, n, &mut du, &mut ws)
            .map_err(|e| format!("{bid}: {e}"))?;
        check(&du, "")?;
        let mut inputs = lanes.lane_inputs();
        lanes
            .gather_lane_inputs(&mut inputs, &p, times[0], &fs, &flat, n)
            .map_err(|e| format!("{bid}: gather_lane_inputs: {e}"))?;
        du.fill(f64::NAN);
        lanes
            .eval_gathered_times_into(&u, &aux, &inputs, &p, &times, &flat, n, &mut du, &mut ws)
            .map_err(|e| format!("{bid} (pre-gathered): {e}"))?;
        check(&du, " (pre-gathered)")?;
    }
    Ok(())
}

/// A state, what the cells add to each of its elements, and the sum of the sizes
/// added.
type Added = (String, Vec<f64>, Vec<f64>);

/// Array states held as contributions: their blocks, and every cell's
/// contributions added against the whole-domain program, at a state that is not
/// zero anywhere and at states that are zero but at one cell.
fn lanes_array_shares(c: &Value, rel: f64) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let lane_sets = names(&c["lane_sets"]);
    let want = c["shares"].as_object().unwrap();
    let whole = op.layout().clone();
    let (gu, gaux) = global_state(&op);
    let p = op.parameter_vector(&Default::default()).expect("defaults");
    let fs = op.default_forcing();
    let cells: Vec<Vec<i64>> = serde_json::from_value(c["cells"].clone()).unwrap();
    let evaluate = |u: &[f64]| {
        let mut du = vec![f64::NAN; whole.u_len];
        op.eval_into(u, &gaux, &p, 0.0, &fs, &mut du, &mut op.new_workspace())
            .expect("whole-domain evaluation");
        du
    };
    let g = evaluate(&gu);
    // The state with one variable zero but at one cell.
    let var = whole
        .block(c["one_cell"]["variable"].as_str().unwrap())
        .unwrap();
    let at_one_cell: Vec<(Vec<f64>, Vec<f64>)> = (c["one_cell"]["cells"].as_array().unwrap())
        .iter()
        .map(|cell| {
            let cell: Vec<i64> = serde_json::from_value(cell.clone()).unwrap();
            let mut u = gu.clone();
            u[var.base..][..var.len()].fill(0.0);
            let per_lane = var.len() / cells.len();
            for e in 0..per_lane {
                let at = lane_global(&whole, &var.name, &lane_sets, &cell, e);
                let slot = var.slot(&at).unwrap();
                u[slot] = gu[slot];
            }
            let du = evaluate(&u);
            (u, du)
        })
        .collect();
    let mut bits: Option<Vec<u64>> = None;
    for cap in c["capacities"].as_array().unwrap() {
        let cap = cap.as_u64().unwrap() as usize;
        let lanes = op
            .lanes_with_shares(lane_kind(c), cap)
            .map_err(|e| format!("lanes_with_shares: {e}"))?;
        let lay = lanes.layout().clone();
        for (name, blocks) in want {
            let got: Vec<Value> = (lay.blocks(name))
                .map(|b| {
                    let positions: Vec<Value> = (b.positions.iter())
                        .map(|at| match *at {
                            SharePosition::Fixed(k) => {
                                serde_json::json!({"kind": "fixed", "offset": k})
                            }
                            SharePosition::Cell { set, offset } => serde_json::json!(
                                {"kind": "cell", "lane_set": lane_sets[set], "offset": offset}
                            ),
                            SharePosition::Free { offset } => {
                                serde_json::json!({"kind": "free", "offset": offset})
                            }
                        })
                        .collect();
                    serde_json::json!({"positions": positions, "extents": b.extents})
                })
                .collect();
            if Value::Array(got.clone()) != *blocks {
                return Err(format!("{name}: its blocks are {got:?}, not {blocks}"));
            }
        }
        for b in lay.u.iter().chain(&lay.aux) {
            if b.share != want.contains_key(&b.name) || (!b.share && !b.positions.is_empty()) {
                return Err(format!("{}: share is {}", b.name, b.share));
            }
        }
        for name in names(&c["own_cell"]) {
            let b = lay.block(&name).ok_or(format!("no block of {name}"))?;
            if b.share || !b.sets.is_empty() {
                return Err(format!("{name}: not the value at the lane's own cell"));
            }
        }
        // What every cell contributes to each state, and the sum of its sizes.
        let mut ws = lanes.new_workspace();
        let mut add = |u: &[f64]| -> Result<Vec<Added>, String> {
            let zero = |name: &String| vec![0.0; whole.block(name).unwrap().len()];
            let mut out: Vec<_> = (want.keys())
                .map(|name| (name.clone(), zero(name), zero(name)))
                .collect();
            for call in cells.chunks(cap) {
                let n = call.len();
                let mut flat: Vec<i32> = call.iter().flatten().map(|&x| x as i32).collect();
                flat.resize(cap * lane_sets.len(), 1);
                let gather = |blocks: &[earthsci_ast::LaneBlock], len: usize, of: &[f64]| {
                    let mut x = vec![f64::NAN; len];
                    for b in blocks.iter().filter(|b| !b.share) {
                        for l in 0..n {
                            for e in 0..b.extents.iter().product::<usize>() {
                                let at = lane_global(&whole, &b.name, &lane_sets, &call[l], e);
                                x[(b.offset + e) * cap + l] =
                                    of[whole.block(&b.name).unwrap().slot(&at).unwrap()];
                            }
                        }
                    }
                    x
                };
                let u = gather(&lay.u, lay.u_len, u);
                let aux = gather(&lay.aux, lay.aux_len, &gaux);
                let mut du = vec![f64::NAN; lay.u_len];
                lanes
                    .eval_into(&u, &aux, &p, 0.0, &fs, &flat, n, &mut du, &mut ws)
                    .map_err(|e| e.to_string())?;
                let sizes: Vec<f64> = du.iter().map(|x| x.abs()).collect();
                for (name, sum, size) in &mut out {
                    // By hand, from the element of each slot.
                    let mut by_hand = sum.clone();
                    let elements: Vec<Vec<usize>> = (lay.blocks(name))
                        .map(|b| {
                            let m = b.extents.iter().product::<usize>();
                            let mut at = vec![usize::MAX; m * cap];
                            lanes.share_elements(b, &flat, n, &mut at).unwrap();
                            at
                        })
                        .collect();
                    for l in 0..n {
                        for (b, at) in lay.blocks(name).zip(&elements) {
                            for e in 0..b.extents.iter().product::<usize>() {
                                by_hand[at[e * cap + l]] += du[(b.offset + e) * cap + l];
                            }
                        }
                    }
                    lanes
                        .add_shares(name, &du, &flat, n, sum)
                        .map_err(|e| e.to_string())?;
                    lanes.add_shares(name, &sizes, &flat, n, size).unwrap();
                    if (by_hand.iter().zip(sum.iter())).any(|(a, b)| a.to_bits() != b.to_bits()) {
                        return Err(format!("{name}: share_elements and add_shares disagree"));
                    }
                }
            }
            Ok(out)
        };
        let close = |out: &[Added], g: &[f64], how: &str| {
            for (name, sum, size) in out {
                let of = &g[whole.block(name).unwrap().base..][..sum.len()];
                for (e, ((&got, &want), &size)) in sum.iter().zip(of).zip(size).enumerate() {
                    if !want.is_finite() || (got - want).abs() > rel * size {
                        return Err(format!(
                            "capacity {cap}{how}: element {e} of {name}: {got}, not {want}"
                        ));
                    }
                }
            }
            Ok(())
        };
        let out = add(&gu)?;
        close(&out, &g, "")?;
        for (u, g) in &at_one_cell {
            let out = add(u)?;
            close(&out, g, " (one cell)")?;
            for (name, sum, _) in &out {
                if sum.iter().all(|&x| x == 0.0) {
                    return Err(format!("{name}: one cell contributes nothing"));
                }
            }
        }
        // The same cells in the same order: the same bits at every capacity.
        let now: Vec<u64> = (out.iter())
            .flat_map(|(_, sum, _)| sum.iter().map(|x| x.to_bits()))
            .collect();
        if *bits.get_or_insert_with(|| now.clone()) != now {
            return Err(format!("capacity {cap}: other bits"));
        }
    }
    Ok(())
}

fn lanes_shares_error(c: &Value) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    let cap = c["capacity"].as_u64().unwrap() as usize;
    match op.lanes_with_shares(lane_kind(c), cap) {
        Ok(_) => return Err("lanes_with_shares succeeded; an error was expected".to_string()),
        Err(e) => check_error(&e, &c["expect_error"])?,
    }
    // Without shares, no lanes hold a 0-d state that a rule writes or reads.
    match op.lanes(lane_kind(c), cap) {
        Ok(_) => Err("lanes succeeded; an error was expected".to_string()),
        Err(e) if code_of(&e) == "range_box_invalid" => Ok(()),
        Err(e) => Err(format!("lanes: {e}")),
    }
}

#[test]
fn shares_of_a_total() {
    let m = &manifest()["share_cases"];
    let rel = m["sum_tolerance"]["rel"].as_f64().unwrap();
    let failures: Vec<String> = (m["cases"].as_array().unwrap().iter())
        .filter_map(|c| {
            let res = match c["kind"].as_str().unwrap() {
                "lanes_shares" => lanes_shares(c, rel),
                "lanes_shares_error" => lanes_shares_error(c),
                "lanes_array_shares" => lanes_array_shares(c, rel),
                other => Err(format!("unknown case kind `{other}`")),
            };
            res.err().map(|e| format!("{}: {e}", c["id"]))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn lanes_error(c: &Value) -> Result<(), String> {
    let op = program(c).map_err(|e| format!("build: {e}"))?;
    match op.lanes(lane_kind(c), c["capacity"].as_u64().unwrap() as usize) {
        Ok(_) => Err("lanes succeeded; an error was expected".to_string()),
        Err(e) => check_error(&e, &c["expect_error"]),
    }
}

#[test]
fn makearray_elementwise_fixture_has_consistent_units() {
    use earthsci_ast::{StructuralErrorCode, load_path, validate};

    let path = common::repo_fixture(
        "conformance/range_restricted_rhs/fixtures/lanes_makearray_one_cell_elementwise.esm",
    );
    let file = load_path(&path).expect("elementwise makearray fixture loads");
    let result = validate(&file);
    let errors: Vec<_> = result
        .structural_errors
        .iter()
        .filter(|e| {
            matches!(
                e.code,
                StructuralErrorCode::UnitInconsistency | StructuralErrorCode::UnitParseError
            )
        })
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn range_restricted_rhs_manifest() {
    let m = manifest();
    assert_eq!(m["compiler"], "native");
    let only = std::env::var("RANGE_RHS_CASE").ok();
    let mut failures = Vec::new();
    for c in m["cases"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        if only.as_deref().is_some_and(|o| o != id) {
            continue;
        }
        let res = match c["kind"].as_str().unwrap() {
            "tile_partition" => tile_partition(c),
            "tile_ok" => tile_one(c, true),
            "tile_error" => tile_one(c, false),
            "halo_ok" => halo_case(c, true),
            "halo_error" => halo_case(c, false),
            "selection_sum" => selection_sum(c),
            "selection_ok" => selection_case(c, true),
            "selection_error" => selection_case(c, false),
            "lanes" => lanes_case(c),
            "lanes_error" => lanes_error(c),
            "element_reads" => element_reads_case(c),
            "element_reads_cost" => element_reads_cost(c),
            other => Err(format!("unknown case kind `{other}`")),
        };
        match res {
            Ok(()) => eprintln!("ok    {id}"),
            Err(e) => {
                eprintln!("FAIL  {id}: {e}");
                failures.push(format!("{id}: {e}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Every document of the suite, whatever its case is about: the element-read
/// report never refuses, an element it does not list never matters, and it
/// reaches as far as `halo` says wherever `halo` gives an answer.
#[test]
fn element_reads_of_every_case() {
    let m = manifest();
    let only = std::env::var("RANGE_RHS_CASE").ok();
    let (mut failures, mut outputs, mut halos) = (Vec::new(), 0, 0);
    let mut seen = BTreeSet::new();
    for c in m["cases"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        // A selection the program refuses has no program to report on.
        if only.as_deref().is_some_and(|o| o != id) || c["kind"] == "selection_error" {
            continue;
        }
        // One check per program and decomposition.
        let of = ["document", "metaparameters", "selection", "decomposition"];
        if !seen.insert(of.map(|k| c[k].to_string())) {
            continue;
        }
        match reads_of_any_case(c) {
            Ok((n, compared)) => {
                outputs += n;
                halos += usize::from(compared);
            }
            Err(e) => failures.push(format!("{id}: {e}")),
        }
    }
    eprintln!("{outputs} output elements checked, {halos} halo reports compared");
    assert!(
        failures.is_empty(),
        "{} case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
