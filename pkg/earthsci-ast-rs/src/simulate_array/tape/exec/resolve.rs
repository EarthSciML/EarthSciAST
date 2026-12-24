//! Operand resolution: turning an `Operand` / `SrcRef` into the scalar,
//! consumer-aligned strided view, or full source view a kernel consumes.
//!
//! Split from the kernels because this is where the two address spaces —
//! slab slots and the flat state vector — are unified; past this boundary the loops see only `(pointer, shape,
//! strides)` and never consult the program again.

use super::*;

// ---------------------------------------------------------------------------
// Operand resolution.
// ---------------------------------------------------------------------------

pub(super) use super::super::layout::{cm_strides, rm_strides};

/// One call's slab: its base pointer and length, with the slot layout that
/// addresses it.
///
/// Built once per call (or per plan phase) from the executor's slab, it is
/// the only way the executors reach slab memory: a slot's address comes from
/// [`Slab::slot`], a decoded offset's from [`Slab::at`], and a debug build
/// checks each against the slab's length. Hot kernels take a raw pointer
/// from the handle once per operand and index from it.
///
/// Copies of the handle share the slab; the executors' own discipline (one
/// thread per instruction outside a split, disjoint windows inside one, the
/// call plan's phases) is what keeps their accesses apart.
#[derive(Clone, Copy)]
pub(super) struct Slab<'a> {
    ptr: *mut f64,
    len: usize,
    slot_off: &'a [usize],
    /// The handle stands for the exclusive borrow of the slab it was made
    /// from.
    _slab: std::marker::PhantomData<&'a mut [f64]>,
}

impl<'a> Slab<'a> {
    /// The handle over `slab`, laid out by `slot_off`, for a program whose
    /// slots `slots` describes. Every slot a storage holds must lie in
    /// `slab`; a debug build checks it here.
    pub(super) fn new(slab: &'a mut [f64], slot_off: &'a [usize], slots: &[SlotDesc]) -> Self {
        debug_assert!(
            slot_off
                .iter()
                .zip(slots)
                .all(|(&o, d)| o == usize::MAX || o + d.elems() <= slab.len()),
            "a slot lies outside the slab"
        );
        Slab {
            ptr: slab.as_mut_ptr(),
            len: slab.len(),
            slot_off,
            _slab: std::marker::PhantomData,
        }
    }

    /// The current layout's slot offsets, for operand decoding.
    pub(super) fn offsets(&self) -> &'a [usize] {
        self.slot_off
    }

    /// Where slot `s` starts. A slot with no elements may start at the end of
    /// the slab.
    #[inline(always)]
    pub(super) fn slot(&self, s: SlotId) -> *mut f64 {
        let off = self.slot_off[s as usize];
        debug_assert!(off <= self.len, "slot {s} is not in the slab");
        self.ptr.wrapping_add(off)
    }

    /// Slot `s`'s offset in the slab, for a decoded form that keeps it.
    #[inline(always)]
    pub(super) fn off(&self, s: SlotId) -> usize {
        self.slot_off[s as usize]
    }

    /// Where slab offset `off` (one a decoded form holds) is.
    #[inline(always)]
    pub(super) fn at(&self, off: usize) -> *mut f64 {
        debug_assert!(off <= self.len, "offset {off} is not in the slab");
        self.ptr.wrapping_add(off)
    }

    /// Slot `s`'s first element.
    ///
    /// # Safety
    /// No other thread may be writing it.
    #[inline(always)]
    pub(super) unsafe fn read(&self, s: SlotId) -> f64 {
        // SAFETY: `new` checked the slot lies in the slab; the caller rules
        // out a concurrent write.
        unsafe { *self.slot(s) }
    }

    /// Store `v` as slot `s`'s first element.
    ///
    /// # Safety
    /// No other thread may be reading or writing it.
    #[inline(always)]
    pub(super) unsafe fn write(&self, s: SlotId, v: f64) {
        // SAFETY: as for `read`.
        unsafe { *self.slot(s) = v }
    }

    /// Slot `s`'s first `n` elements.
    ///
    /// # Safety
    /// They lie in the slot, and no other thread may be writing them while
    /// the slice lives.
    #[inline(always)]
    pub(super) unsafe fn slot_slice(&self, s: SlotId, n: usize) -> &'a [f64] {
        let p = self.slot(s);
        debug_assert!(self.slot_off[s as usize] + n <= self.len);
        // SAFETY: the caller's contract.
        unsafe { std::slice::from_raw_parts(p, n) }
    }
}

