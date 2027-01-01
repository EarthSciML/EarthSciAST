//! The inputs and errors of a program evaluation (API_SPEC §5.8): forcing
//! sets, the parameter and state layouts, and [`RhsError`].

use super::RhsProgram;
use crate::precision::Precision;
use crate::provider::{ProviderError, check_provider_shape};
use ndarray::ArrayD;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

/// Why a program evaluation (`eval_into`) failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RhsError {
    /// A binary32 call supplied a binary64 state slot.
    StatePrecision {
        variable: String,
        declared: crate::precision::Precision,
    },
    /// A fail-closed evaluation fault (CONFORMANCE_SPEC §5.5.5, §5.23): `code`
    /// is its `E_TREEWALK_*` code. `du` is unspecified.
    Fault { code: &'static str, message: String },
    /// A buffer of the wrong length: `what` names the argument, `expected`
    /// and `got` are lengths (or, for a forcing set's buffer list, slot
    /// counts).
    Shape {
        what: &'static str,
        expected: usize,
        got: usize,
    },
    /// A workspace or lane inputs passed to a program other than the one that
    /// made them (`what` names which). A program `select`ed, tiled or laned
    /// from another is a different program; a clone is the same one.
    ForeignProgram { what: &'static str },
    /// A forcing set built for other forcing slots than the program's;
    /// `detail` says where the two slot lists first differ.
    ForcingSignature { detail: String },
    /// A forcing-slot index past the end of a set of `slots` slots.
    SlotIndex { slot: usize, slots: usize },
    /// [`ForcingSet::refill`] on a set that has a clone (`slot` is `None`), or
    /// whose buffer of `slot` has another owner. Nothing was written.
    ForcingShared { slot: Option<usize> },
    /// Lane inputs that hold no successful gather: never gathered, or the
    /// last gather failed.
    NotGathered,
    /// A lane-program call whose lanes are at different times, where an
    /// observed that depends on `t` has no lane form; `detail` says which
    /// and why. The lane program evaluates a batch whose lanes' times are
    /// all equal.
    MixedTimes { detail: String },
    /// `p` gives `parameter` another value than the one the program was built
    /// with, and the build used that value: a join's key column or `overlap`
    /// envelope factor reads it, or a derived index set was sized with it. A
    /// new value needs a new Problem. `detail` gives the two values.
    FixedParameter { parameter: String, detail: String },
    /// The runtime a compiled program runs on failed to evaluate the call
    /// (under `xla`: the execution, the result's size, or the copy back to
    /// the host). No fault of the model; `du` is unspecified. `compiler` is
    /// the program's compiler and `detail` what failed.
    Runtime {
        compiler: &'static str,
        detail: String,
    },
}

impl std::fmt::Display for RhsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RhsError::StatePrecision { variable, declared } => {
                write!(f, "state `{variable}` requires {}", declared.element_type())
            }
            RhsError::Fault { code, message } => write!(f, "{code}: {message}"),
            RhsError::Shape {
                what,
                expected,
                got,
            } => write!(
                f,
                "`{what}` does not fit the program: expected length {expected}, got {got}"
            ),
            RhsError::ForeignProgram { what } => write!(
                f,
                "`{what}` was made by another program; it serves only the program that made it \
                 and that program's clones"
            ),
            RhsError::ForcingSignature { detail } => write!(
                f,
                "the forcing set was built for other forcing slots than the program's: {detail}"
            ),
            RhsError::SlotIndex { slot, slots } => write!(
                f,
                "forcing slot {slot} is out of range: the set has {slots} slot(s), indexed from 0"
            ),
            RhsError::ForcingShared { slot: None } => write!(
                f,
                "the forcing set has a clone and cannot be refilled; make a new one with \
                 `replace_slots`"
            ),
            RhsError::ForcingShared { slot: Some(slot) } => write!(
                f,
                "the buffer of forcing slot {slot} has another owner and cannot be refilled; \
                 give the slot a new one with `replace_slots`"
            ),
            RhsError::NotGathered => write!(
                f,
                "the lane inputs hold no successful gather; call `gather_lane_inputs` first"
            ),
            RhsError::MixedTimes { detail } => write!(
                f,
                "lanes at different times: this lane program evaluates a batch only when its \
                 lanes' times are all equal, because an observed that depends on `t` has no \
                 per-lane form ({detail})"
            ),
            RhsError::FixedParameter { parameter, detail } => write!(
                f,
                "parameter `{parameter}` is fixed: {detail}. A join key, an overlap envelope or \
                 a derived index set was computed from it when the program was built; build a \
                 new EsmProblem"
            ),
            RhsError::Runtime { compiler, detail } => write!(
                f,
                "the `{compiler}` runtime failed to evaluate the program: {detail}"
            ),
        }
    }
}

