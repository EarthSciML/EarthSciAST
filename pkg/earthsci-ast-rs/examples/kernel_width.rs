//! The cost of one evaluation of a document against the number of cells it
//! covers (its width), through the entry points a runtime calls: the
//! whole-domain program ([`RhsProgram::eval_into`]), the evaluation at a list
//! of cells ([`CellProgram::eval_cells_into`]) and the lane program
//! ([`LaneProgram::eval_into`]), each on the calling thread. For every entry
//! point and width it prints the time per call and per cell and the tape
//! census of a call ([`RhsProgram::tape_census`]): instructions by kind,
//! element operations, calls of `pow`, `exp` and `log`, and the bounds of the
//! work the selects discard. See `bench/kernel_width/README.md`.
//!
//! Usage:
//!
//! ```text
//! cargo run --release --example kernel_width -- --calibrate [out.json]
//! cargo run --release --example kernel_width -- <document.esm> <state.json> \
//!     [--widths 1,8,59,512] [--entries whole,cells,lanes] [--sets lev] \
//!     [--lane-kind columns|cells] [--min-time 1.0] [--same-cells] [--json out.json] \
//!     [--no-runtime-array-parameters] [--passes taken_branch=on]
//! cargo run --release --example kernel_width -- <document.esm> <state.json> \
//!     --selects [--widths 1,8,59] [--sets lev] [--json out.json]
//! ```
//!
//! `--selects` measures, in place of the timing, what the document's selects
//! compute and throw away at the state's values: it evaluates every cell of
//! the cell sets alone through a cell program built with the passes `fuse`,
//! `reroll` and `taken_branch` off, records what each select's condition held
//! ([`earthsci_ast::CellProgram::select_census`]), and adds the cells up in
//! batches of each width (consecutive cells, as the column lists them) and
//! over the whole domain. A lane's values depend only on its own cell, so a
//! batch's conditions are its cells'. For each width it reports the element
//! operations a batch computes, those it throws away, and how those split
//! between branches whose own condition rejects every element or whose
//! enclosing branch can be skipped, and discarded work that would still run.
//! This estimates whole-batch guards from the probe's branch regions. Actual
//! fusion and chunking can change which work is skipped. The report also
//! weights these counts by the cost of each kind of arithmetic in compiled
//! loops (`--calibrate`'s) and times a call of the requested build.
//! The work thrown away is also split by what each select's condition
//! depends on (constant, parameter or state: `SelectUse::depends`), and each
//! observed select lists its rule, its class and the time its branches throw
//! away per cell.
//!
//! The state file is JSON: `t`, and by name the program-layout state blocks
//! (`u`, each column-major over its shape), the read-only blocks (`aux`), the
//! scalar parameters (`parameters`) and the forcing slots' buffers
//! (`forcing`, including the runtime array parameters), and optionally the
//! cell sets (`cell_sets`) when `--sets` is not given. Omitted states use
//! initialized values and omitted parameters and forcing use defaults.
//! With `--runtime-array-parameters`, every captured forcing entry must
//! still have a slot in the selected program.
//! The program lists missing blocks. A width above the number of cells of the cell sets
//! lists the cells again from the first (the column repeated): a lane's
//! value depends only on its own cell, and a cell listed twice is evaluated
//! twice.
//!
//! The evaluations at cells move through the cells from call to call: call
//! `k` evaluates the `k`-th run of `width` cells in storage order (wrapping
//! around), as a runtime evaluates a document cell after cell. Inputs that
//! differ from cell to cell then reach the program as they do in a run, and
//! the cells' state is not the same few cache lines at every call.
//! `--same-cells` evaluates the first `width` cells at every call instead.

use earthsci_ast::simulate_array::ArrayCompiled;
use earthsci_ast::simulate_array::tape::{BranchUse, TapeCensus};
use earthsci_ast::{
    CompileError, Compiler, EsmProblem, ForcingSet, LaneKind, PassSwitches, ProblemInput,
    ProblemOptions, RhsProgram, RuntimeArrayParameters, SimulateError, TileBlock, esm_problem,
    flatten, rhs_program,
};
#[cfg(feature = "solve")]
use earthsci_ast::{Remake, initial_state_with_snapshot, remake};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

struct Args {
    doc: PathBuf,
    state: PathBuf,
    widths: Vec<usize>,
    entries: Vec<String>,
    sets: Option<Vec<String>>,
    lane_kind: String,
    min_time: f64,
    same_cells: bool,
    json: Option<PathBuf>,
    runtime_array_parameters: RuntimeArrayParameters,
    selects: bool,
    passes: PassSwitches,
    /// The cell program's capacity, when not the width: a call then
    /// evaluates `width` cells of a program built for `capacity`.
    capacity: Option<usize>,
}

fn parse_args() -> Result<Args, String> {
    let usage = "usage: kernel_width <document.esm> <state.json> [--widths 1,8,59,512] \
                 [--entries whole,cells,lanes] [--sets lev] [--lane-kind columns|cells] \
                 [--min-time 1.0] [--json out.json] [--no-runtime-array-parameters] \
                 [--selects] [--passes taken_branch=on] [--capacity 16] [--same-cells]";
    let mut pos = Vec::new();
    let mut a = Args {
        doc: PathBuf::new(),
        state: PathBuf::new(),
        widths: vec![1, 8, 59, 512],
        entries: vec!["whole".into(), "cells".into(), "lanes".into()],
        sets: None,
        lane_kind: "columns".into(),
        min_time: 1.0,
        same_cells: false,
        json: None,
        runtime_array_parameters: RuntimeArrayParameters::All,
        selects: false,
        passes: PassSwitches::DEFAULT,
        capacity: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("{arg} needs a value; {usage}"))
        };
        let list = |v: String| v.split(',').map(str::to_string).collect::<Vec<_>>();
        match arg.as_str() {
            "--widths" => {
                a.widths = list(value()?)
                    .iter()
                    .map(|w| w.parse().map_err(|e| format!("width {w}: {e}")))
                    .collect::<Result<_, _>>()?
            }
            "--entries" => a.entries = list(value()?),
            "--sets" => a.sets = Some(list(value()?)),
            "--lane-kind" => a.lane_kind = value()?,
            "--min-time" => a.min_time = value()?.parse().map_err(|e| format!("{e}"))?,
            "--same-cells" => a.same_cells = true,
            "--json" => a.json = Some(value()?.into()),
            "--no-runtime-array-parameters" => {
                a.runtime_array_parameters = RuntimeArrayParameters::None
            }
            // Only these array parameters are run-time inputs; the rest are
            // baked.
            "--runtime-array-parameters" => {
                a.runtime_array_parameters = RuntimeArrayParameters::named(list(value()?))
            }
            "--selects" => a.selects = true,
            "--capacity" => {
                a.capacity = Some(value()?.parse().map_err(|e| format!("capacity: {e}"))?)
            }
            "--passes" => {
                a.passes = PassSwitches::parse(&value()?).map_err(|e| e.to_string())?;
            }
            "-h" | "--help" => return Err(usage.into()),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}; {usage}")),
            _ => pos.push(arg),
        }
    }
    let [doc, state] = <[String; 2]>::try_from(pos).map_err(|_| usage.to_string())?;
    a.doc = doc.into();
    a.state = state.into();
    Ok(a)
}

