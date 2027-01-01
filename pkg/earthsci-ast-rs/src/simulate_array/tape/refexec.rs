//! Test-only REFERENCE executor for the tape IR — a straightforward, slow,
//! allocation-happy interpreter of the program, used by the A/B tests to pin
//! the LOWERING bit-for-bit against `evaluate_rhs_with_scratch` (the full
//! production path). This is NOT the Step 3b fast executor: it ignores the
//! slab coloring entirely (per-slot owned buffers) so that a coloring bug
//! cannot mask a lowering bug, and it clones freely.

use super::super::*;
use super::exec::{check_forcing, eval_micro_op, forcing_len, load_forcing};
use super::ir::*;
use ndarray::{ArrayD, ArrayViewD, Axis, IxDyn, Slice};

/// One computed slot value.
#[derive(Clone, Debug)]
pub(super) enum RefVal {
    Scalar(f64),
    Arr(ArrayD<f64>),
}

/// Everything a run leaves behind, for test inspection.
pub(super) struct RefRun {
    /// Per-slot values; `None` = the defining instruction never executed
    /// (dead code, or an untaken `JmpIfZero` branch — which the short-circuit
    /// test asserts on).
    pub slots: Vec<Option<RefVal>>,
    /// The runtime observed map (the exports).
    pub obs: ArrMap,
}

/// Execute all three sections of `prog` once, writing `dy`.
pub(super) fn run_reference(
    prog: &TapeProgram,
    compiled: &ArrayCompiled,
    state: &[f64],
    params: &[f64],
    t: f64,
    dy: &mut [f64],
) -> RefRun {
    let mut state_arrays = build_state_arrays(&compiled.var_shapes, state);
    // A column-major program reads every state box axis-reversed.
    if prog.col_major {
        for a in state_arrays.values_mut() {
            *a = a.view().reversed_axes().as_standard_layout().into_owned();
        }
    }
    run_program(prog, compiled, &state_arrays, params, t, dy)
}