/// Every read of the state runs through a variable the lowering marked read
/// ([`crate::simulate_array::tape::ir::StateRef::read`]): the executor mirrors,
/// and [`crate::RhsProgram::state_reads`] reports, only those, so a read of an
/// unmarked one would see a stale or absent value. Checked in debug builds.
#[inline(always)]
pub(super) fn debug_assert_state_read(prog: &TapeProgram, ix: u32) {
    debug_assert!(
        prog.is_function || prog.state_vars[ix as usize].read,
        "state variable `{}` read but not marked read by the lowering",
        prog.state_vars[ix as usize].name
    );
}

/// Where state variable `ix`'s block starts in the layout the program reads
/// it in: the row-major mirror for a mirrored variable, else the caller's
/// state in place (a column-major program's reversed box, or a variable whose
/// two layouts are the same walk). Either way it is row-major over the
/// program's `state_vars[ix].shape`.
pub(super) fn state_ptr(env: &Env, ix: u32) -> *const f64 {
    // A function's state variable is the running call's array argument,
    // already the caller's row-major view.
    if env.prog.is_function {
        return env.arrays[ix as usize];
    }
    let sv = &env.prog.state_vars[ix as usize];
    debug_assert_state_read(env.prog, ix);
    match env.mirror[ix as usize] {
        super::NOT_MIRRORED => {
            debug_assert!(
                sv.flat_offset <= env.state.len(),
                "state block outside the state"
            );
            env.state.as_ptr().wrapping_add(sv.flat_offset)
        }
        off => {
            debug_assert!(off <= env.state_rm.len(), "mirror block outside the mirror");
            env.state_rm.as_ptr().wrapping_add(off)
        }
    }
}

/// A resolved operand for the elementwise kernels: a scalar value, or an
/// array view whose strides are aligned to the CONSUMER's logical shape.
pub(super) enum Rv {
    S(f64),
    V { ptr: *const f64, strides: DimI },
}

/// A resolved gather/load source: pointer + its OWN shape and strides,
/// borrowed from the program and its prepared tables, so resolving one
/// copies nothing.
pub(super) struct SrcView<'a> {
    pub(super) ptr: *const f64,
    pub(super) shape: &'a [usize],
    pub(super) strides: &'a [i64],
}

/// Resolve an operand to a scalar. Panics on an array operand — the lowering
/// only feeds scalars where a scalar is consumed.
pub(super) fn resolve_scalar(op: &Operand, env: &Env, slab: Slab) -> f64 {
    match op {
        Operand::Lit(v) => *v,
        Operand::Param(p) => env.params[*p as usize],
        Operand::Time => env.t,
        Operand::Slot(s) => {
            debug_assert!(
                env.prog.tables.slots[*s as usize].scalar,
                "scalar read of array slot"
            );
            // SAFETY: an instruction's operand is not written while it runs.
            unsafe { slab.read(*s) }
        }
        Operand::State(ix) => {
            let sv = &env.prog.state_vars[*ix as usize];
            debug_assert_state_read(env.prog, *ix);
            debug_assert!(sv.shape.is_empty(), "scalar read of array state");
            env.state[sv.flat_offset]
        }
        Operand::Const(_) => unreachable!("a constant table is never a scalar"),
    }
}

