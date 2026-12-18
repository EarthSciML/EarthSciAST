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
//!     [--lane-kind columns|cells] [--min-time 1.0] [--json out.json] \
//!     [--no-runtime-array-parameters]
//! ```
//!
//! The state file is JSON: `t`, and by name the program-layout state blocks
//! (`u`, each column-major over its shape), the read-only blocks (`aux`), the
//! scalar parameters (`parameters`) and the forcing slots' buffers
//! (`forcing`, including the runtime array parameters), and optionally the
//! cell sets (`cell_sets`) when `--sets` is not given. Omitted states use
//! initialized values and omitted parameters and forcing use defaults.
//! The program lists missing blocks. A width above the number of cells of the cell sets
//! lists the cells again from the first (the column repeated): a lane's
//! value depends only on its own cell, and a cell listed twice is evaluated
//! twice.

use earthsci_ast::simulate_array::ArrayCompiled;
use earthsci_ast::simulate_array::tape::TapeCensus;
use earthsci_ast::{
    CompileError, Compiler, EsmProblem, ForcingSet, LaneKind, ProblemInput, ProblemOptions,
    RhsProgram, SimulateError, TileBlock, esm_problem, flatten, rhs_program,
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
    json: Option<PathBuf>,
    runtime_array_parameters: bool,
}

fn parse_args() -> Result<Args, String> {
    let usage = "usage: kernel_width <document.esm> <state.json> [--widths 1,8,59,512] \
                 [--entries whole,cells,lanes] [--sets lev] [--lane-kind columns|cells] \
                 [--min-time 1.0] [--json out.json] [--no-runtime-array-parameters]";
    let mut pos = Vec::new();
    let mut a = Args {
        doc: PathBuf::new(),
        state: PathBuf::new(),
        widths: vec![1, 8, 59, 512],
        entries: vec!["whole".into(), "cells".into(), "lanes".into()],
        sets: None,
        lane_kind: "columns".into(),
        min_time: 1.0,
        json: None,
        runtime_array_parameters: true,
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
            "--json" => a.json = Some(value()?.into()),
            "--no-runtime-array-parameters" => a.runtime_array_parameters = false,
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
/// parameters as runtime slots. A state the document gives no starting
/// value is started from zero, since the benchmark sets the state itself.
fn build(
    path: &Path,
    runtime_array_parameters: bool,
    state: &Value,
) -> Result<(EsmProblem, RhsProgram), String> {
    let mut u0: HashMap<String, f64> = HashMap::new();
    let mut p = HashMap::new();
    let mut state_names = None;
    loop {
        let opts = ProblemOptions {
            compiler: Some(Compiler::Native),
            runtime_array_parameters,
            u0: u0.clone(),
            p: p.clone(),
            ..Default::default()
        };
        match esm_problem(ProblemInput::Path(path), (0.0, 1.0), opts) {
            Ok(prob) => {
                let prog = rhs_program(&prob).map_err(|e| format!("rhs_program: {e}"))?;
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
    benchmark(parse_args()?)
}

fn benchmark(a: Args) -> Result<(), String> {
    let state: Value = serde_json::from_str(
        &std::fs::read_to_string(&a.state).map_err(|e| format!("{}: {e}", a.state.display()))?,
    )
    .map_err(|e| format!("{}: {e}", a.state.display()))?;
    let t0 = Instant::now();
    let (prob, prog) = build(&a.doc, a.runtime_array_parameters, &state)?;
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
            match prog.cell_program(&sets, width) {
                Ok(cp) => {
                    let mut ws = cp.new_workspace();
                    let t = time(a.min_time, || {
                        cp.eval_cells_into(
                            &inp.u,
                            &inp.aux,
                            &inp.p,
                            inp.t,
                            &inp.forcing,
                            &cells,
                            &mut du,
                            &mut ws,
                        )
                        .map_err(|e| format!("eval_cells_into: {e}"))
                    })?;
                    report("cells", width, t, Some(cp.tape_census()), json!({}));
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
                json: Some(out.clone()),
                runtime_array_parameters: true,
            })
            .unwrap();
            let result: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
            assert_eq!(result["rows"][0]["entry"], entry);
            assert_eq!(result["rows"][0]["width"], width);
        }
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
        let (prob, prog) = build(&doc, true, &state).unwrap();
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
        let (prob, prog) = build(&doc, true, &json!({})).unwrap();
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
        let (prob, prog) = build(&doc, true, &state).unwrap();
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