/// Execute all three sections of `prog` with its state read from
/// `state_arrays` (by state-variable name, in the program's layout).
fn run_program(
    prog: &TapeProgram,
    compiled: &ArrayCompiled,
    state_arrays: &ArrMap,
    params: &[f64],
    t: f64,
    dy: &mut [f64],
) -> RefRun {
    let mut obs: ArrMap = ArrMap::default();
    let mut slots: Vec<Option<RefVal>> = vec![None; prog.tables.slots.len()];

    // Pending skip regions from taken JmpIfZero branches:
    // (position at which to skip, how many instructions to skip).
    let mut pending: Vec<(usize, usize)> = Vec::new();
    // The open recurrence sweep: its `Sweep`'s position and current cell.
    let mut sweep: Option<(usize, Vec<usize>)> = None;
    let mut pc = 0usize;
    while pc < prog.instrs.len() {
        while let Some(&(pos, skip)) = pending.last() {
            if pc == pos {
                pending.pop();
                pc += skip;
            } else {
                break;
            }
        }
        if let Some((spc, mut cell)) = sweep.take() {
            let Instr::Sweep { spec } = &prog.instrs[spc] else {
                unreachable!("an open sweep starts at a Sweep")
            };
            let sw = &prog.tables.sweeps[*spec as usize];
            let (body, result) = sw.body_at(&cell);
            if pc == spc + 1 + body.end {
                let RefVal::Scalar(v) = resolve(prog, &slots, state_arrays, params, t, result)
                else {
                    panic!("a recurrence cell is a scalar");
                };
                let prec = prog
                    .precision
                    .get(spc)
                    .copied()
                    .unwrap_or_else(crate::precision::active);
                let Some(RefVal::Arr(a)) = &mut slots[sw.out as usize] else {
                    panic!("the sweep's array is defined");
                };
                // The cell is logical; the array is stored as its program is.
                if prog.col_major {
                    a.view_mut().reversed_axes()[IxDyn(&cell)] = prec.round(v);
                } else {
                    a[IxDyn(&cell)] = prec.round(v);
                }
                if sw.advance(&mut cell) {
                    for (&c, &x) in sw.coords.iter().zip(&cell) {
                        slots[c as usize] = Some(RefVal::Scalar((x + 1) as f64));
                    }
                    pc = spc + 1 + sw.body_at(&cell).0.start;
                    sweep = Some((spc, cell));
                    continue;
                }
                pc = spc + 1 + sw.body_len as usize;
            } else {
                sweep = Some((spc, cell));
            }
        }
        if pc >= prog.instrs.len() {
            break;
        }
        let instr = &prog.instrs[pc];
        let _precision = prog
            .precision
            .get(pc)
            .filter(|&&p| p != crate::precision::active())
            .map(|&p| crate::precision::enter(p));
        match instr {
            Instr::Bin { op, a, b, out } => {
                let f = binary_kernel_of(*op);
                let av = resolve(prog, &slots, state_arrays, params, t, a);
                let bv = resolve(prog, &slots, state_arrays, params, t, b);
                let v = match (av, bv) {
                    (RefVal::Scalar(x), RefVal::Scalar(y)) => RefVal::Scalar(f(x, y)),
                    (RefVal::Scalar(x), RefVal::Arr(ya)) => RefVal::Arr(ya.mapv(|y| f(x, y))),
                    (RefVal::Arr(xa), RefVal::Scalar(y)) => RefVal::Arr(xa.mapv(|x| f(x, y))),
                    (RefVal::Arr(xa), RefVal::Arr(ya)) => {
                        assert_eq!(xa.shape(), ya.shape(), "Bin operand shapes");
                        let mut o = xa.clone();
                        ndarray::Zip::from(&mut o)
                            .and(&ya)
                            .for_each(|x, &y| *x = f(*x, y));
                        RefVal::Arr(o)
                    }
                };
                slots[*out as usize] = Some(v);
            }
            Instr::Un { op, a, out } => {
                let f = unary_kernel_of(*op);
                let av = resolve(prog, &slots, state_arrays, params, t, a);
                let v = match av {
                    RefVal::Scalar(x) => RefVal::Scalar(f(x)),
                    RefVal::Arr(xa) => RefVal::Arr(xa.mapv(f)),
                };
                slots[*out as usize] = Some(v);
            }
            Instr::Neg { a, out } => {
                let av = resolve(prog, &slots, state_arrays, params, t, a);
                let v = match av {
                    RefVal::Scalar(x) => RefVal::Scalar(-x),
                    RefVal::Arr(xa) => RefVal::Arr(xa.mapv(|x| -x)),
                };
                slots[*out as usize] = Some(v);
            }
            Instr::Select { cond, a, b, out } => {
                let cv = resolve(prog, &slots, state_arrays, params, t, cond);
                let av = resolve(prog, &slots, state_arrays, params, t, a);
                let bv = resolve(prog, &slots, state_arrays, params, t, b);
                let desc = &prog.tables.slots[*out as usize];
                let v = if desc.scalar {
                    let (RefVal::Scalar(c), RefVal::Scalar(x), RefVal::Scalar(y)) = (&cv, &av, &bv)
                    else {
                        panic!("scalar Select with array operands");
                    };
                    RefVal::Scalar(if *c != 0.0 { *x } else { *y })
                } else {
                    let shape: Vec<usize> = desc.shape.to_vec();
                    let cf = to_shape(&cv, &shape);
                    let af = to_shape(&av, &shape);
                    let bf = to_shape(&bv, &shape);
                    let mut o = ArrayD::<f64>::zeros(IxDyn(&shape));
                    ndarray::Zip::from(&mut o)
                        .and(&cf)
                        .and(&af)
                        .and(&bf)
                        .for_each(|s, &c, &x, &y| *s = if c != 0.0 { x } else { y });
                    RefVal::Arr(o)
                };
                slots[*out as usize] = Some(v);
            }
            Instr::Gather { src, plan, out } => {
                let plan = &prog.tables.plans[*plan as usize];
                let sv = resolve_src(prog, &slots, state_arrays, src);
                let v = exec_gather(plan, sv.view());
                slots[*out as usize] = Some(RefVal::Arr(v));
            }
            Instr::LoadElem { src, idx, out } => {
                let sv = resolve_src(prog, &slots, state_arrays, src);
                let v = sv[IxDyn(&idx[..])];
                slots[*out as usize] = Some(RefVal::Scalar(v));
            }
            Instr::Ramp { axis, lo, out } => {
                let desc = &prog.tables.slots[*out as usize];
                let a = *axis as usize;
                let lo = *lo;
                let mut arr = ArrayD::<f64>::zeros(IxDyn(&desc.shape));
                arr.indexed_iter_mut()
                    .for_each(|(idx, v)| *v = (lo + idx[a] as i64) as f64);
                slots[*out as usize] = Some(RefVal::Arr(arr));
            }
            Instr::Fill { v, out } => {
                let vv = resolve(prog, &slots, state_arrays, params, t, v);
                let RefVal::Scalar(s) = vv else {
                    panic!("Fill with an array operand");
                };
                let desc = &prog.tables.slots[*out as usize];
                let val = if desc.scalar {
                    RefVal::Scalar(s)
                } else {
                    RefVal::Arr(ArrayD::<f64>::from_elem(IxDyn(&desc.shape), s))
                };
                slots[*out as usize] = Some(val);
            }
            Instr::Copy { a, out } => {
                let v = resolve(prog, &slots, state_arrays, params, t, a);
                slots[*out as usize] = Some(v);
            }
            Instr::Region {
                base,
                src,
                region,
                out,
            } => {
                let spec = &prog.tables.regions[*region as usize];
                let Some(RefVal::Arr(basev)) = &slots[*base as usize] else {
                    panic!("Region base slot not an array");
                };
                let mut o = basev.clone();
                let sv = resolve(prog, &slots, state_arrays, params, t, src);
                {
                    let mut sub = o.slice_each_axis_mut(|ax| {
                        let d = ax.axis.index();
                        Slice::from(spec.dest_lo[d]..spec.dest_lo[d] + spec.shape[d])
                    });
                    match &sv {
                        RefVal::Scalar(s) => sub.fill(*s),
                        RefVal::Arr(a) => {
                            assert_eq!(a.shape(), &spec.shape[..], "Region source shape");
                            sub.assign(a);
                        }
                    }
                }
                slots[*out as usize] = Some(RefVal::Arr(o));
            }
            Instr::Assemble { table, out } => {
                let desc = &prog.tables.slots[*out as usize];
                let mut o = ArrayD::<f64>::zeros(IxDyn(&desc.shape));
                for (src, region) in &prog.tables.assemblies[*table as usize].parts {
                    let spec = &prog.tables.regions[*region as usize];
                    let sv = resolve(prog, &slots, state_arrays, params, t, src);
                    let mut sub = o.slice_each_axis_mut(|ax| {
                        let d = ax.axis.index();
                        Slice::from(spec.dest_lo[d]..spec.dest_lo[d] + spec.shape[d])
                    });
                    match &sv {
                        RefVal::Scalar(s) => sub.fill(*s),
                        RefVal::Arr(a) => {
                            assert_eq!(a.shape(), &spec.shape[..], "Assemble source shape");
                            sub.assign(a);
                        }
                    }
                }
                slots[*out as usize] = Some(RefVal::Arr(o));
            }
            Instr::ConstArray { data, out } => {
                let d = &prog.tables.const_data[*data as usize];
                let arr = ArrayD::from_shape_vec(IxDyn(&d.shape[..]), d.values.to_vec())
                    .expect("ConstArray payload matches its shape");
                slots[*out as usize] = Some(RefVal::Arr(arr));
            }
            Instr::LoadForcing {
                forcing,
                quiet,
                out,
            } => {
                let fr = &prog.forcings[*forcing as usize];
                let mut buf = vec![0.0f64; forcing_len(fr)];
                load_forcing(
                    fr,
                    &compiled.forcing.borrow(),
                    &compiled.declared_names,
                    prog.col_major,
                    *quiet,
                    &mut buf,
                );
                let shape: Vec<usize> = if prog.col_major {
                    fr.shape.iter().rev().copied().collect()
                } else {
                    fr.shape.to_vec()
                };
                slots[*out as usize] = Some(if fr.shape.is_empty() {
                    RefVal::Scalar(buf[0])
                } else {
                    RefVal::Arr(
                        ArrayD::from_shape_vec(IxDyn(&shape), buf)
                            .expect("a forcing load fills its whole box"),
                    )
                });
            }
            // The reference counts every entry, whatever the window holds.
            Instr::Count {
                rel,
                axis,
                lo,
                n,
                sorted: _,
                x,
                out,
            } => {
                let av = resolve_src(prog, &slots, state_arrays, axis);
                assert_eq!(av.ndim(), 1, "Count axis rank");
                let win: Vec<f64> = av
                    .iter()
                    .skip(*lo as usize)
                    .take(*n as usize)
                    .copied()
                    .collect();
                assert_eq!(win.len(), *n as usize, "Count window");
                let count = |q: f64| win.iter().filter(|&&a| rel.holds(a, q)).count() as f64;
                let xv = resolve(prog, &slots, state_arrays, params, t, x);
                let desc = &prog.tables.slots[*out as usize];
                let v = if desc.scalar {
                    let RefVal::Scalar(q) = xv else {
                        panic!("scalar Count with an array query");
                    };
                    RefVal::Scalar(count(q))
                } else {
                    let shape: Vec<usize> = desc.shape.to_vec();
                    RefVal::Arr(to_shape(&xv, &shape).mapv(count))
                };
                slots[*out as usize] = Some(v);
            }
            Instr::Reduce {
                op,
                init,
                src,
                axes,
                reverse,
                src_shape,
                out,
            } => {
                let f = binary_kernel_of(*op);
                let sv = resolve_src(prog, &slots, state_arrays, src);
                assert_eq!(sv.shape(), &src_shape[..], "Reduce source box");
                let desc = &prog.tables.slots[*out as usize];
                let mut acc = ArrayD::<f64>::from_elem(IxDyn(&desc.shape[..]), *init);
                let keep: Vec<usize> = (0..sv.ndim())
                    .filter(|d| !axes.contains(&(*d as u8)))
                    .collect();
                // `indexed_iter` walks a standard-layout array in row-major
                // order — the order the `Instr::Reduce` contract fixes.
                let sv = if sv.is_standard_layout() {
                    sv
                } else {
                    sv.as_standard_layout().to_owned()
                };
                let mut dst_idx: Vec<usize> = vec![0; keep.len()];
                // A reverse fold walks its one folded axis from the end.
                let sv = if *reverse {
                    let mut r = sv;
                    r.invert_axis(ndarray::Axis(axes[0] as usize));
                    r.as_standard_layout().to_owned()
                } else {
                    sv
                };
                // Axes in another visiting order than the source's: the folded
                // ones in that order, outside the kept ones.
                let walk: Vec<usize> = if axes.is_sorted() {
                    (0..sv.ndim()).collect()
                } else {
                    axes.iter()
                        .map(|&a| a as usize)
                        .chain(keep.iter().copied())
                        .collect()
                };
                let at: Vec<usize> = keep
                    .iter()
                    .map(|d| walk.iter().position(|w| w == d).expect("every axis"))
                    .collect();
                for (idx, &x) in sv.view().permuted_axes(IxDyn(&walk)).indexed_iter() {
                    for (j, &d) in at.iter().enumerate() {
                        dst_idx[j] = idx[d];
                    }
                    let a = &mut acc[IxDyn(&dst_idx)];
                    *a = f(*a, x);
                }
                let val = if desc.scalar {
                    RefVal::Scalar(acc[IxDyn(&[])])
                } else {
                    RefVal::Arr(acc)
                };
                slots[*out as usize] = Some(val);
            }
            Instr::Scan {
                op,
                init,
                src,
                axis,
                inclusive,
                reverse,
                src_shape,
                out,
            } => {
                let f = binary_kernel_of(*op);
                let sv = resolve_src(prog, &slots, state_arrays, src);
                assert_eq!(sv.shape(), &src_shape[..], "Scan source box");
                let ax = Axis(*axis as usize);
                let mut o = ArrayD::<f64>::zeros(IxDyn(&src_shape[..]));
                // One lane per position of the other axes, swept ascending
                // (descending when reverse) — `run_prefix_scan`'s loop,
                // written out.
                for (mut ol, sl) in o.lanes_mut(ax).into_iter().zip(sv.lanes(ax)) {
                    let mut acc = *init;
                    let steps: Box<dyn Iterator<Item = (&mut f64, &f64)>> = if *reverse {
                        Box::new(ol.iter_mut().rev().zip(sl.iter().rev()))
                    } else {
                        Box::new(ol.iter_mut().zip(sl.iter()))
                    };
                    for (y, &x) in steps {
                        if *inclusive {
                            acc = f(acc, x);
                            *y = acc;
                        } else {
                            *y = acc;
                            acc = f(acc, x);
                        }
                    }
                }
                slots[*out as usize] = Some(RefVal::Arr(o));
            }
            Instr::IndexGather {
                src,
                idx,
                spec,
                out,
            } => {
                let spec = &prog.tables.index_gathers[*spec as usize];
                let sv = resolve_src(prog, &slots, state_arrays, src);
                assert_eq!(sv.shape(), &spec.src_shape[..], "IndexGather source box");
                let iv = resolve(prog, &slots, state_arrays, params, t, idx);
                let iv = to_shape(&iv, &spec.shape);
                let o = index_gather(spec, sv.view(), iv.view());
                slots[*out as usize] = Some(if prog.tables.slots[*out as usize].scalar {
                    RefVal::Scalar(o[IxDyn(&[])])
                } else {
                    RefVal::Arr(o)
                });
            }
            Instr::TableSum {
                x,
                src,
                idx,
                spec,
                out,
            } => {
                let sum = &prog.tables.table_sums[*spec as usize];
                let gather = &prog.tables.index_gathers[sum.gather as usize];
                let xv = resolve_src(prog, &slots, state_arrays, x);
                let xv = exec_gather(&prog.tables.plans[sum.plan as usize], xv.view());
                let sv = resolve_src(prog, &slots, state_arrays, src);
                let iv = resolve(prog, &slots, state_arrays, params, t, idx);
                let iv = to_shape(&iv, &gather.shape);
                let read = index_gather(gather, sv.view(), iv.view());
                let kept: Vec<usize> = (0..gather.shape.len())
                    .filter(|a| !sum.axes.contains(&(*a as u8)))
                    .collect();
                // The folded axes in their visiting order.
                let folded: Vec<usize> = sum.axes.iter().map(|&a| a as usize).collect();
                let extents: Vec<usize> = folded.iter().map(|&a| gather.shape[a]).collect();
                let desc = &prog.tables.slots[*out as usize];
                let mul = binary_kernel_of(BinCode::Mul);
                let add = binary_kernel_of(BinCode::Add);
                let mut acc = ArrayD::<f64>::from_elem(IxDyn(&desc.shape[..]), sum.init);
                let mut at = vec![0; gather.shape.len()];
                for (cell, y) in acc.indexed_iter_mut() {
                    for (&a, &p) in kept.iter().zip(ndarray::Dimension::slice(&cell)) {
                        at[a] = p;
                    }
                    for term in ndarray::indices(&extents[..]) {
                        for (&a, &p) in folded.iter().zip(ndarray::Dimension::slice(&term)) {
                            at[a] = p;
                        }
                        *y = add(*y, mul(xv[IxDyn(&at)], read[IxDyn(&at)]));
                    }
                }
                slots[*out as usize] = Some(RefVal::Arr(acc));
            }
            Instr::TableGather { src, table, out } => {
                let sv = resolve_src(prog, &slots, state_arrays, src);
                let tbl = &prog.tables.gather_tables[*table as usize];
                assert_eq!(sv.shape(), &tbl.src_shape[..], "TableGather source box");
                let flat: Vec<f64> = sv.iter().copied().collect();
                let vals: Vec<f64> = tbl
                    .pos
                    .iter()
                    .map(|&p| {
                        if p == GATHER_GHOST {
                            0.0
                        } else {
                            flat[p as usize]
                        }
                    })
                    .collect();
                let n = vals.len();
                let o = ArrayD::from_shape_vec(IxDyn(&[n]), vals).expect("1-D gather box");
                slots[*out as usize] = Some(RefVal::Arr(o));
            }
            Instr::SegReduce {
                op,
                init,
                src,
                mask,
                table,
                out,
            } => {
                let f = binary_kernel_of(*op);
                let terms = match slots[*src as usize].as_ref() {
                    Some(RefVal::Arr(a)) => a.iter().copied().collect::<Vec<f64>>(),
                    other => panic!("SegReduce source is not an array slot: {other:?}"),
                };
                let keep: Option<Vec<f64>> = mask.map(|m| match slots[m as usize].as_ref() {
                    Some(RefVal::Arr(a)) => a.iter().copied().collect(),
                    other => panic!("SegReduce mask is not an array slot: {other:?}"),
                });
                let SegTable { rows, lanes } = &prog.tables.seg_tables[*table as usize];
                let lanes = *lanes as usize;
                let mut cells = Vec::with_capacity((rows.len() - 1) * lanes);
                for c in 0..(rows.len() - 1) * lanes {
                    let mut acc = *init;
                    let (q, l) = (c / lanes, c % lanes);
                    for k in rows[q] as usize..rows[q + 1] as usize {
                        let k = k * lanes + l;
                        if keep.as_ref().is_none_or(|m| m[k] != 0.0) {
                            acc = f(acc, terms[k]);
                        }
                    }
                    cells.push(acc);
                }
                let desc = &prog.tables.slots[*out as usize];
                let val = if desc.scalar {
                    RefVal::Scalar(cells[0])
                } else {
                    RefVal::Arr(
                        ArrayD::from_shape_vec(IxDyn(&desc.shape[..]), cells)
                            .expect("SegReduce output box"),
                    )
                };
                slots[*out as usize] = Some(val);
            }
            Instr::Reshape { src, out } => {
                let sv = resolve_src(prog, &slots, state_arrays, src);
                let desc = &prog.tables.slots[*out as usize];
                // `iter()` is the logical row-major walk.
                let flat: Vec<f64> = sv.iter().copied().collect();
                let arr = ArrayD::from_shape_vec(IxDyn(&desc.shape[..]), flat)
                    .expect("Reshape keeps the element count");
                slots[*out as usize] = Some(RefVal::Arr(arr));
            }
            Instr::CheckForcing { forcing } => check_forcing(
                &prog.forcings[*forcing as usize],
                &compiled.forcing.borrow(),
                &compiled.declared_names,
            ),
            Instr::Fault { fault } => {
                let (rule, key) = &prog.tables.fault_order[*fault as usize];
                crate::simulate_array::eval::latch_ordered_fault(*rule, key, || {
                    prog.tables.faults[*fault as usize].clone()
                });
            }
            Instr::DataGather { src, spec, out, .. } => {
                let spec = &prog.tables.data_gathers[*spec as usize];
                let sv = resolve_src(prog, &slots, state_arrays, src);
                assert_eq!(sv.shape(), &spec.src_shape[..], "DataGather source box");
                // Every subscript at the output box, row-major.
                let subs: Vec<Vec<f64>> = spec
                    .subs
                    .iter()
                    .map(|o| {
                        let v = resolve(prog, &slots, state_arrays, params, t, o);
                        to_shape(&v, &spec.shape).iter().copied().collect()
                    })
                    .collect();
                let flat: Vec<f64> = sv.iter().copied().collect();
                let vals: Vec<f64> = (0..spec.shape.iter().product::<usize>())
                    .map(|k| match spec.at(|d| subs[d][k]) {
                        DataAt::Elem(p) => flat[p],
                        DataAt::Ghost => 0.0,
                        DataAt::Fault { .. } => f64::NAN,
                    })
                    .collect();
                if let (Some((key, msg)), Some(order)) =
                    (spec.first_fault(|d, k| subs[d][k]), &spec.order)
                {
                    crate::simulate_array::eval::latch_ordered_fault(order.rule, &key, || msg);
                }
                let val = if prog.tables.slots[*out as usize].scalar {
                    RefVal::Scalar(vals[0])
                } else {
                    RefVal::Arr(
                        ArrayD::from_shape_vec(IxDyn(&spec.shape[..]), vals)
                            .expect("DataGather output box"),
                    )
                };
                slots[*out as usize] = Some(val);
            }
            Instr::FaultScan { spec } => {
                let scan = &prog.tables.fault_scans[*spec as usize];
                let cond = |op: &Operand, at: Option<(&[usize], &[usize])>| match (op, at) {
                    (Operand::Const(d), Some((shape, cell))) => {
                        prog.tables.const_data[*d as usize].values
                            [super::ir::slab_flat(shape, cell, prog.col_major)]
                    }
                    (Operand::Slot(s), Some((shape, cell))) => {
                        let Some(RefVal::Arr(a)) = &slots[*s as usize] else {
                            panic!("an array condition reads an array slot");
                        };
                        // The array's own walk is the slab order: `k` is
                        // its row-major position, read in O(rank).
                        let k = super::ir::slab_flat(shape, cell, prog.col_major);
                        match a.as_slice() {
                            Some(s) => s[k],
                            None => {
                                let mut idx = vec![0usize; a.ndim()];
                                let mut rest = k;
                                for (i, &n) in idx.iter_mut().zip(a.shape()).rev() {
                                    *i = rest % n;
                                    rest /= n;
                                }
                                assert_eq!(rest, 0, "the cell is in the box");
                                a[IxDyn(&idx)]
                            }
                        }
                    }
                    _ => match resolve(prog, &slots, state_arrays, params, t, op) {
                        RefVal::Scalar(v) => v,
                        RefVal::Arr(_) => panic!("a scalar condition reads a scalar"),
                    },
                };
                let missed = |s: SlotId| match &slots[s as usize] {
                    Some(RefVal::Arr(a)) => a.iter().any(|v| v.is_nan()),
                    Some(RefVal::Scalar(v)) => v.is_nan(),
                    // Its branch was not taken.
                    None => false,
                };
                let first = scan.first(&prog.tables.faults, cond, missed);
                if let Some((key, msg)) = first {
                    crate::simulate_array::eval::latch_ordered_fault(scan.rule, &key, || msg);
                }
            }
            Instr::Sweep { spec } => {
                let sw = &prog.tables.sweeps[*spec as usize];
                assert!(sweep.is_none(), "recurrence sweeps do not nest");
                if sw.n_cells() == 0 {
                    pc += 1 + sw.body_len as usize;
                    continue;
                }
                slots[sw.out as usize] = Some(RefVal::Arr(ArrayD::from_elem(
                    IxDyn(&prog.tables.slots[sw.out as usize].shape),
                    f64::NAN,
                )));
                let cell = vec![0usize; sw.shape.len()];
                for &c in &sw.coords {
                    slots[c as usize] = Some(RefVal::Scalar(1.0));
                }
                sweep = Some((pc, cell));
            }
            Instr::ScalarRead { src, spec, out } => {
                let sp = &prog.tables.scalar_reads[*spec as usize];
                let sv = resolve_src(prog, &slots, state_arrays, src);
                let sv = if prog.col_major {
                    sv.view().reversed_axes()
                } else {
                    sv.view()
                };
                let raw: Vec<i64> = sp
                    .subs
                    .iter()
                    .map(
                        |o| match resolve(prog, &slots, state_arrays, params, t, o) {
                            RefVal::Scalar(x) => subscript_of(x),
                            RefVal::Arr(_) => panic!("a run-time subscript is a scalar"),
                        },
                    )
                    .collect();
                let cur = sweep.as_ref().map_or(&[][..], |(_, c)| &c[..]);
                let v = match sp.resolve(&raw, sv.shape(), &prog.tables.sweeps, cur) {
                    ScalarReadAt::Elem(ix) => {
                        let x = sv[IxDyn(&ix)];
                        if matches!(sp.kind, ScalarReadKind::SelfRead { .. }) {
                            crate::precision::active().round(x)
                        } else {
                            x
                        }
                    }
                    ScalarReadAt::Ghost => 0.0,
                    ScalarReadAt::Fault(msg) => {
                        crate::simulate_array::eval::latch_gather_fault(msg);
                        f64::NAN
                    }
                };
                slots[*out as usize] = Some(RefVal::Scalar(v));
            }
            Instr::JmpIfZero {
                cond,
                n_true,
                n_false,
            } => {
                let cv = resolve(prog, &slots, state_arrays, params, t, cond);
                let RefVal::Scalar(c) = cv else {
                    panic!("JmpIfZero with an array condition");
                };
                if c != 0.0 {
                    // Execute the true region, then skip the false one.
                    pending.push((pc + 1 + *n_true as usize, *n_false as usize));
                } else {
                    pc += *n_true as usize; // skip straight to the false region
                }
            }
            Instr::Export { slot, export } => {
                let name = prog.exports[*export as usize].0.clone();
                let v = slots[*slot as usize]
                    .as_ref()
                    .expect("exported slot is defined");
                let arr = match v {
                    RefVal::Scalar(s) => ArrayD::from_elem(IxDyn(&[]), *s),
                    RefVal::Arr(a) if prog.col_major => {
                        a.view().reversed_axes().as_standard_layout().into_owned()
                    }
                    RefVal::Arr(a) => a.clone(),
                };
                obs.insert(name, arr);
            }
            Instr::Fused { spec } => {
                // Straightforward per-element interpretation of the fused
                // micro-program (independent of the fast executor's chunked
                // strip-mining), pinning the fusion pass itself. Micro-op
                // scalar semantics come from the shared `eval_micro_op`;
                // operand access here stays bounds-checked slices, so an
                // out-of-range run offset panics instead of reading UB.
                let fs = &prog.fused[*spec as usize];
                // A pre-reduction runs first, whole: the instruction it was,
                // each cell folded over the leading positions in order.
                if let Some(p) = &fs.pre {
                    let src = resolve_src(prog, &slots, state_arrays, &p.src);
                    let flat: Vec<f64> = src.iter().copied().collect();
                    let f = binary_kernel_of(p.op);
                    let cells: Vec<f64> = (0..p.n_inner)
                        .map(|c| (0..p.rows).fold(p.init, |acc, r| f(acc, flat[r * p.n_inner + c])))
                        .collect();
                    let desc = &prog.tables.slots[p.out as usize];
                    slots[p.out as usize] = Some(RefVal::Arr(
                        ArrayD::from_shape_vec(IxDyn(&desc.shape[..]), cells)
                            .expect("the pre-reduction's box"),
                    ));
                }
                let svals: Vec<f64> = fs
                    .scalars
                    .iter()
                    .map(
                        |op| match resolve(prog, &slots, state_arrays, params, t, op) {
                            RefVal::Scalar(s) => s,
                            RefVal::Arr(a) if a.ndim() == 0 => a[IxDyn(&[])],
                            other => panic!("fused scalar operand is {other:?}"),
                        },
                    )
                    .collect();
                let in_arrs: Vec<ArrayD<f64>> = fs
                    .inputs
                    .iter()
                    .map(|inp| {
                        let a = resolve_src(prog, &slots, state_arrays, &inp.src);
                        assert_eq!(a.shape(), &inp.src_shape[..], "fused input box");
                        if a.is_standard_layout() {
                            a
                        } else {
                            a.as_standard_layout().to_owned()
                        }
                    })
                    .collect();
                let flats: Vec<&[f64]> = in_arrs
                    .iter()
                    .map(|a| a.as_slice().expect("standard layout"))
                    .collect();
                let n = fs.n_elems();
                let mut regs = vec![0.0f64; fs.n_regs as usize];
                let mut outs: Vec<Vec<f64>> = fs.outputs.iter().map(|_| vec![0.0; n]).collect();
                let mut acc: Vec<f64> = fs
                    .reduce
                    .as_ref()
                    .map_or_else(Vec::new, |r| vec![r.init; r.n_inner]);
                let n_scans: usize = fs
                    .micro
                    .iter()
                    .map(|m| match m {
                        MicroOp::Scan { post, .. } => *post as usize,
                        _ => 0,
                    })
                    .sum();
                let mut carries = vec![0.0f64; n_scans];
                let mut covered = 0usize;
                // Box order, or, for a group with a reverse scan, its rows
                // from the last, each row in box order.
                let runs = fs.schedule.expanded();
                let mut order: Vec<(usize, usize)> = runs
                    .iter()
                    .enumerate()
                    .flat_map(|(ri, run)| (0..run.len as usize).map(move |k| (ri, k)))
                    .collect();
                if let Some((_, len)) = fs.rows_reversed() {
                    let at = |&(ri, k): &(usize, usize)| runs[ri].out_off as usize + k;
                    order.sort_by_key(|e| (std::cmp::Reverse(at(e) / len), at(e)));
                }
                for (ri, k) in order {
                    let run = &runs[ri];
                    {
                        let at = run.out_off as usize + k;
                        let get = |m: &MRef, regs: &[f64]| -> f64 {
                            match m {
                                MRef::Reg(r) => regs[*r as usize],
                                MRef::Scal(i) => svals[*i as usize],
                                MRef::In(i) => {
                                    let inp = &fs.inputs[*i as usize];
                                    match inp.shifted_ix {
                                        None if inp.gather.is_some() => {
                                            let g = inp.gather.as_deref().expect("a chunk gather");
                                            match g.src_offset(at) {
                                                Some(o) => flats[*i as usize][o as usize],
                                                None => 0.0,
                                            }
                                        }
                                        None => match inp.index {
                                            Some(fi) => {
                                                match data_subscript(
                                                    flats[fi.by as usize][at],
                                                    fi.n,
                                                ) {
                                                    Some(p) => flats[*i as usize][fi.at(p, at)],
                                                    None => 0.0,
                                                }
                                            }
                                            None => flats[*i as usize][at],
                                        },
                                        Some(s) => {
                                            let o = run.in_off[s as usize];
                                            if o == GHOST_OFF {
                                                0.0
                                            } else {
                                                flats[*i as usize]
                                                    [(o + k as i64 * inp.elem_stride) as usize]
                                            }
                                        }
                                    }
                                }
                            }
                        };
                        let load = |src: GroupIx, v: f64| -> f64 {
                            let fi = fs.inputs[src as usize]
                                .index
                                .expect("a Load reads a folded index gather");
                            match data_subscript(v, fi.n) {
                                Some(p) => flats[src as usize][fi.at(p, at)],
                                None => 0.0,
                            }
                        };
                        for op in &fs.micro {
                            eval_micro_op(op, &mut regs, at, &mut carries, get, load);
                        }
                        for (oi, &(reg, _)) in fs.outputs.iter().enumerate() {
                            outs[oi][at] = regs[reg as usize];
                        }
                        if let Some(r) = &fs.reduce {
                            let a = &mut acc[r.cell(at)];
                            *a = binary_kernel_of(r.op)(*a, regs[r.reg as usize]);
                        }
                    }
                    covered += 1;
                }
                assert_eq!(covered, n, "run schedule tiles the box");
                if let Some(r) = &fs.reduce {
                    let desc = &prog.tables.slots[r.out as usize];
                    slots[r.out as usize] = Some(if desc.scalar {
                        RefVal::Scalar(acc[0])
                    } else {
                        RefVal::Arr(
                            ArrayD::from_shape_vec(IxDyn(&desc.shape), acc)
                                .expect("reduction output shape"),
                        )
                    });
                }
                for (ovals, &(_, slot)) in outs.into_iter().zip(fs.outputs.iter()) {
                    let desc = &prog.tables.slots[slot as usize];
                    let arr =
                        ArrayD::from_shape_vec(IxDyn(&desc.shape), ovals).expect("output shape");
                    slots[slot as usize] = Some(RefVal::Arr(arr));
                }
            }
            Instr::Call { call, out } => {
                // The function's state variables are the array arguments, its
                // parameters the scalar ones, in order.
                let spec = &prog.tables.calls[*call as usize];
                let f = &prog.funcs[spec.func as usize];
                let mut args: ArrMap = ArrMap::default();
                for (sv, src) in f.state_vars.iter().zip(&spec.arrays) {
                    args.insert(
                        sv.name.clone(),
                        resolve_src(prog, &slots, state_arrays, src),
                    );
                }
                let fparams: Vec<f64> = spec
                    .scalars
                    .iter()
                    .map(
                        |o| match resolve(prog, &slots, state_arrays, params, t, o) {
                            RefVal::Scalar(v) => v,
                            other => panic!("a scalar argument is {other:?}"),
                        },
                    )
                    .collect();
                let run = run_program(f, compiled, &args, &fparams, t, &mut []);
                let result = f.exports[0].1;
                slots[*out as usize] = run.slots[result as usize].clone();
            }
            Instr::Lanes { spec } => {
                // Lane by lane through the shared micro-op semantics, each
                // input read through the reference resolver.
                let ls = &prog.lanes[*spec as usize];
                let scalar = |op: &Operand| match resolve(prog, &slots, state_arrays, params, t, op)
                {
                    RefVal::Scalar(v) => v,
                    RefVal::Arr(a) if a.ndim() == 0 => a[IxDyn(&[])],
                    other => panic!("lane operand is {other:?}"),
                };
                let svals: Vec<f64> = ls.scalars.iter().map(scalar).collect();
                // Scalar state by flat offset, so a lane's state read is one
                // lookup rather than a scan of every state.
                let scalar_states: std::collections::HashMap<usize, u32> = prog
                    .state_vars
                    .iter()
                    .enumerate()
                    .filter(|(_, sv)| sv.shape.is_empty())
                    .map(|(k, sv)| (sv.flat_offset, k as u32))
                    .collect();
                let mut regs = vec![0.0f64; ls.n_regs as usize];
                let mut published: Vec<(SlotId, f64)> = Vec::new();
                for l in 0..ls.lanes as usize {
                    let ins: Vec<f64> = ls
                        .inputs
                        .iter()
                        .map(|inp| {
                            let i = inp.ix.at(l);
                            scalar(&match inp.kind {
                                LaneKind::State => Operand::State(
                                    *scalar_states
                                        .get(&(i as usize))
                                        .expect("a lane reads a scalar state"),
                                ),
                                LaneKind::Param => Operand::Param(i),
                                LaneKind::Slot => Operand::Slot(i),
                            })
                        })
                        .collect();
                    let get = |m: &MRef, regs: &[f64]| match m {
                        MRef::Reg(r) => regs[*r as usize],
                        MRef::In(i) => ins[*i as usize],
                        MRef::Scal(i) => svals[*i as usize],
                    };
                    for op in &ls.micro {
                        // A lane program holds no scan, so no carries.
                        eval_micro_op(op, &mut regs, l, &mut [], get, |_, _| {
                            unreachable!("a lane program holds no load")
                        });
                    }
                    for w in &ls.writes {
                        let v = get(&w.src, &regs);
                        match &w.dst {
                            LaneDst::Dy(pos) => dy[pos.at(l) as usize] = v,
                            LaneDst::Slot(s) => published.push((*s, v)),
                        }
                    }
                }
                for (s, v) in published {
                    slots[s as usize] = Some(RefVal::Scalar(v));
                }
            }
            Instr::DyWrite { write } => {
                let w = &prog.tables.dy_writes[*write as usize];
                let v = slots[w.slot as usize]
                    .as_ref()
                    .expect("dy-write slot is defined");
                if let (Some(pos), RefVal::Arr(a)) = (&w.scatter, v) {
                    // `iter()` is the logical row-major walk.
                    for (&p, &x) in pos.iter().zip(a.iter()) {
                        dy[p] = x;
                    }
                    pc += 1;
                    continue;
                }
                match (w.scalar_flat, v) {
                    (Some(flat), RefVal::Scalar(s)) => dy[flat] = *s,
                    (Some(flat), RefVal::Arr(a)) if a.ndim() == 0 => dy[flat] = a[IxDyn(&[])],
                    (None, RefVal::Arr(a)) => {
                        // Back to logical axes for a column-major program.
                        let sv = &prog.state_vars[w.var as usize];
                        let logical = |v: &[usize]| -> Vec<usize> {
                            if prog.col_major {
                                v.iter().rev().copied().collect()
                            } else {
                                v.to_vec()
                            }
                        };
                        let mut origin = sv.origin.to_vec();
                        if prog.col_major {
                            origin.reverse();
                        }
                        let vs = VarShape {
                            shape: logical(&sv.shape),
                            origin,
                            flat_offset: sv.flat_offset,
                        };
                        let view = if prog.col_major {
                            a.view().reversed_axes()
                        } else {
                            a.view()
                        };
                        scatter_col_major_offset(view, dy, &vs, &logical(&w.dest_lo));
                    }
                    other => panic!("malformed DyWrite: {other:?}"),
                }
            }
        }
        pc += 1;
    }
    RefRun { slots, obs }
}