/// Resolve an operand against a consumer box `shape` (the out slot's shape).
pub(super) fn resolve_rv(op: &Operand, shape: &[usize], env: &Env, slab: Slab) -> Rv {
    match op {
        Operand::Lit(v) => Rv::S(*v),
        Operand::Param(p) => Rv::S(env.params[*p as usize]),
        Operand::Time => Rv::S(env.t),
        Operand::Slot(s) => {
            let desc = &env.prog.tables.slots[*s as usize];
            if desc.scalar {
                // SAFETY: an instruction's operand is not written while it
                // runs.
                Rv::S(unsafe { slab.read(*s) })
            } else {
                if desc.shape[..] == *shape {
                    Rv::V {
                        ptr: slab.slot(*s),
                        strides: env.prep.slot_rm[*s as usize].clone(),
                    }
                } else {
                    // A narrow build-time value (`tape::narrow`): the same
                    // rank, extent 1 along the axes it is broadcast over,
                    // read there with stride 0.
                    Rv::V {
                        ptr: slab.slot(*s),
                        strides: bcast_strides(&desc.shape, shape),
                    }
                }
            }
        }
        Operand::State(ix) => {
            let sv = &env.prog.state_vars[*ix as usize];
            debug_assert_state_read(env.prog, *ix);
            if sv.shape.is_empty() {
                Rv::S(env.state[sv.flat_offset])
            } else {
                debug_assert_eq!(&sv.shape[..], shape, "state box mismatch");
                Rv::V {
                    ptr: state_ptr(env, *ix),
                    strides: env.prep.state_rm[*ix as usize].clone(),
                }
            }
        }
        Operand::Const(d) => {
            let cd = &env.prog.tables.const_data[*d as usize];
            Rv::V {
                ptr: cd.values.as_ptr(),
                strides: if cd.shape[..] == *shape {
                    env.prep.const_rm[*d as usize].clone()
                } else {
                    // A narrow payload (`tape::narrow`), as for a slot.
                    bcast_strides(&cd.shape, shape)
                },
            }
        }
    }
}

/// Row-major strides of a `src` box read over the consumer box `shape`:
/// the same rank, each extent equal to the consumer's or 1, an extent-1 axis
/// read with stride 0.
pub(super) fn bcast_strides(src: &[usize], shape: &[usize]) -> DimI {
    assert!(
        src.len() == shape.len() && src.iter().zip(shape).all(|(&a, &b)| a == b || a == 1),
        "slot box mismatch: an operand of shape {src:?} is read over the box {shape:?}; \
         a narrow build-time value (`tape::narrow`) has the box's rank and, along each \
         axis, the box's extent or 1"
    );
    let mut st = rm_strides(src);
    for (a, (&n, &m)) in src.iter().zip(shape).enumerate() {
        if n == 1 && m != 1 {
            st[a] = 0;
        }
    }
    st
}

/// A gather/load source's base pointer and its own shape, without the
/// stride vector [`resolve_src`] builds: what a scalar read needs.
#[inline]
pub(super) fn src_base<'a>(src: &SrcRef, env: &'a Env, slab: Slab) -> (*const f64, &'a [usize]) {
    match src {
        SrcRef::Slot(s) => (
            slab.slot(*s) as *const f64,
            &env.prog.tables.slots[*s as usize].shape[..],
        ),
        SrcRef::State(ix) => (
            state_ptr(env, *ix),
            &env.prog.state_vars[*ix as usize].shape[..],
        ),
        SrcRef::Const(d) => {
            let cd = &env.prog.tables.const_data[*d as usize];
            (cd.values.as_ptr(), &cd.shape[..])
        }
    }
}

/// Resolve a gather/load-elem source to its own full view.
pub(super) fn resolve_src<'a>(src: &SrcRef, env: &Env<'a>, slab: Slab) -> SrcView<'a> {
    match src {
        SrcRef::Slot(s) => {
            let desc = &env.prog.tables.slots[*s as usize];
            SrcView {
                ptr: slab.slot(*s),
                shape: &desc.shape,
                strides: &env.prep.slot_rm[*s as usize],
            }
        }
        SrcRef::State(ix) => {
            let sv = &env.prog.state_vars[*ix as usize];
            SrcView {
                ptr: state_ptr(env, *ix),
                shape: &sv.shape,
                strides: &env.prep.state_rm[*ix as usize],
            }
        }
        SrcRef::Const(d) => {
            let cd = &env.prog.tables.const_data[*d as usize];
            SrcView {
                ptr: cd.values.as_ptr(),
                shape: &cd.shape,
                strides: &env.prep.const_rm[*d as usize],
            }
        }
    }
}