/// The document's program, as a runtime builds it: `native`, its shaped
/// parameters as runtime slots, under the pass switches `passes`. A state the
/// document gives no starting value is started from zero, since the
/// benchmark sets the state itself.
fn build(
    path: &Path,
    runtime_array_parameters: &RuntimeArrayParameters,
    state: &Value,
    passes: PassSwitches,
) -> Result<(EsmProblem, RhsProgram), String> {
    let mut u0: HashMap<String, f64> = HashMap::new();
    let mut p = HashMap::new();
    let mut state_names = None;
    loop {
        let opts = ProblemOptions {
            compiler: Some(Compiler::Native),
            runtime_array_parameters: runtime_array_parameters.clone(),
            u0: u0.clone(),
            p: p.clone(),
            passes,
            ..Default::default()
        };
        match esm_problem(ProblemInput::Path(path), (0.0, 1.0), opts) {
            Ok(prob) => {
                let prog = rhs_program(&prob).map_err(|e| format!("rhs_program: {e}"))?;
                if matches!(runtime_array_parameters, RuntimeArrayParameters::Named(_))
                    && let Some(forcing) = state["forcing"].as_object()
                {
                    for name in forcing.keys() {
                        if !prog.forcing_slots().iter().any(|slot| slot.name == *name) {
                            return Err(format!(
                                "snapshot forcing '{name}' has no slot with the selected \
                                 --runtime-array-parameters"
                            ));
                        }
                    }
                }
                return Ok((prob, prog));
            }
            Err(
                ref e @ SimulateError::Compile(CompileError::MissingData { ref parameter, .. }),
            ) => {
                match state["parameters"][parameter].as_f64() {
                    Some(value) if !p.contains_key(parameter) => p.insert(parameter.clone(), value),
                    _ => return Err(format!("esm_problem: {e}")),
                };
            }
            Err(
                ref e @ SimulateError::Compile(CompileError::MissingInitialValue {
                    ref slot, ..
                }),
            ) => {
                if state_names.is_none() {
                    let file = earthsci_ast::load_path_with_options(path, &BTreeMap::new())
                        .map_err(|e| format!("load: {e:?}"))?;
                    let flat = flatten(&file).map_err(|e| format!("flatten: {e:?}"))?;
                    let compiled = ArrayCompiled::from_flattened(&flat)
                        .map_err(|e| format!("compile: {e:?}"))?;
                    let names = compiled.state_variable_names();
                    let mut lengths = HashMap::new();
                    for name in names {
                        *lengths.entry(name.split('[').next().unwrap()).or_insert(0) += 1;
                    }
                    // With a complete snapshot no synthetic seed is used by
                    // the timed call. Keep a single retry for this case.
                    if u0.is_empty()
                        && !lengths.is_empty()
                        && lengths.iter().all(|(&name, &len)| {
                            state["u"]
                                .get(name)
                                .is_some_and(|v| numbers(v).len() == len)
                        })
                    {
                        u0.extend(names.iter().map(|name| (name.clone(), 0.0)));
                        continue;
                    }
                    state_names = Some(names.to_vec());
                }
                let names = state_names.as_ref().unwrap();
                let bases = names.iter().map(|n| n.split('[').next().unwrap());
                let qualified = bases.clone().any(|base| base == slot);
                let old_len = u0.len();
                for (name, base) in names.iter().zip(bases) {
                    // A single-model problem can report the model-local name.
                    if base == slot
                        || (!qualified
                            && base.split_once('.').is_some_and(|(_, local)| local == slot))
                    {
                        u0.insert(name.clone(), 0.0);
                    }
                }
                if u0.len() == old_len {
                    return Err(format!("esm_problem: {e}"));
                }
            }
            Err(e) => return Err(format!("esm_problem: {e}")),
        }
    }
}

fn numbers(v: &Value) -> Vec<f64> {
    match v {
        Value::Array(xs) => xs.iter().flat_map(numbers).collect(),
        Value::Number(n) => vec![n.as_f64().unwrap_or(f64::NAN)],
        Value::Null => vec![f64::NAN],
        _ => Vec::new(),
    }
}

/// The program's inputs, from the state file.
struct Inputs {
    t: f64,
    u: Vec<f64>,
    aux: Vec<f64>,
    p: Vec<f64>,
    forcing: ForcingSet,
    missing: Vec<String>,
}