/// Resolve an operand to an owned value.
fn resolve(
    prog: &TapeProgram,
    slots: &[Option<RefVal>],
    state_arrays: &ArrMap,
    params: &[f64],
    t: f64,
    op: &Operand,
) -> RefVal {
    match op {
        Operand::Lit(v) => RefVal::Scalar(*v),
        Operand::Param(p) => RefVal::Scalar(params[*p as usize]),
        Operand::Time => RefVal::Scalar(t),
        Operand::Slot(s) => slots[*s as usize]
            .clone()
            .unwrap_or_else(|| panic!("read of undefined slot {s}")),
        Operand::State(ix) => {
            let name = &prog.state_vars[*ix as usize].name;
            let a = state_arrays.get(name).expect("state array present");
            if a.ndim() == 0 {
                RefVal::Scalar(a[IxDyn(&[])])
            } else {
                RefVal::Arr(a.clone())
            }
        }
        Operand::Const(d) => RefVal::Arr(const_array(prog, *d)),
    }
}

/// Constant payload `d` as an owned array over its box.
fn const_array(prog: &TapeProgram, d: u32) -> ArrayD<f64> {
    let d = &prog.tables.const_data[d as usize];
    ArrayD::from_shape_vec(IxDyn(&d.shape[..]), d.values.to_vec())
        .expect("a constant payload matches its shape")
}