impl std::error::Error for RhsError {}

/// The fault a call latched, as the error it reports.
pub(super) fn fault(f: crate::simulate_array::eval::Fault) -> RhsError {
    RhsError::Fault {
        code: f.code,
        message: f.message,
    }
}

pub(super) fn shape(what: &'static str, expected: usize, got: usize) -> RhsError {
    RhsError::Shape {
        what,
        expected,
        got,
    }
}

/// One positional parameter of a program: `p[k]` is [`RhsProgram::parameters`]`[k]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamSlot {
    /// The flattened (dot-namespaced) name.
    pub name: String,
    /// The declared default, if any.
    pub default: Option<f64>,
}

/// One state variable's block of `u` (API_SPEC §5.8): `shape` column-major
/// from `flat_offset`, first index fastest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateBlock {
    pub name: String,
    pub flat_offset: usize,
    pub shape: Vec<usize>,
}

/// What a forcing slot carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    /// A parameter refreshed from outside the model (a data source or a
    /// registered handler).
    Forcing,
    /// A shaped parameter the Problem was asked to leave as a run-time input
    /// (`ProblemOptions::runtime_array_parameters`).
    ArrayParameter,
}

/// One buffer of a [`ForcingSet`]: the variable it serves, its shape, and its
/// kind. The buffer holds `shape`'s element count (one for a 0-d slot),
/// column-major, first index fastest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForcingSlot {
    pub name: String,
    pub shape: Vec<usize>,
    pub kind: SlotKind,
}

impl ForcingSlot {
    /// The buffer length the slot takes.
    pub fn len(&self) -> usize {
        self.shape.iter().product::<usize>()
    }

    /// Whether the slot's buffer holds no element (a box with an empty axis).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Process-wide epoch source: no two sets ever share an epoch, so a
/// workspace that primed its SEGMENT section on one set cannot mistake
/// another set for it.
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

fn next_epoch() -> u64 {
    NEXT_EPOCH.fetch_add(1, Ordering::Relaxed)
}

/// The forcing a program evaluation reads (API_SPEC §5.8): one immutable
/// buffer per [`RhsProgram::forcing_slots`] entry, stamped with a
/// process-unique epoch. Refresh is a swap: [`Self::replace`] makes a new set
/// (a new epoch) sharing every other buffer, and a call on the new set
/// re-runs what reads forcing. A caller that keeps one set for itself may
/// instead write new values into it ([`Self::refill`]). Cheap to clone;
/// `Send + Sync`.
#[derive(Debug, Clone)]
pub struct ForcingSet {
    epoch: u64,
    signature: ForcingSignature,
    bufs: Arc<[Arc<[f64]>]>,
    /// The epoch the set and its clones have now, for what is kept for one
    /// ([`Self::liveness`]).
    current: Arc<AtomicU64>,
}

/// Tells whether a set still has the epoch it had when this was made.
#[derive(Debug)]
pub(super) struct Liveness {
    epoch: u64,
    current: Weak<AtomicU64>,
}

impl Liveness {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether some set with this epoch is left. Once false, no call can be
    /// given the epoch again.
    pub(super) fn alive(&self) -> bool {
        (self.current.upgrade()).is_some_and(|now| now.load(Ordering::Relaxed) == self.epoch)
    }
}

#[derive(Debug, Clone)]
pub(super) struct ForcingSignature {
    slots: Arc<[ForcingSlot]>,
    precisions: Arc<[Precision]>,
}

impl ForcingSignature {
    pub(super) fn slots(&self) -> &[ForcingSlot] {
        &self.slots
    }

    pub(super) fn with_buffers(&self, bufs: Vec<Arc<[f64]>>) -> Result<ForcingSet, RhsError> {
        ForcingSet::for_slots(Arc::clone(&self.slots), Arc::clone(&self.precisions), bufs)
    }

    /// Add the lane axis to the selected slots without allocating their values.
    pub(super) fn with_lane_slots(&self, arrays: &[String], capacity: usize) -> Self {
        if arrays.is_empty() {
            return self.clone();
        }
        let mut slots = self.slots.to_vec();
        for slot in &mut slots {
            if arrays.contains(&slot.name) {
                slot.shape.insert(0, capacity);
            }
        }
        Self {
            slots: slots.into(),
            precisions: Arc::clone(&self.precisions),
        }
    }
}

impl ForcingSet {
    /// A set for `prog`'s slots: `bufs[k]` is slot `k`'s buffer.
    pub fn new(prog: &RhsProgram, bufs: Vec<Arc<[f64]>>) -> Result<ForcingSet, RhsError> {
        prog.inner.default_set.signature().with_buffers(bufs)
    }