fn inputs(prob: &EsmProblem, prog: &RhsProgram, state: &Value) -> Result<Inputs, String> {
    let mut missing = Vec::new();
    let (mut u, mut aux) = prog.default_state();
    let mut parameters = HashMap::new();
    for slot in prog.parameters() {
        if let Some(x) = state["parameters"][&slot.name].as_f64() {
            parameters.insert(slot.name.clone(), x);
        } else {
            missing.push(format!("parameters.{}", slot.name));
        }
    }
    let p = prog
        .parameter_vector(&parameters)
        .map_err(|e| format!("parameters: {e}"))?;
    let layout = prog.layout();
    #[cfg(feature = "solve")]
    let mut omitted = Vec::new();
    #[cfg(not(feature = "solve"))]
    let _ = prob;
    for (dst, blocks, key) in [(&mut u, &layout.u, "u"), (&mut aux, &layout.aux, "aux")] {
        for b in blocks {
            match state[key].get(&b.name) {
                Some(v) => {
                    let xs = numbers(v);
                    // A block of another shape (a name another document
                    // uses too) keeps its default, listed as missing.
                    if xs.len() != b.len() {
                        missing.push(format!(
                            "{key}.{} ({} values in the state file, the block {})",
                            b.name,
                            xs.len(),
                            b.len()
                        ));
                    } else {
                        dst[b.base..b.base + xs.len()].copy_from_slice(&xs);
                        continue;
                    }
                }
                None if !b.is_empty() => missing.push(format!("{key}.{}", b.name)),
                None => continue,
            }
            #[cfg(feature = "solve")]
            if !b.is_empty() {
                omitted.push((key, b));
            }
        }
    }
    #[cfg(feature = "solve")]
    if !omitted.is_empty() {
        let mut snapshot = HashMap::new();
        for (src, blocks) in [(&u, &layout.u), (&aux, &layout.aux)] {
            for b in blocks.iter().filter(|b| !b.is_empty()) {
                snapshot.insert(b.name.as_str(), &src[b.base..b.base + b.len()]);
            }
        }
        for (_, b) in &omitted {
            snapshot.remove(b.name.as_str());
        }
        parameters.retain(|k, v| prob.p().get(k) != Some(v));
        let rebound;
        let start = if parameters.is_empty() {
            prob
        } else {
            rebound = remake(
                prob,
                &Remake {
                    p: parameters,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("initial state parameters: {e}"))?;
            &rebound
        };
        let values = initial_state_with_snapshot(start, &snapshot)
            .map_err(|e| format!("initial state: {e}"))?;
        let names = prob.state_variable_names();
        let mut offsets = HashMap::new();
        for (i, name) in names.iter().enumerate() {
            offsets.entry(name.split('[').next().unwrap()).or_insert(i);
        }
        for (key, b) in omitted {
            let dst = if key == "u" { &mut u } else { &mut aux };
            let offset = offsets[b.name.as_str()];
            dst[b.base..b.base + b.len()].copy_from_slice(&values[offset..offset + b.len()]);
        }
    }
    let defaults = prog.default_forcing();
    let mut bufs: Vec<Arc<[f64]>> = Vec::new();
    for (i, slot) in prog.forcing_slots().iter().enumerate() {
        match state["forcing"].get(&slot.name) {
            Some(v) => bufs.push(Arc::from(numbers(v))),
            None => {
                missing.push(format!("forcing.{}", slot.name));
                bufs.push(Arc::from(defaults.buffer(i)));
            }
        }
    }
    let forcing = ForcingSet::new(prog, bufs).map_err(|e| format!("forcing set: {e}"))?;
    Ok(Inputs {
        t: state["t"].as_f64().unwrap_or(0.0),
        u,
        aux,
        p,
        forcing,
        missing,
    })
}

/// The cell sets: those given (by `--sets`, or the state file's
/// `cell_sets`), or the index sets every state block of the program carries,
/// in the order of the first block.
fn cell_sets(
    prog: &RhsProgram,
    given: Option<Vec<String>>,
    required: bool,
) -> Result<Vec<String>, String> {
    if let Some(s) = given {
        return Ok(s);
    }
    let blocks: Vec<&TileBlock> = prog.layout().u.iter().filter(|b| !b.is_empty()).collect();
    let first = blocks.first().ok_or("the program has no state")?;
    let sets: Vec<String> = first
        .sets
        .iter()
        .filter(|s| blocks.iter().all(|b| b.sets.contains(s)))
        .cloned()
        .collect();
    if sets.is_empty() && required {
        return Err("no index set is on every state; name the cell sets with --sets".into());
    }
    Ok(sets)
}

/// The runs of `width` consecutive cells of the sets in storage order that
/// successive calls evaluate: the `k`-th starts at cell `k * width`, wrapping
/// around, until a run starts at the first cell again.
fn cell_runs(cells: &[i32], d: usize, n: usize, width: usize) -> impl Iterator<Item = &[i32]> {
    let step = width % n;
    std::iter::successors(Some(0), move |&start| Some((start + step) % n))
        .map(move |start| &cells[start * d..(start + width) * d])
}

/// `width` cells of the sets (`[D, width]`, 1-based, column-major), every
/// cell of the sets in their storage order, again from the first when the
/// width is larger.
fn cells_of(prog: &RhsProgram, sets: &[String], width: usize) -> Result<(Vec<i32>, usize), String> {
    let block = prog
        .layout()
        .u
        .iter()
        .find(|b| sets.iter().all(|s| b.sets.contains(s)) && !b.is_empty())
        .ok_or("no state carries the cell sets")?;
    let ranges: Vec<(i64, i64)> = sets
        .iter()
        .map(|s| block.storage[block.sets.iter().position(|x| x == s).unwrap()])
        .collect();
    let n: usize = ranges
        .iter()
        .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
        .product();
    let mut out = Vec::with_capacity(width * sets.len());
    for k in 0..width {
        let mut c = k % n.max(1);
        for &(lo, hi) in &ranges {
            let ext = (hi - lo + 1) as usize;
            out.push((lo + (c % ext) as i64) as i32);
            c /= ext;
        }
    }
    Ok((out, n))
}

/// The lane program's inputs: each lane's column of the whole-domain
/// inputs at its cell, as a cell program gathers them.
fn lane_inputs(
    prog: &RhsProgram,
    lanes: &earthsci_ast::LaneProgram,
    inp: &Inputs,
    cells: &[i32],
    sets: &[String],
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let lay = lanes.layout();
    let cap = lay.capacity;
    let d = sets.len();
    let whole = prog.layout();
    let mut u = vec![0.0; lay.u_len];
    let mut aux = vec![0.0; lay.aux_len];
    for (blocks, src, dst) in [(&lay.u, &inp.u, &mut u), (&lay.aux, &inp.aux, &mut aux)] {
        for lb in blocks {
            let wb = whole
                .block(&lb.name)
                .ok_or_else(|| format!("the lane block {} has no whole-domain block", lb.name))?;
            for l in 0..cap {
                let cell = &cells[l * d..(l + 1) * d];
                // The block's slot at the cell, then its column over the
                // other axes, first axis fastest.
                let mut column = vec![wb.base];
                for (k, set) in wb.sets.iter().enumerate() {
                    let (lo, hi) = wb.storage[k];
                    match sets.iter().position(|s| s == set) {
                        Some(j) => {
                            let off = (i64::from(cell[j]) - lo) as usize * wb.strides[k];
                            column.iter_mut().for_each(|c| *c += off);
                        }
                        None => {
                            let ext = (hi - lo + 1).max(0) as usize;
                            column = (0..ext)
                                .flat_map(|j| column.iter().map(move |&c| c + j * wb.strides[k]))
                                .collect();
                        }
                    }
                }
                for (e, &slot) in column.iter().enumerate() {
                    dst[(lb.offset + e) * cap + l] = src[slot];
                }
            }
        }
    }
    Ok((u, aux))
}

/// Seconds per call of `f`: the median over batches of at least 20 ms each,
/// after warm-up calls, until `min_time` has passed; and the smallest batch
/// mean.
fn time(
    min_time: f64,
    mut f: impl FnMut() -> Result<(), String>,
) -> Result<(f64, f64, usize), String> {
    for _ in 0..3 {
        f()?;
    }
    let t0 = Instant::now();
    f()?;
    let one = t0.elapsed().as_secs_f64().max(1e-9);
    let per_batch = ((0.02 / one).ceil() as usize).max(1);
    let mut means = Vec::new();
    let start = Instant::now();
    let mut calls = 0;
    while means.len() < 5 || start.elapsed().as_secs_f64() < min_time {
        let t = Instant::now();
        for _ in 0..per_batch {
            f()?;
        }
        means.push(t.elapsed().as_secs_f64() / per_batch as f64);
        calls += per_batch;
    }
    means.sort_by(f64::total_cmp);
    Ok((means[means.len() / 2], means[0], calls))
}

/// Nanoseconds per element of each kind of arithmetic in compiled loops over
/// 4096 elements of values in `[0.5, 2]`: what the arithmetic of a call
/// costs without an interpreter around it, to compare a call's time per cell
/// with. `Pow` is the tape's `pow` at exponents in `[0.5, 2]`, `PowZeroOne`
/// at exponents 0 and 1, which it answers without the C library's `pow`.
fn calibrate() -> BTreeMap<String, f64> {
    let n = 4096;
    let x: Vec<f64> = (0..n)
        .map(|i| 0.5 + 1.5 * ((i * 7919) % n) as f64 / n as f64)
        .collect();
    let y: Vec<f64> = (0..n)
        .map(|i| 0.5 + 1.5 * ((i * 104_729) % n) as f64 / n as f64)
        .collect();
    let mut ns = BTreeMap::new();
    // Monomorphized per operation, so each loop is the operation inlined.
    fn per_element(x: &[f64], y: &[f64], f: impl Fn(f64, f64) -> f64) -> f64 {
        let mut out = vec![0.0; x.len()];
        let mut reps = 0usize;
        let t = Instant::now();
        while reps < 10 || t.elapsed().as_secs_f64() < 0.2 {
            let (xs, ys) = (std::hint::black_box(x), std::hint::black_box(y));
            for ((o, &a), &b) in out.iter_mut().zip(xs).zip(ys) {
                *o = f(a, b);
            }
            std::hint::black_box(&mut out);
            reps += 1;
        }
        t.elapsed().as_secs_f64() * 1e9 / (reps * x.len()) as f64
    }
    let mut put = |name: &str, t: f64| {
        ns.insert(name.to_string(), t);
    };
    put("Add", per_element(&x, &y, |a, b| a + b));
    put("Mul", per_element(&x, &y, |a, b| a * b));
    put("Div", per_element(&x, &y, |a, b| a / b));
    put(
        "Lt",
        per_element(&x, &y, |a, b| if a < b { 1.0 } else { 0.0 }),
    );
    put(
        "Select",
        per_element(&x, &y, |a, b| if a > 1.0 { a } else { b }),
    );
    put("Sqrt", per_element(&x, &y, |a, _| a.sqrt()));
    // The tape's `pow`: exponents 0 and 1 skip the C library's `pow`.
    fn pow(x: f64, y: f64) -> f64 {
        if !x.is_nan() {
            if y == 0.0 {
                return 1.0;
            }
            if y == 1.0 {
                return x;
            }
        }
        x.powf(y)
    }
    put("Pow", per_element(&x, &y, pow));
    let zero_one: Vec<f64> = (0..n).map(|i| ((i * 7919) % 2) as f64).collect();
    put("PowZeroOne", per_element(&x, &zero_one, pow));
    put("Exp", per_element(&x, &y, |a, _| a.exp()));
    put("Ln", per_element(&x, &y, |a, _| a.ln()));
    ns
}

fn census_json(c: &TapeCensus, width: usize) -> Value {
    let w = width.max(1) as f64;
    json!({
        "dispatches": c.dispatches,
        "instructions": c.instructions,
        "micro_ops": c.micro_ops,
        "operations": c.operations,
        "arithmetic": c.arithmetic,
        "arithmetic_per_cell": c.arithmetic as f64 / w,
        "moves": c.moves,
        "pow_per_cell": c.pow as f64 / w,
        "exp_per_cell": c.exp as f64 / w,
        "log_per_cell": c.log as f64 / w,
        "selects": c.selects,
        "under_select": c.under_select,
        "discarded_min": c.discarded_min,
        "discarded_max": c.discarded_max,
        "unused": c.unused,
        "jumps": c.jumps,
        "behind_jumps": c.behind_jumps,
        "value_dependent_count": c.value_dependent_count,
        "primed_arithmetic": c.primed_arithmetic,
    })
}

fn main() -> Result<(), String> {
    if std::env::args().nth(1).as_deref() == Some("--calibrate") {
        let ns = calibrate();
        for (op, t) in &ns {
            println!("{op:<8} {t:8.2} ns per element");
        }
        if let Some(path) = std::env::args().nth(2) {
            std::fs::write(
                &path,
                serde_json::to_string_pretty(&json!({"language": "rust", "ns_per_element": ns}))
                    .unwrap(),
            )
            .map_err(|e| format!("{path}: {e}"))?;
        }
        return Ok(());
    }
    let a = parse_args()?;
    if a.selects {
        return selects(a);
    }
    benchmark(a)
}

fn benchmark(a: Args) -> Result<(), String> {
    let state: Value = serde_json::from_str(
        &std::fs::read_to_string(&a.state).map_err(|e| format!("{}: {e}", a.state.display()))?,
    )
    .map_err(|e| format!("{}: {e}", a.state.display()))?;
    let t0 = Instant::now();
    let (prob, prog) = build(&a.doc, &a.runtime_array_parameters, &state, a.passes)?;
    let build_s = t0.elapsed().as_secs_f64();
    let inp = inputs(&prob, &prog, &state)?;
    let given = a.sets.or_else(|| {
        state["cell_sets"].as_array().map(|v| {
            v.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
    });
    let run_cells = a.entries.iter().any(|e| e == "cells");
    let run_lanes = a.entries.iter().any(|e| e == "lanes");
    let scalar = prog.layout().u.iter().all(|b| b.storage.is_empty());
    let sets = if scalar && !(run_cells || run_lanes) {
        Vec::new()
    } else {
        cell_sets(
            &prog,
            given,
            run_cells || (run_lanes && !(scalar && a.lane_kind == "cells")),
        )?
    };
    let (_, domain) = cells_of(&prog, &sets, 1)?;
    eprintln!(
        "{}: built in {build_s:.2} s; {} state elements, {} parameters, {} forcing slots; \
         cell sets {sets:?} ({domain} cells)",
        a.doc.display(),
        prog.n_states(),
        prog.parameters().len(),
        prog.forcing_slots().len()
    );
    if !inp.missing.is_empty() {
        eprintln!(
            "  not in the state file (initialized values or defaults used): {}",
            inp.missing.join(", ")
        );
    }
    let mut rows: Vec<Value> = Vec::new();
    let mut du = vec![0.0; prog.n_states()];
    println!(
        "{:<6} {:>6} {:>12} {:>12} {:>10} {:>12} {:>9} {:>7} {:>7} {:>7} {:>15}",
        "entry",
        "width",
        "us/call",
        "us/cell",
        "dispatch",
        "arith/cell",
        "elem/disp",
        "pow/c",
        "exp/c",
        "log/c",
        "discarded %"
    );
    let mut report = |entry: &str,
                      width: usize,
                      t: (f64, f64, usize),
                      c: Option<TapeCensus>,
                      extra: Value| {
        let w = width.max(1) as f64;
        let (disp, arith, per, pw, ex, lg, disc) = match &c {
            Some(c) => (
                c.dispatches.to_string(),
                format!("{:.0}", c.arithmetic as f64 / w),
                format!("{:.1}", c.arithmetic as f64 / c.dispatches.max(1) as f64),
                format!("{:.1}", c.pow as f64 / w),
                format!("{:.1}", c.exp as f64 / w),
                format!("{:.1}", c.log as f64 / w),
                format!(
                    "{:.0}-{:.0}",
                    100.0 * c.discarded_min as f64 / c.arithmetic.max(1) as f64,
                    100.0 * c.discarded_max as f64 / c.arithmetic.max(1) as f64
                ),
            ),
            None => Default::default(),
        };
        println!(
            "{entry:<6} {width:>6} {:>12.2} {:>12.3} {disp:>10} {arith:>12} {per:>9} {pw:>7} {ex:>7} {lg:>7} {disc:>15}",
            t.0 * 1e6,
            t.0 * 1e6 / w
        );
        let mut row = json!({
            "entry": entry,
            "width": width,
            "seconds_per_call": t.0,
            "seconds_per_call_min": t.1,
            "calls_timed": t.2,
            "census": c.as_ref().map(|c| census_json(c, width)),
        });
        if let (Value::Object(r), Value::Object(e)) = (&mut row, extra) {
            r.extend(e);
        }
        rows.push(row);
    };
    if a.entries.iter().any(|e| e == "whole") {
        let mut ws = prog.new_workspace();
        let t = time(a.min_time, || {
            prog.eval_into(
                &inp.u,
                &inp.aux,
                &inp.p,
                inp.t,
                &inp.forcing,
                &mut du,
                &mut ws,
            )
            .map_err(|e| format!("eval_into: {e}"))
        })?;
        let extra = json!({"column_tile_capacity": prog.column_tile_capacity()});
        report("whole", domain, t, prog.tape_census(), extra);
    }
    for &width in a.widths.iter().filter(|_| run_cells || run_lanes) {
        let (cells, _) = cells_of(&prog, &sets, width)?;
        if run_cells {
            let capacity = a.capacity.unwrap_or(width);
            match prog.cell_program(&sets, capacity) {
                Ok(cp) => {
                    let mut ws = cp.new_workspace();
                    let n = if a.same_cells { 1 } else { domain.max(1) };
                    let wrapped;
                    let coords = if a.same_cells {
                        &cells
                    } else {
                        // One copy of the grid, followed by enough cells for
                        // the last possible batch to wrap back to the start.
                        wrapped = cells_of(&prog, &sets, n + width.saturating_sub(1))?.0;
                        &wrapped
                    };
                    let mut runs = cell_runs(coords, sets.len(), n, width);
                    let t = time(a.min_time, || {
                        let cells = runs.next().unwrap();
                        cp.eval_cells_into(
                            &inp.u,
                            &inp.aux,
                            &inp.p,
                            inp.t,
                            &inp.forcing,
                            cells,
                            &mut du,
                            &mut ws,
                        )
                        .map_err(|e| format!("eval_cells_into: {e}"))
                    })?;
                    // What each pass that ran did in this build.
                    let fired: serde_json::Map<String, serde_json::Value> = cp
                        .passes()
                        .iter()
                        .filter(|r| r.ran)
                        .map(|r| (r.name.to_string(), json!(r.fired)))
                        .collect();
                    report(
                        "cells",
                        width,
                        t,
                        Some(cp.tape_census()),
                        json!({"passes_fired": fired, "capacity": capacity}),
                    );
                }
                Err(e) => eprintln!("  no cell program at width {width}: {e}"),
            }
        }
        if run_lanes {
            let kind = match a.lane_kind.as_str() {
                "cells" => LaneKind::Cells { sets: sets.clone() },
                _ => LaneKind::Columns { sets: sets.clone() },
            };
            match prog.lanes(kind, width) {
                Ok(lp) => {
                    let (lu, laux) = lane_inputs(&prog, &lp, &inp, &cells, &sets)?;
                    let mut ldu = vec![0.0; lp.layout().u_len];
                    let mut ws = lp.new_workspace();
                    let t = time(a.min_time, || {
                        lp.eval_into(
                            &lu,
                            &laux,
                            &inp.p,
                            inp.t,
                            &inp.forcing,
                            &cells,
                            width,
                            &mut ldu,
                            &mut ws,
                        )
                        .map_err(|e| format!("lanes eval_into: {e}"))
                    })?;
                    report(
                        "lanes",
                        width,
                        t,
                        Some(lp.tape_census()),
                        json!({"lane_kind": a.lane_kind}),
                    );
                }
                Err(e) => eprintln!("  no lane program at width {width}: {e}"),
            }
        }
    }
    if let Some(path) = &a.json {
        let out = json!({
            "language": "rust",
            "document": a.doc.display().to_string(),
            "passes": a.passes.to_string(),
            "state": a.state.display().to_string(),
            "build_seconds": build_s,
            "n_states": prog.n_states(),
            "cell_sets": sets,
            "domain_cells": domain,
            "missing": inp.missing,
            "rows": rows,
        });
        std::fs::write(path, serde_json::to_string_pretty(&out).unwrap())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// The cost in nanoseconds per element of a branch's arithmetic, from the
/// calibration `ns`: `pow`, `exp` and `log` at their own cost, every other
/// operation at the mean of the cheap ones.
fn cost_ns(ns: &BTreeMap<String, f64>, arithmetic: u64, costly: [u64; 3]) -> f64 {
    let cheap = ["Add", "Mul", "Div", "Lt", "Select"]
        .iter()
        .map(|k| ns[*k])
        .sum::<f64>()
        / 5.0;
    let other = arithmetic.saturating_sub(costly.iter().sum()) as f64;
    other * cheap
        + costly[0] as f64 * ns["Pow"]
        + costly[1] as f64 * ns["Exp"]
        + costly[2] as f64 * ns["Ln"]
}

/// The costs of the entire branch and of only its elementwise-mapped work.
fn branch_cost_ns(ns: &BTreeMap<String, f64>, b: &BranchUse) -> (f64, f64) {
    let mapped_costly = std::array::from_fn(|i| b.costly[i] - b.unmapped_costly[i]);
    (
        cost_ns(ns, b.arithmetic, b.costly),
        cost_ns(ns, b.arithmetic - b.unmapped, mapped_costly),
    )
}

fn thrown_ns(b: &BranchUse, (full, mapped): (f64, f64)) -> Option<f64> {
    Some(match (b.any_live?, b.live) {
        (false, _) => full,
        (true, Some(live)) => mapped * (1.0 - live),
        (true, None) => 0.0,
    })
}

/// What the selects of a batch of cells compute and throw away, added up
/// over the batches of one width.
#[derive(Default, Debug, Clone, Copy)]
struct Thrown {
    batches: usize,
    cells: usize,
    /// Element operations computed, in all.
    ops: f64,
    /// Discarded in branches a whole-batch guard could skip.
    ops_skip: f64,
    /// Discarded in branches that would still run.
    ops_mixed: f64,
    /// In branches whose live share is unknown.
    ops_unobserved: f64,
    /// The same, in nanoseconds of arithmetic in compiled loops.
    ns: f64,
    ns_skip: f64,
    ns_mixed: f64,
    /// Discarded, by what the select's condition depends on (constant,
    /// parameter, state): element operations and nanoseconds.
    ops_by_class: [f64; 3],
    ns_by_class: [f64; 3],
}

/// Per class of a select's condition (constant, parameter, state).
fn class_json(v: [f64; 3]) -> Value {
    json!({"constant": v[0], "parameter": v[1], "state": v[2]})
}

/// The measuring tool of `--selects` (see the module documentation).
fn selects(a: Args) -> Result<(), String> {
    use earthsci_ast::simulate_array::tape::SelectCensus;
    let state: Value = serde_json::from_str(
        &std::fs::read_to_string(&a.state).map_err(|e| format!("{}: {e}", a.state.display()))?,
    )
    .map_err(|e| format!("{}: {e}", a.state.display()))?;
    let ns = calibrate();
    let (prob, prog) = build(&a.doc, &a.runtime_array_parameters, &state, a.passes)?;
    let off =
        PassSwitches::parse("fuse=off,reroll=off,taken_branch=off").map_err(|e| e.to_string())?;
    let (probe_prob, probe_prog) = build(&a.doc, &a.runtime_array_parameters, &state, off)?;
    let inp = inputs(&prob, &prog, &state)?;
    let pinp = inputs(&probe_prob, &probe_prog, &state)?;
    let given = a.sets.or_else(|| {
        state["cell_sets"].as_array().map(|v| {
            v.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
    });
    let sets = cell_sets(&prog, given, true)?;
    let (_, n) = cells_of(&prog, &sets, 1)?;
    let (all, _) = cells_of(&prog, &sets, n)?;
    let d = sets.len();
    let probe = probe_prog
        .cell_program(&sets, 1)
        .map_err(|e| format!("cell program: {e}"))?;
    let plain = prog
        .cell_program(&sets, 1)
        .map_err(|e| format!("cell program: {e}"))?;
    let probe_census = probe.tape_census();
    let plain_census = plain.tape_census();
    // Every cell alone, its conditions recorded; and the default build's
    // values, which a probe must not change.
    let mut ws = probe.new_workspace();
    let mut pws = plain.new_workspace();
    let mut du = vec![0.0; probe_prog.n_states()];
    let mut du_plain = vec![0.0; prog.n_states()];
    let mut per_cell: Vec<SelectCensus> = Vec::with_capacity(n);
    for c in 0..n {
        let cell = &all[c * d..(c + 1) * d];
        per_cell.push(
            probe
                .select_census(
                    &pinp.u,
                    &pinp.aux,
                    &pinp.p,
                    pinp.t,
                    &pinp.forcing,
                    cell,
                    &mut du,
                    &mut ws,
                )
                .map_err(|e| format!("select census: {e}"))?,
        );
        plain
            .eval_cells_into(
                &inp.u,
                &inp.aux,
                &inp.p,
                inp.t,
                &inp.forcing,
                cell,
                &mut du_plain,
                &mut pws,
            )
            .map_err(|e| format!("eval_cells_into: {e}"))?;
    }
    let same_bits = du.len() == du_plain.len()
        && du
            .iter()
            .zip(&du_plain)
            .all(|(x, y)| x.to_bits() == y.to_bits());
    let first = &per_cell[0];
    if per_cell
        .iter()
        .any(|c| c.branches.len() != first.branches.len())
    {
        return Err("the cells' censuses differ in their branches".into());
    }
    let cell_ns = cost_ns(&ns, first.arithmetic, first.costly);
    let branch_ns: Vec<_> = first
        .branches
        .iter()
        .map(|b| branch_cost_ns(&ns, b))
        .collect();
    let observed = first.selects.iter().filter(|s| s.pc.is_some()).count();
    eprintln!(
        "{}: {n} cells of {sets:?}; per cell {} element operations ({:.1} us of arithmetic in \
         compiled loops), {} selects with branches ({observed} observed), {} branches; \
         static census per cell: default build {} operations, probe build {}; \
         values of the probe build and the default build the same bits: {same_bits}",
        a.doc.display(),
        first.arithmetic,
        cell_ns / 1e3,
        first.selects.len(),
        first.branches.len(),
        plain_census.arithmetic,
        probe_census.arithmetic,
    );
    // The forcing entries the probe reads (array parameters among them): a
    // select whose condition reads one is of the parameter class.
    let slots: Vec<&str> = probe_prog
        .forcing_slots()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    eprintln!("  forcing entries read: {} {slots:?}", slots.len());
    // The selects inside operator bodies: their conditions are not observed,
    // and a function's arguments count as the state.
    let calls = &first.in_calls;
    eprintln!(
        "  selects inside called functions per cell, by condition \
         [constant, parameter, argument or state]: element selects {:?}, arithmetic in their \
         branches {:?}",
        calls.select_ops, calls.branch_work
    );
    let mut widths: Vec<usize> = a.widths.iter().copied().filter(|&w| w < n).collect();
    widths.push(n);
    let mut rows = Vec::new();
    // Shares of the element operations, and of their cost in compiled
    // loops; the timed call of the default build beside them.
    println!(
        "{:>6} {:>8} {:>12} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>11}",
        "width",
        "batches",
        "ops/cell",
        "thrown %",
        "skip %",
        "mixed %",
        "unobs %",
        "ns thr %",
        "ns skip %",
        "ns mix %",
        "us/call"
    );
    for &w in &widths {
        let mut t = Thrown::default();
        for start in (0..n).step_by(w) {
            let batch = &per_cell[start..(start + w).min(n)];
            t.batches += 1;
            t.cells += batch.len();
            t.ops += (first.arithmetic as usize * batch.len()) as f64;
            t.ns += cell_ns * batch.len() as f64;
            let mut skipped = Vec::with_capacity(first.branches.len());
            for (i, b) in first.branches.iter().enumerate() {
                // A nested guard sees every element of an executing batch,
                // including elements that discard an enclosing operand.
                let skip = b.parent.is_some_and(|p| skipped[p])
                    || batch.iter().all(|c| {
                        let select = &c.selects[b.select];
                        let rejected = if b.when_true { 0 } else { select.elements };
                        select.taken_true == Some(rejected)
                    });
                skipped.push(skip);
                let thrown = batch.iter().try_fold((0.0, 0.0), |(ops, ns), c| {
                    let branch = &c.branches[i];
                    Some((
                        ops + branch.thrown()?,
                        ns + thrown_ns(branch, branch_ns[i])?,
                    ))
                });
                let Some((ops, ns)) = thrown else {
                    t.ops_unobserved += (b.arithmetic as usize * batch.len()) as f64;
                    continue;
                };
                let class = first.selects[b.select].depends as usize;
                t.ops_by_class[class] += ops;
                t.ns_by_class[class] += ns;
                if skip {
                    t.ops_skip += ops;
                    t.ns_skip += ns;
                } else {
                    t.ops_mixed += ops;
                    t.ns_mixed += ns;
                }
            }
        }
        // The timed call of the default build at this width, on the first
        // `w` cells.
        let cp = prog
            .cell_program(&sets, w)
            .map_err(|e| format!("cell program: {e}"))?;
        let mut cws = cp.new_workspace();
        let cells = &all[..w * d];
        let timed = time(a.min_time, || {
            cp.eval_cells_into(
                &inp.u,
                &inp.aux,
                &inp.p,
                inp.t,
                &inp.forcing,
                cells,
                &mut du_plain,
                &mut cws,
            )
            .map_err(|e| format!("eval_cells_into: {e}"))
        })?;
        let row = json!({
            "width": w,
            "batches": t.batches,
            "cells": t.cells,
            "ops": t.ops,
            "ops_thrown": t.ops_skip + t.ops_mixed,
            "ops_skip": t.ops_skip,
            "ops_mixed": t.ops_mixed,
            "ops_unobserved": t.ops_unobserved,
            "ns": t.ns,
            "ns_thrown": t.ns_skip + t.ns_mixed,
            "ns_skip": t.ns_skip,
            "ns_mixed": t.ns_mixed,
            "ops_thrown_by_condition": class_json(t.ops_by_class),
            "ns_thrown_by_condition": class_json(t.ns_by_class),
            "seconds_per_call": timed.0,
            "seconds_per_call_min": timed.1,
        });
        rows.push(row);
    }
    for row in &rows {
        let g = |k: &str| row[k].as_f64().unwrap();
        let pct = |x: f64, of: f64| 100.0 * x / of.max(1e-300);
        println!(
            "{:>6} {:>8} {:>12.0} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>11.1}",
            g("width"),
            g("batches"),
            g("ops") / g("cells"),
            pct(g("ops_thrown"), g("ops")),
            pct(g("ops_skip"), g("ops")),
            pct(g("ops_mixed"), g("ops")),
            pct(g("ops_unobserved"), g("ops")),
            pct(g("ns_thrown"), g("ns")),
            pct(g("ns_skip"), g("ns")),
            pct(g("ns_mixed"), g("ns")),
            g("seconds_per_call") * 1e6,
        );
    }
    // Per select: over the whole domain, the elements that took each
    // operand, and whether every element took the same one.
    let mut select_rows = Vec::new();
    let (mut uniform, mut mixed) = (0, 0);
    for (i, s) in first.selects.iter().enumerate() {
        let Some(pc) = s.pc else { continue };
        let taken: u64 = per_cell
            .iter()
            .map(|c| c.selects[i].taken_true.unwrap_or(0))
            .sum();
        let elements = s.elements * n as u64;
        let cells_true = per_cell
            .iter()
            .filter(|c| c.selects[i].taken_true.unwrap_or(0) > 0)
            .count();
        let cells_false = per_cell
            .iter()
            .filter(|c| c.selects[i].taken_true.unwrap_or(0) < c.selects[i].elements)
            .count();
        if taken == 0 || taken == elements {
            uniform += 1;
        } else {
            mixed += 1;
        }
        let arith: u64 = first
            .branches
            .iter()
            .filter(|b| b.select == i)
            .map(|b| b.arithmetic)
            .sum();
        // Thrown away over the domain in the branches of this select (and
        // not in branches of selects nested in them), per cell.
        let thrown_ns: f64 = first
            .branches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.select == i)
            .map(|(j, _)| {
                per_cell
                    .iter()
                    .filter_map(|c| thrown_ns(&c.branches[j], branch_ns[j]))
                    .sum::<f64>()
            })
            .sum::<f64>()
            / n as f64;
        select_rows.push(json!({
            "pc": pc,
            "elements_per_cell": s.elements,
            "taken_true": taken,
            "elements": elements,
            "cells_with_true": cells_true,
            "cells_with_false": cells_false,
            "branch_operations_per_cell": arith,
            "thrown_ns_per_cell": thrown_ns,
            "condition": s.depends.as_str(),
            "rule": s.rule,
        }));
    }
    eprintln!(
        "  observed selects over the domain: {uniform} take one operand in every element, \
         {mixed} take both"
    );
    if let Some(row) = rows.first() {
        let ns = &row["ns_thrown_by_condition"];
        let all = row["ns"].as_f64().unwrap_or(0.0).max(1e-300);
        eprintln!(
            "  thrown away, share of arithmetic time, by the condition's dependence: \
             constant {:.1}%, parameter {:.1}%, state {:.1}%",
            100.0 * ns["constant"].as_f64().unwrap_or(0.0) / all,
            100.0 * ns["parameter"].as_f64().unwrap_or(0.0) / all,
            100.0 * ns["state"].as_f64().unwrap_or(0.0) / all,
        );
    }
    let mut by_class = [0usize; 3];
    for sel in &first.selects {
        by_class[sel.depends as usize] += 1;
    }
    if let Some(path) = &a.json {
        let out = json!({
            "language": "rust",
            "document": a.doc.display().to_string(),
            "state": a.state.display().to_string(),
            "cell_sets": sets,
            "domain_cells": n,
            "calibration_ns": ns,
            "operations_per_cell": first.arithmetic,
            "arithmetic_ns_per_cell": cell_ns,
            "static_census_default": census_json(&plain_census, 1),
            "static_census_probe": census_json(&probe_census, 1),
            "same_bits_as_default": same_bits,
            "selects": first.selects.len(),
            "selects_observed": observed,
            "selects_uniform": uniform,
            "selects_mixed": mixed,
            "selects_by_condition": json!({
                "constant": by_class[0],
                "parameter": by_class[1],
                "state": by_class[2],
            }),
            "branches": first.branches.len(),
            "inner_discarded": [first.inner_discarded.0, first.inner_discarded.1],
            "rows": rows,
            "select_rows": select_rows,
        });
        std::fs::write(path, serde_json::to_string_pretty(&out).unwrap())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decay() -> Value {
        serde_json::from_str(include_str!(
            "../../../docs/api/examples/fixtures/decay.esm"
        ))
        .unwrap()
    }

    fn write(dir: &tempfile::TempDir, name: &str, value: &Value) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, value.to_string()).unwrap();
        path
    }

    #[test]
    fn rotating_cells_take_wrapped_slices() {
        // Three cells with two coordinates each, and a batch wider than
        // the grid. The starts visit all three cells before repeating.
        let cells = [1, 10, 2, 10, 3, 10, 1, 10, 2, 10, 3, 10];
        let mut runs = cell_runs(&cells, 2, 3, 4);
        for start in [0, 1, 2, 0] {
            assert!(std::ptr::eq(
                runs.next().unwrap(),
                &cells[start * 2..(start + 4) * 2]
            ));
        }
    }

    #[test]
    fn scalar_whole_and_lanes() {
        let dir = tempfile::tempdir().unwrap();
        let doc = write(&dir, "decay.esm", &decay());
        let out = dir.path().join("out.json");
        for (entry, state, width) in [
            ("whole", json!({}), 1),
            ("whole", json!({"cell_sets": ["unrelated"]}), 1),
            ("lanes", json!({"cell_sets": []}), 4),
            ("lanes", json!({}), 4),
        ] {
            benchmark(Args {
                doc: doc.clone(),
                state: write(&dir, "state.json", &state),
                widths: vec![4],
                entries: vec![entry.into()],
                sets: None,
                lane_kind: "cells".into(),
                min_time: 0.0,
                same_cells: false,
                capacity: None,
                json: Some(out.clone()),
                runtime_array_parameters: RuntimeArrayParameters::All,
                selects: false,
                passes: PassSwitches::DEFAULT,
            })
            .unwrap();
            let result: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
            assert_eq!(result["rows"][0]["entry"], entry);
            assert_eq!(result["rows"][0]["width"], width);
        }
    }

    #[test]
    fn nested_guards_check_the_whole_batch() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = decay();
        d["esm"] = json!("2.0.0");
        d["index_sets"] = json!({"cell": {"kind": "interval", "size": 2}});
        let model = &mut d["models"]["Decay"];
        model["variables"] = json!({
            "N": {"type": "unknown", "units": "1", "shape": ["cell"], "default": 1.0}
        });
        let n = json!({"op": "index", "args": ["N", "i"]});
        let faq = |expr| {
            json!({
                "op": "faq", "args": [], "output_idx": ["i"],
                "ranges": {"i": {"from": "cell"}}, "expr": expr
            })
        };
        model["equations"] = json!([{
            "lhs": faq(json!({"op": "D", "args": [n], "wrt": "t"})),
            "rhs": faq(json!({"op": "ifelse", "args": [
                {"op": ">", "args": [n, 1.0]},
                {"op": "ifelse", "args": [
                    {"op": "<", "args": [n, 1.0]},
                    {"op": "exp", "args": [n]},
                    {"op": "sqrt", "args": [n]}
                ]},
                0.0
            ]}))
        }]);
        let out = dir.path().join("out.json");
        selects(Args {
            doc: write(&dir, "nested.esm", &d),
            state: write(&dir, "state.json", &json!({"u": {"Decay.N": [2.0, 0.5]}})),
            widths: vec![1, 2],
            entries: vec![],
            sets: Some(vec!["cell".into()]),
            lane_kind: "cells".into(),
            min_time: 0.0,
            same_cells: false,
            capacity: None,
            json: Some(out.clone()),
            runtime_array_parameters: RuntimeArrayParameters::All,
            selects: true,
            passes: PassSwitches::DEFAULT,
        })
        .unwrap();
        let result: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        // At width one, the second cell skips the entire outer operand.
        assert_eq!(result["rows"][0]["ops_skip"], 5.0);
        // At width two, both guards run. The exp has no live output, and
        // neither does the inner select at the second cell.
        assert_eq!(result["rows"][1]["ops_thrown"], 5.0);
        assert_eq!(result["rows"][1]["ops_skip"], 0.0);
    }

    #[test]
    fn partial_masks_charge_only_mapped_operations() {
        let ns = [
            ("Add", 1.0),
            ("Mul", 1.0),
            ("Div", 1.0),
            ("Lt", 1.0),
            ("Select", 1.0),
            ("Pow", 10.0),
            ("Exp", 20.0),
            ("Ln", 30.0),
        ]
        .into_iter()
        .map(|(op, cost)| (op.to_string(), cost))
        .collect();
        // Four exponentials and four reduction steps feed one scalar
        // sum, which is added to each of four levels.
        let mut branch = BranchUse {
            arithmetic: 12,
            costly: [0, 4, 0],
            unmapped: 8,
            unmapped_costly: [0, 4, 0],
            live: Some(0.25),
            any_live: Some(true),
            ..BranchUse::default()
        };
        assert_eq!(branch.thrown(), Some(3.0));
        let costs = branch_cost_ns(&ns, &branch);
        assert_eq!(thrown_ns(&branch, costs), Some(3.0));
        branch.live = Some(0.0);
        branch.any_live = Some(false);
        assert_eq!(thrown_ns(&branch, costs), Some(88.0));
    }

    #[test]
    fn named_array_parameters_refuse_to_drop_snapshot_forcing() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = decay();
        d["index_sets"] = json!({"x": {"kind": "interval", "size": 2}});
        let model = &mut d["models"]["Decay"];
        for name in ["driver", "table"] {
            model["variables"][name] =
                json!({"type": "parameter", "shape": ["x"], "default": [1.0, 2.0]});
        }
        let rhs = &mut model["equations"][0]["rhs"];
        *rhs = json!({"op": "*", "args": [
            rhs.clone(),
            {"op": "index", "args": ["driver", 1]},
            {"op": "index", "args": ["table", 1]}
        ]});
        let doc = write(&dir, "decay.esm", &d);
        let state = json!({"forcing": {"Decay.driver": [3.0, 4.0], "Decay.table": [5.0, 6.0]}});
        let build = |selection| build(&doc, selection, &state, PassSwitches::DEFAULT);
        let (prob, prog) = build(&RuntimeArrayParameters::All).unwrap();
        inputs(&prob, &prog, &state).expect("all captured forcing fits");
        let err = build(&RuntimeArrayParameters::named(["Decay.driver"]))
            .err()
            .expect("the captured table has no slot");
        assert!(err.contains("snapshot forcing 'Decay.table'"), "{err}");
    }

    #[test]
    fn snapshot_binds_a_required_parameter() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = decay();
        d["models"]["Decay"]["variables"]["lambda"]
            .as_object_mut()
            .unwrap()
            .remove("default");
        let doc = write(&dir, "decay.esm", &d);
        let state = json!({"parameters": {"Decay.lambda": 0.2, "Other.parameter": 9.0}});
        let (prob, prog) = build(
            &doc,
            &RuntimeArrayParameters::All,
            &state,
            PassSwitches::DEFAULT,
        )
        .unwrap();
        assert_eq!(inputs(&prob, &prog, &state).unwrap().p, [0.2]);
    }

    #[cfg(feature = "solve")]
    #[test]
    fn snapshot_overlays_the_initialized_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = decay();
        let model = &mut d["models"]["Decay"];
        model["variables"]["N"]
            .as_object_mut()
            .unwrap()
            .remove("default");
        model["variables"]["unseeded"] = json!({"type": "unknown", "units": "1"});
        model["equations"].as_array_mut().unwrap().extend([
            json!({"lhs": {"op": "ic", "args": ["N"]}, "rhs": 42.0}),
            json!({"lhs": {"op": "D", "args": ["unseeded"], "wrt": "t"}, "rhs": 0.0}),
        ]);
        let doc = write(&dir, "decay.esm", &d);
        let (prob, prog) = build(
            &doc,
            &RuntimeArrayParameters::All,
            &json!({}),
            PassSwitches::DEFAULT,
        )
        .unwrap();
        assert_eq!(inputs(&prob, &prog, &json!({})).unwrap().u, [42.0, 0.0]);
        let state = json!({"u": {"Decay.N": [7.0]}});
        assert_eq!(inputs(&prob, &prog, &state).unwrap().u, [7.0, 0.0]);
    }

    #[cfg(feature = "solve")]
    #[test]
    fn partial_snapshot_initializes_only_omitted_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = decay();
        let model = &mut d["models"]["Decay"];
        model["variables"]["p"] = json!({"type": "parameter", "default": 1});
        model["variables"]["y"] = json!({"type": "unknown", "default": 2.0});
        model["variables"]["z"] = json!({"type": "unknown"});
        model["variables"]["w"] = json!({"type": "unknown"});
        let ic = |name| json!({"op": "ic", "args": [name]});
        let table = json!({"op": "const", "args": [], "value": [10.0, 20.0]});
        model["equations"].as_array_mut().unwrap().extend([
            json!({"lhs": ic("N"), "rhs": {"op": "index", "args": [table, "p"]}}),
            json!({"lhs": ic("z"), "rhs": {"op": "+", "args": [ic("y"), 1.0]}}),
            json!({"lhs": ic("w"), "rhs": {"op": "+", "args": [ic("N"), 1.0]}}),
        ]);
        for name in ["w", "y", "z"] {
            model["equations"]
                .as_array_mut()
                .unwrap()
                .push(json!({"lhs": {"op": "D", "args": [name], "wrt": "t"}, "rhs": "p"}));
        }
        let doc = write(&dir, "partial.esm", &d);
        let mut state =
            json!({"parameters": {"Decay.p": 3.0}, "u": {"Decay.N": [7.0], "Decay.z": [9.0]}});
        let (prob, prog) = build(
            &doc,
            &RuntimeArrayParameters::All,
            &state,
            PassSwitches::DEFAULT,
        )
        .unwrap();
        let inp = inputs(&prob, &prog, &state).unwrap();
        for (name, want) in [
            ("Decay.N", 7.0),
            ("Decay.w", 8.0),
            ("Decay.y", 2.0),
            ("Decay.z", 9.0),
        ] {
            let block = prog.layout().block(name).unwrap();
            assert_eq!(inp.u[block.base], want, "{name}");
        }
        state["u"].as_object_mut().unwrap().remove("Decay.N");
        assert!(inputs(&prob, &prog, &state).is_err());
    }
}