/// Resolve a gather source to an owned array.
fn resolve_src(
    prog: &TapeProgram,
    slots: &[Option<RefVal>],
    state_arrays: &ArrMap,
    src: &SrcRef,
) -> ArrayD<f64> {
    match src {
        SrcRef::Slot(s) => match &slots[*s as usize] {
            Some(RefVal::Arr(a)) => a.clone(),
            other => panic!("gather source slot {s} is {other:?}"),
        },
        SrcRef::State(ix) => state_arrays[&prog.state_vars[*ix as usize].name].clone(),
        SrcRef::Const(d) => const_array(prog, *d),
    }
}

/// Broadcast a value to `shape`: a scalar fills it; an array matches it
/// exactly, or (a narrow build-time value, `super::narrow`) has the same
/// rank with extent 1 along the axes it is broadcast over.
fn to_shape(v: &RefVal, shape: &[usize]) -> ArrayD<f64> {
    match v {
        RefVal::Scalar(s) => ArrayD::from_elem(IxDyn(shape), *s),
        RefVal::Arr(a) if a.shape() == shape => a.clone(),
        RefVal::Arr(a) => {
            assert!(
                a.ndim() == shape.len()
                    && a.shape().iter().zip(shape).all(|(&n, &m)| n == m || n == 1),
                "operand shape {:?} read over {shape:?}",
                a.shape()
            );
            a.broadcast(IxDyn(shape)).expect("broadcastable").to_owned()
        }
    }
}