    pub(super) fn signature(&self) -> &ForcingSignature {
        &self.signature
    }

    /// A set over `slots`, its buffers checked against them.
    pub(super) fn for_slots(
        slots: Arc<[ForcingSlot]>,
        precisions: Arc<[Precision]>,
        mut bufs: Vec<Arc<[f64]>>,
    ) -> Result<ForcingSet, RhsError> {
        if bufs.len() != slots.len() {
            return Err(shape("forcing", slots.len(), bufs.len()));
        }
        for ((slot, buf), precision) in slots.iter().zip(&mut bufs).zip(precisions.iter().copied())
        {
            check_len(slot, buf)?;
            round_buffer(buf, precision);
        }
        let signature = ForcingSignature { slots, precisions };
        Ok(ForcingSet::made(signature, bufs.into()))
    }

    /// A new set, with a new epoch, sharing every buffer but `slot`'s.
    pub fn replace(&self, slot: usize, buf: Arc<[f64]>) -> Result<ForcingSet, RhsError> {
        self.replace_slots([(slot, buf)])
    }

    /// A new set, with a new epoch, sharing every buffer but those of the
    /// slots `bufs` names. It costs one list of buffers however many slots it
    /// fills, where a chain of [`Self::replace`] makes one for each. A slot
    /// named twice holds the later buffer.
    pub fn replace_slots(
        &self,
        bufs: impl IntoIterator<Item = (usize, Arc<[f64]>)>,
    ) -> Result<ForcingSet, RhsError> {
        let mut all: Arc<[Arc<[f64]>]> = self.bufs.iter().cloned().collect();
        let list = Arc::get_mut(&mut all).expect("a new list has one owner");
        for (slot, mut buf) in bufs {
            let Some(s) = self.slots().get(slot) else {
                return Err(RhsError::SlotIndex {
                    slot,
                    slots: self.slots().len(),
                });
            };
            check_len(s, &buf)?;
            round_buffer(&mut buf, self.signature.precisions[slot]);
            list[slot] = buf;
        }
        Ok(ForcingSet::made(self.signature.clone(), all))
    }

    fn made(signature: ForcingSignature, bufs: Arc<[Arc<[f64]>]>) -> ForcingSet {
        let epoch = next_epoch();
        ForcingSet {
            epoch,
            signature,
            bufs,
            current: Arc::new(AtomicU64::new(epoch)),
        }
    }