/// Execute one precompiled gather plan: the fixed selects, the axis
/// permutation and broadcast axes, then the per-axis segment copies over a
/// zero ghost fill.
fn exec_gather(plan: &GatherPlan, src: ArrayViewD<'_, f64>) -> ArrayD<f64> {
    assert_eq!(src.shape(), &plan.src_shape[..], "gather source shape");
    let out_ndim = plan.shape.len();
    let mut rv = src;
    for &(d, i0) in &plan.fixed_desc {
        rv = rv.index_axis_move(Axis(d), i0);
    }
    let mut rv = rv.permuted_axes(IxDyn(&plan.perm[..]));
    for a in 0..out_ndim {
        if !plan.mapped[a] {
            rv = rv.insert_axis(Axis(a));
        }
    }
    let bshape: Vec<usize> = (0..out_ndim)
        .map(|a| {
            if plan.mapped[a] {
                rv.shape()[a]
            } else {
                plan.shape[a]
            }
        })
        .collect();
    let rvb = rv.broadcast(IxDyn(&bshape)).expect("gather broadcast");
    let mut result = ArrayD::<f64>::zeros(IxDyn(&plan.shape));
    let mut pick = vec![0usize; out_ndim];
    loop {
        {
            let mut out_view = result.slice_each_axis_mut(|ax| {
                let d = ax.axis.index();
                let (o, l, _) = plan.segs[d][pick[d]];
                Slice::from(o..o + l)
            });
            let src_sub = rvb.slice_each_axis(|ax| {
                let d = ax.axis.index();
                let (_, l, s) = plan.segs[d][pick[d]];
                Slice::from(s..s + l)
            });
            out_view.assign(&src_sub);
        }
        let mut d = 0;
        let mut done = false;
        loop {
            if d == out_ndim {
                done = true;
                break;
            }
            pick[d] += 1;
            if pick[d] < plan.segs[d].len() {
                break;
            }
            pick[d] = 0;
            d += 1;
        }
        if done {
            break;
        }
    }
    result
}

// `eval_micro_op` is the shared single definition of micro-op scalar
// semantics, used by this reference executor and the production fast
// executor alike.

/// The reads of an [`Instr::IndexGather`] over its box.
fn index_gather(
    spec: &IndexGatherSpec,
    sv: ndarray::ArrayViewD<f64>,
    iv: ndarray::ArrayViewD<f64>,
) -> ArrayD<f64> {
    let mut o = ArrayD::<f64>::zeros(IxDyn(&spec.shape[..]));
    let mut at: Vec<usize> = vec![0; spec.axes.len()];
    for (pos, y) in o.indexed_iter_mut() {
        let pos = ndarray::Dimension::slice(&pos).to_vec();
        let pos = &pos[..];
        let mut ghost = false;
        for (d, ax) in spec.axes.iter().enumerate() {
            at[d] = match *ax {
                GatherAxis::Fixed(i) => i,
                GatherAxis::Affine { axis, off } => (pos[axis as usize] as i64 + off) as usize,
                GatherAxis::Data => match data_subscript(iv[IxDyn(pos)], sv.shape()[d]) {
                    Some(p) => p,
                    None => {
                        ghost = true;
                        0
                    }
                },
            };
        }
        *y = if ghost { 0.0 } else { sv[IxDyn(&at)] };
    }
    o
}