    /// Copy new values into the buffers of the slots `values` names, and give
    /// the set a new epoch. It allocates nothing, where [`Self::replace_slots`]
    /// makes a new set of new buffers.
    ///
    /// Only for a set and buffers that are this one's alone. With a clone of
    /// the set left (lane inputs hold one of the set they were gathered from),
    /// or with another owner of a named buffer, it returns
    /// [`RhsError::ForcingShared`]; use `replace_slots` then. On any error the
    /// set is as it was. A slot named twice holds the later values.
    pub fn refill<'a, I>(&mut self, values: I) -> Result<(), RhsError>
    where
        I: IntoIterator<Item = (usize, &'a [f64])>,
        I::IntoIter: Clone,
    {
        let values = values.into_iter();
        let slots = &self.signature.slots;
        let Some(list) = Arc::get_mut(&mut self.bufs) else {
            return Err(RhsError::ForcingShared { slot: None });
        };
        // All of them before the first is written.
        for (slot, new) in values.clone() {
            let Some(s) = slots.get(slot) else {
                return Err(RhsError::SlotIndex {
                    slot,
                    slots: slots.len(),
                });
            };
            check_len(s, new)?;
            if Arc::get_mut(&mut list[slot]).is_none() {
                return Err(RhsError::ForcingShared { slot: Some(slot) });
            }
        }
        for (slot, new) in values {
            let buf = Arc::get_mut(&mut list[slot]).expect("checked to have one owner");
            buf.copy_from_slice(new);
            round_buffer(&mut list[slot], self.signature.precisions[slot]);
        }
        self.epoch = next_epoch();
        self.current.store(self.epoch, Ordering::Relaxed);
        Ok(())
    }

    /// The set's epoch, unique in the process.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The slots the buffers fill, in order.
    pub fn slots(&self) -> &[ForcingSlot] {
        self.signature.slots()
    }

    /// Slot `k`'s buffer.
    pub fn buffer(&self, k: usize) -> &[f64] {
        &self.bufs[k]
    }

    pub(super) fn slots_arc(&self) -> Arc<[ForcingSlot]> {
        Arc::clone(&self.signature.slots)
    }

    pub(super) fn bufs(&self) -> &[Arc<[f64]>] {
        &self.bufs
    }

    /// Alive while some clone of this set is and no [`Self::refill`] has given
    /// it another epoch. It holds no reference to the buffers, which would
    /// keep them from being refilled.
    pub(super) fn liveness(&self) -> Liveness {
        Liveness {
            epoch: self.epoch,
            current: Arc::downgrade(&self.current),
        }
    }

    /// Whether this set was made for `slots` (the same list, or an equal one).
    pub(super) fn fits(&self, other: &ForcingSignature) -> bool {
        Arc::ptr_eq(&self.signature.slots, &other.slots)
            || (self.slots() == other.slots() && self.signature.precisions == other.precisions)
    }

    /// Why this set does not fit `slots`: the first slot the two lists
    /// disagree on, or their lengths.
    pub(super) fn mismatch(&self, other: &ForcingSignature) -> RhsError {
        let slots = other.slots();
        if self.slots() == slots {
            return RhsError::ForcingSignature {
                detail: "the slot element types differ".to_owned(),
            };
        }
        let show = |s: &ForcingSlot| format!("`{}` {:?} ({:?})", s.name, s.shape, s.kind);
        let detail = match self.slots().iter().zip(slots).position(|(a, b)| a != b) {
            Some(k) => format!(
                "slot {k} is {} in the set, {} in the program",
                show(&self.slots()[k]),
                show(&slots[k])
            ),
            None => format!(
                "the set has {} slot(s), the program {}",
                self.slots().len(),
                slots.len()
            ),
        };
        RhsError::ForcingSignature { detail }
    }
}

fn round_buffer(buf: &mut Arc<[f64]>, precision: Precision) {
    if precision.is_f32() {
        for value in Arc::make_mut(buf) {
            *value = precision.round(*value);
        }
    }
}

/// The buffer of `slot` built from one provider sample: the check and the
/// conversion [`crate::esm_problem`] applies to a sample from a provider in
/// `ProblemOptions::providers`, so a runtime that builds its own
/// [`ForcingSet`]s from provider samples gets, bit for bit, the buffer
/// [`RhsProgram::default_forcing`] holds for the same sample (API_SPEC §5.8,
/// "Forcing sets").
///
/// `sample` is what a [`crate::provider::DataProvider`] delivered (`sample()`
/// for a const provider, `refresh(t)` for a discrete one): the array of the
/// one parameter its key names. This differs from the Julia binding, whose
/// provider samples are keyed by parameter name, because each binding's
/// provider contract differs. The array's dimensions, in the order the
/// provider delivered them (a source's file order, the record dimension first
/// when two records are delivered), must be `slot.shape`, axis by axis; a 0-d
/// slot takes an array of exactly one element. `esm_problem` refuses a sample
/// that does not have the parameter's declared shape, at `sample()` and at
/// every `refresh(t)`, so the two accept the same samples. The buffer is the
/// array's values column-major over those dimensions (first index fastest),
/// the order a forcing set reads a slot's buffer in.
///
/// A declared `unit_conversion` (esm-spec §8.5) is NOT applied here: a
/// provider from `esio_provider::providers_from_document` (feature `esio`) applies
/// it when it delivers the sample, so the sample is already in the
/// parameter's declared units, and applying it again would apply it twice.
///
/// A provider the build pipeline consumes is checked against the declared
/// shape too, and its sample is rounded to the document's working precision
/// (`domain.element_type`) for a Float32 document; this function does not
/// round.
///
/// # Errors
///
/// A sample whose array does not have the slot's shape.
pub fn forcing_from_sample(
    sample: &ArrayD<f64>,
    slot: &ForcingSlot,
) -> Result<Arc<[f64]>, ProviderError> {
    check_provider_shape(&slot.name, sample, Some(&slot.shape))?;
    Ok(column_major(sample))
}

/// A row-major array's elements in column-major order (first index fastest):
/// a slot's buffer from the Problem's forcing array, for
/// [`RhsProgram::default_forcing`] and [`forcing_from_sample`] alike.
pub(super) fn column_major(a: &ArrayD<f64>) -> Arc<[f64]> {
    a.view().reversed_axes().iter().copied().collect()
}

fn check_len(slot: &ForcingSlot, buf: &[f64]) -> Result<(), RhsError> {
    if buf.len() != slot.len() {
        return Err(shape("forcing", slot.len(), buf.len()));
    }
    Ok(())
}
