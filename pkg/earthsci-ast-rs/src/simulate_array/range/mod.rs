//! Range-restricted and operator-restricted right-hand sides (API_SPEC §5.8,
//! RFC U3): [`RhsProgram`] and the programs it restricts to.
//!
//! * [`RhsProgram::select`] keeps the summands of each `D(x)` whose provenance
//!   (esm-libraries-spec §4.7.5) is selected and writes only the selected
//!   variables; the states it reads but does not write become a read-only
//!   `aux` input. It is a rewrite of the flattened system, recompiled.
//! * [`RhsProgram::halo`] reports how far each owned cell reaches into each
//!   state along each decomposed or face index set.
//! * [`RhsProgram::element_reads`] reports which elements of each state and
//!   array parameter an element of the right-hand side reads.
//! * [`RhsProgram::tile`] restricts a `native` program to an owned box that
//!   reads a storage box (RFC U3 §4): a re-lowering of the tape over the need
//!   boxes, with global index space, so boundary regions apply exactly where
//!   the global domain has a boundary.
//! * [`RhsProgram::lanes`] evaluates a pointwise or column operator over a run-time
//!   list of cells.
//!
//! The contract is bitwise: a tile's owned rows, and every lane, equal the
//! same program evaluated over the whole domain by the same compiler.

mod analysis;
mod cells;
mod census;
mod column_tiles;
mod forcing;
mod kernels;
mod lanes;
mod model;
mod reads;
mod select;
pub(crate) use select::derivative_target;
mod tile;
mod walk;
#[cfg(feature = "xla")]
mod xla;

pub use cells::{CellProgram, CellWorkspace, LaneSlots};
use forcing::column_major;
pub use forcing::{
    ForcingSet, ForcingSlot, ParamSlot, RhsError, SlotKind, StateBlock, forcing_from_sample,
};
pub use kernels::{
    Kernel, KernelBlock, KernelOutput, KernelSet, KernelSpec, KernelWorkspace, compile_kernels,
};
pub use lanes::{LaneInputs, LaneProgram};
use model::ProgramModel;
pub use reads::{AxisRead, CellElements, ElementRead, ElementReads, ReadAt, ReadKind, ReadRun};
pub use tile::TileProgram;

use super::tape::{CallInputs, ForcingView, TapeCtx, TapeProgram, ZeroDy, run_tape_inputs};
use super::{ArrayCompiled, RhsCall, RhsScratch, RhsStats, evaluate_rhs_with_scratch};
use crate::flatten::{FlattenedSystem, TermOrigin};
use crate::passes::{PassLevel, PassRecord, PassSwitches};
use crate::precision::{Precision, PrecisionSource, StateScalar, precision_source};
use crate::problem::{Backend, Compiler, EsmProblem, ProblemOptions};
use crate::simulate::SimulateError;
use crate::simulate_array::ShapeTable;
use ndarray::{ArrayD, IxDyn, ShapeBuilder};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::marker::PhantomData;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use walk::{AxisSpec, VarInfo};

/// External evaluation options for one RHS evaluation group.
#[derive(Debug, Clone, Copy, Default)]
pub struct RhsOptions {
    /// Working precision for unspecified variables. Defaults to binary64.
    pub unspecified_evaluation: Precision,
}

/// Which terms and which variables an operator keeps (API_SPEC §5.8,
/// `select`). `None` keeps every term, or writes every state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RhsSelection {
    /// The variables the operator writes, `W_k`, by flattened name.
    pub writes: Option<Vec<String>>,
    /// The provenance tags whose summands are kept, matched by equality
    /// against each summand's origins (esm-libraries-spec §4.7.5).
    pub terms: Option<Vec<TermOrigin>>,
}

/// One decomposed horizontal index set: its name and its period, when the
/// axis is periodic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxisCut {
    pub index_set: String,
    pub period: Option<i64>,
}

/// The horizontal decomposition a tile cuts (RFC U3 §1): the decomposed index
/// sets and the face sets that stagger off them, `(face set, cell set)`.
/// Every other index set is whole on every tile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decomposition {
    pub axes: Vec<AxisCut>,
    pub faces: Vec<(String, String)>,
}

/// One tile's owned box and storage box, one inclusive range per decomposed
/// index set, in global 1-based indices; a periodic storage range is
/// unwrapped (it may run below 1 or past `N`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileBox {
    pub owned: Vec<(String, RangeInclusive<i64>)>,
    pub storage: Vec<(String, RangeInclusive<i64>)>,
}

/// The locality a lane program evaluates over (RFC U3 §6), with the index
/// sets one lane's `cells` column names, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaneKind {
    /// One lane per cell: `sets` are every spatial index set of the output.
    Cells { sets: Vec<String> },
    /// One lane per column: `sets` are the horizontal index sets; every other
    /// axis is whole in each lane.
    Columns { sets: Vec<String> },
}

impl LaneKind {
    /// The index sets a lane's `cells` column names.
    pub fn sets(&self) -> &[String] {
        match self {
            LaneKind::Cells { sets } | LaneKind::Columns { sets } => sets,
        }
    }
}

/// [`RhsProgram::halo`]'s report (RFC U3 §3): for each state the program
/// reads and each decomposed or face index set on its shape, keyed
/// `(variable, index set)`, how far the owned output reaches into it: `lo`
/// cells below the owned box, `hi` above it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HaloReport {
    pub reach: BTreeMap<(String, String), (i64, i64)>,
}

impl HaloReport {
    /// The `(lo, hi)` reach into `variable` along `index_set`, if reported.
    pub fn get(&self, variable: &str, index_set: &str) -> Option<(i64, i64)> {
        self.reach
            .get(&(variable.to_string(), index_set.to_string()))
            .copied()
    }
}

/// Which input a variable's block lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TileInput {
    /// `u`: the variables the program writes.
    U,
    /// `aux`: the states it reads but does not write.
    Aux,
}

/// One variable's block in a program's inputs (RFC U3 §5): a column-major
/// block over its storage box, first index fastest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) name: String,
    pub(crate) input: TileInput,
    /// Offset of the block in its input.
    pub(crate) base: usize,
    /// The index-set name of each axis (empty when the declaration names
    /// none).
    pub(crate) index_sets: Vec<String>,
    /// Inclusive storage range per axis, in global indices.
    pub(crate) storage: Vec<(i64, i64)>,
    /// Column-major strides per axis.
    pub(crate) strides: Vec<usize>,
    /// Inclusive owned range per axis: the rows a call writes (for a `u`
    /// variable).
    pub(crate) owned: Vec<(i64, i64)>,
}

/// A program's input layout as the program addresses it: `u` blocks, then
/// `aux` blocks, each in flat-layout order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Blocks {
    pub(crate) vars: Vec<Block>,
    pub(crate) u_len: usize,
    pub(crate) aux_len: usize,
}

/// One variable's block in a tile's (or a whole-domain program's) inputs
/// (API_SPEC §5.8, "Tile layout"): a column-major block over its storage box,
/// first index fastest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileBlock {
    pub name: String,
    /// The index-set name of each axis, in shape order (empty when the
    /// declaration names none).
    pub sets: Vec<String>,
    /// Inclusive storage range per axis, in global indices.
    pub storage: Vec<(i64, i64)>,
    /// Inclusive owned range per axis: the rows a call writes. Empty for an
    /// `aux` block.
    pub owned: Vec<(i64, i64)>,
    /// 0-based offset of the block in its buffer.
    pub base: usize,
    /// Column-major strides per axis.
    pub strides: Vec<usize>,
}

impl TileBlock {
    /// The buffer slot of the global multi-index `g`, or `None` outside the
    /// storage box.
    pub fn slot(&self, g: &[i64]) -> Option<usize> {
        let mut off = self.base;
        for (d, &x) in g.iter().enumerate() {
            let (lo, hi) = *self.storage.get(d)?;
            if x < lo || x > hi {
                return None;
            }
            off += (x - lo) as usize * self.strides[d];
        }
        Some(off)
    }

    /// The number of elements in the block.
    pub fn len(&self) -> usize {
        self.storage
            .iter()
            .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
            .product()
    }

    /// Whether the block holds no element.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A program's `u` and `aux` layout (API_SPEC §5.8): the written variables'
/// blocks, then the read-only ones, each list in flat-layout order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TileLayout {
    pub u: Vec<TileBlock>,
    pub aux: Vec<TileBlock>,
    pub u_len: usize,
    pub aux_len: usize,
}

impl TileLayout {
    /// The block of `name`, in `u` or `aux`.
    pub fn block(&self, name: &str) -> Option<&TileBlock> {
        self.u.iter().chain(&self.aux).find(|b| b.name == name)
    }
}

/// One variable's block in a lane program's inputs (API_SPEC §5.8, "Lanes"):
/// its index sets outside the lane sets, their extents, and its offset in
/// units of lanes. Element `e` (1-based, column-major over `sets`) of lane `l`
/// is at slot `(offset + e - 1)·L + l` (`l` 0-based in Rust).
///
/// With `share`, the variable is a state whose rule is a total over the cells,
/// and its `du` at a lane is what that cell adds to it: a caller adds the lanes'
/// ([`RhsProgram::lanes_with_shares`], [`LaneProgram::add_shares`]). `positions`
/// says which elements of the state the block's are, one entry per axis of the
/// state. It is empty for a 0-d state, and for a block without `share`. A state
/// can have several such blocks, each with its own positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneBlock {
    pub name: String,
    pub sets: Vec<String>,
    pub extents: Vec<usize>,
    pub offset: usize,
    pub share: bool,
    pub positions: Vec<SharePosition>,
}

/// Where a lane's contribution to a state lies along one axis of the state
/// (API_SPEC §5.8, "Shares of a total"). Indices along an axis are those of the
/// model, from 1, as the entries of `cells` are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharePosition {
    /// The same index for every cell.
    Fixed(i64),
    /// The lane's own index along the lane set `LaneLayout::sets[set]`, plus
    /// `offset`.
    Cell { set: usize, offset: i64 },
    /// `offset` plus each of `1..=n`, with `n` the block's next extent: the
    /// block holds an element for each.
    Free { offset: i64 },
}

/// A lane program's `u` and `aux` layout, with the lane sets a column of
/// `cells` indexes and the capacity `L`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaneLayout {
    pub u: Vec<LaneBlock>,
    pub aux: Vec<LaneBlock>,
    pub sets: Vec<String>,
    pub capacity: usize,
    pub u_len: usize,
    pub aux_len: usize,
}

impl LaneLayout {
    /// The one block of `name`, in `u` or `aux`.
    ///
    /// # Panics
    ///
    /// If `name` is a state with several blocks (an array total whose terms have
    /// different positions, see [`LaneBlock`]), as one of them is only a part of
    /// it: use [`Self::blocks`].
    pub fn block(&self, name: &str) -> Option<&LaneBlock> {
        let mut found = self.blocks(name);
        let first = found.next();
        let more = found.count();
        assert!(
            more == 0,
            "the state `{name}` has {} blocks in this lane layout, and one of them is only a part \
             of it: read them all with `LaneLayout::blocks`",
            more + 1
        );
        first
    }

    /// Every block of `name`, in `u` and `aux`, in layout order.
    pub fn blocks<'a, 'n>(
        &'a self,
        name: &'n str,
    ) -> impl Iterator<Item = &'a LaneBlock> + use<'a, 'n> {
        self.u
            .iter()
            .chain(&self.aux)
            .filter(move |b| b.name == name)
    }
}

impl Blocks {
    /// The block of `name`.
    pub(crate) fn var(&self, name: &str) -> Option<&Block> {
        self.vars.iter().find(|v| v.name == name)
    }

    /// The public record of this layout.
    pub(crate) fn public(&self) -> TileLayout {
        let block = |v: &Block| TileBlock {
            name: v.name.clone(),
            sets: v.index_sets.clone(),
            storage: v.storage.clone(),
            owned: if v.input == TileInput::U {
                v.owned.clone()
            } else {
                Vec::new()
            },
            base: v.base,
            strides: v.strides.clone(),
        };
        TileLayout {
            u: self
                .vars
                .iter()
                .filter(|v| v.input == TileInput::U)
                .map(block)
                .collect(),
            aux: self
                .vars
                .iter()
                .filter(|v| v.input == TileInput::Aux)
                .map(block)
                .collect(),
            u_len: self.u_len,
            aux_len: self.aux_len,
        }
    }

    /// The public record of a lane layout: each block's first axis is the
    /// lane axis of `capacity` lanes.
    fn lane_public(
        &self,
        sets: &[String],
        capacity: usize,
        shares: &HashSet<String>,
        placed: &lanes::PlacedStates,
    ) -> LaneLayout {
        let contributions: HashMap<&str, (&str, &[SharePosition])> = (placed.iter())
            .flat_map(|(state, of)| of.iter().map(move |(name, p)| (state, name, p)))
            .map(|(state, name, p)| (name.as_str(), (state.as_str(), &*p.positions)))
            .collect();
        let of = |v: &Block| contributions.get(v.name.as_str()).copied();
        let block = |v: &Block| LaneBlock {
            name: of(v).map_or(&*v.name, |c| c.0).to_string(),
            sets: v.index_sets[1..].to_vec(),
            extents: v.storage[1..]
                .iter()
                .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
                .collect(),
            offset: v.base / capacity.max(1),
            share: shares.contains(&v.name) || of(v).is_some(),
            positions: of(v).map(|c| c.1.to_vec()).unwrap_or_default(),
        };
        LaneLayout {
            u: self
                .vars
                .iter()
                .filter(|v| v.input == TileInput::U)
                .map(block)
                .collect(),
            aux: self
                .vars
                .iter()
                .filter(|v| v.input == TileInput::Aux)
                .map(block)
                .collect(),
            sets: sets.to_vec(),
            capacity,
            u_len: self.u_len,
            aux_len: self.aux_len,
        }
    }

    /// Build a layout over the given per-variable boxes, `u` variables first.
    fn build(
        entries: Vec<(
            String,
            TileInput,
            Vec<String>,
            Vec<(i64, i64)>,
            Vec<(i64, i64)>,
        )>,
    ) -> Blocks {
        let mut vars = Vec::with_capacity(entries.len());
        let mut u_len = 0usize;
        let mut aux_len = 0usize;
        for (name, input, index_sets, storage, owned) in entries {
            let mut strides = Vec::with_capacity(storage.len());
            let mut acc = 1usize;
            for &(lo, hi) in &storage {
                strides.push(acc);
                acc *= (hi - lo + 1).max(0) as usize;
            }
            let len = if storage.is_empty() { 1 } else { acc };
            let base = match input {
                TileInput::U => {
                    u_len += len;
                    u_len - len
                }
                TileInput::Aux => {
                    aux_len += len;
                    aux_len - len
                }
            };
            vars.push(Block {
                name,
                input,
                base,
                index_sets,
                storage,
                strides,
                owned,
            });
        }
        Blocks {
            vars,
            u_len,
            aux_len,
        }
    }
}

/// The per-call buffers of one program (API_SPEC §5.8): reused across calls,
/// so a warm call allocates nothing. Made by the program that runs it, and
/// usable only with that program (or a clone of it), one call at a time. It
/// may move between threads (`Send`); it is not `Sync`.
pub struct RhsWorkspace {
    owner: u64,
    state: Vec<f64>,
    dy: Vec<f64>,
    ingress: Ingress,
    exec: WsExec,
    /// [`RhsWorkspace::set_keep_unwritten`].
    keep_unwritten: bool,
    _not_sync: PhantomData<Cell<()>>,
}

/// A call's inputs rounded to their slots' precisions, reused across calls.
#[derive(Default)]
struct Ingress {
    u: Vec<f64>,
    aux: Vec<f64>,
    params: Vec<f64>,
    du: Vec<f64>,
}

/// The effective precision of every element of a program's `u`, `aux` and
/// `p` (esm-spec §11.3.2: values supplied during a run round on ingress).
#[derive(Debug, Clone, Default)]
struct InputPrecisions {
    u: Vec<Precision>,
    aux: Vec<Precision>,
    params: Vec<Precision>,
    /// Whether any element is binary32; without one a call rounds nothing.
    any_f32: bool,
}

impl InputPrecisions {
    fn new(blocks: &Blocks, param_names: &[String], env: &crate::precision::Env) -> Self {
        let mut u = vec![env.document; blocks.u_len];
        let mut aux = vec![env.document; blocks.aux_len];
        for block in &blocks.vars {
            let len: usize = block
                .storage
                .iter()
                .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
                .product();
            let input = match block.input {
                TileInput::U => &mut u,
                TileInput::Aux => &mut aux,
            };
            input[block.base..block.base + len].fill(env.variable(&block.name));
        }
        let params: Vec<_> = param_names.iter().map(|n| env.variable(n)).collect();
        let any_f32 = u.iter().chain(&aux).chain(&params).any(|p| p.is_f32());
        InputPrecisions {
            u,
            aux,
            params,
            any_f32,
        }
    }

    /// Fill `ingress` with `u`, `aux` and `p` rounded to their slots'
    /// precisions. When the native tape directly addresses `u`, round only
    /// the state blocks it may read.
    fn round_into<T: StateScalar>(
        &self,
        ingress: &mut Ingress,
        u: &[T],
        aux: &[f64],
        p: &[f64],
        tape: Option<&TapeProgram>,
    ) {
        if let Some(tape) = tape {
            ingress.u.resize(u.len(), 0.0);
            for (offset, len) in tape.state_read_blocks() {
                let range = offset..offset + len;
                for ((target, &value), &precision) in ingress.u[range.clone()]
                    .iter_mut()
                    .zip(&u[range.clone()])
                    .zip(&self.u[range])
                {
                    *target = precision.round(value.widen());
                }
            }
        } else {
            round_inputs(&mut ingress.u, u, &self.u);
        }
        round_inputs(&mut ingress.aux, aux, &self.aux);
        round_inputs(&mut ingress.params, p, &self.params);
    }

    /// `u`, `aux` and `p` as the program reads them: rounded into `ingress`
    /// when any slot is binary32, else the caller's own slices.
    fn rounded<'a>(
        &self,
        ingress: &'a mut Ingress,
        u: &'a [f64],
        aux: &'a [f64],
        p: &'a [f64],
    ) -> (&'a [f64], &'a [f64], &'a [f64]) {
        if !self.any_f32 {
            return (u, aux, p);
        }
        self.round_into(ingress, u, aux, p, None);
        (&ingress.u, &ingress.aux, &ingress.params)
    }
}

enum WsExec {
    Tape(Box<TapeCtx>),
    Interp(Box<InterpWs>),
    /// A lane program's context over its gathered inputs, and the buffers
    /// a call that gathers for itself fills (see [`lanes`]).
    Lanes {
        ctx: Box<TapeCtx>,
        gather: lanes::GatherBufs,
    },
    /// A whole-domain program evaluated in column tiles
    /// ([`column_tiles`]): the tile's buffers.
    Tiled(Box<column_tiles::TiledWs>),
    /// A whole-domain program compiled by XLA: the host buffers of its calls.
    #[cfg(feature = "xla")]
    Xla(Box<xla::XlaWs>),
}

/// The interpreter's per-call state: its scratch, and the forcing buffer it
/// reads by name, rebuilt from a forcing set only when the set's epoch moves.
struct InterpWs {
    scratch: RhsScratch,
    forcing: RefCell<HashMap<String, ArrayD<f64>>>,
    epoch: u64,
}

impl std::fmt::Debug for RhsWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RhsWorkspace")
            .field("state_len", &self.state.len())
            .finish()
    }
}

/// A process-unique identity for a program, carried by every clone of it
/// and recorded by the workspaces it makes.
fn next_program_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn range_error(code: &'static str, message: String) -> SimulateError {
    SimulateError::RangeRestriction { code, message }
}

fn build_error(message: String) -> SimulateError {
    SimulateError::Compile(crate::compile_error::CompileError::build_err(message))
}

/// `compiler_unavailable` for `call` on a program not built with `native`.
fn native_only(compiler: Compiler, call: &str) -> SimulateError {
    SimulateError::CompilerUnavailable {
        compiler: compiler.as_str(),
        details: format!(
            "`{call}` restricts the native tape, and this program was built with `{}`; build it \
             with `compiler = native`",
            compiler.as_str()
        ),
    }
}

/// A compiled right-hand side, possibly restricted to one operator's terms
/// and writes (API_SPEC §5.8). Made by [`rhs_program`].
///
/// Built once and immutable: `Send + Sync`, and cheap to clone (every clone
/// shares one program). Evaluate it concurrently with one [`RhsWorkspace`]
/// per thread; a call never starts a thread of its own.
#[derive(Clone)]
pub struct RhsProgram {
    inner: Arc<ProgramInner>,
}

struct ProgramInner {
    id: u64,
    /// The flattened system the program was compiled from (`None` for the
    /// solve's own program, which is never restricted).
    flat: Option<Arc<FlattenedSystem>>,
    model: Arc<ProgramModel>,
    compiler: Compiler,
    runtime_array_parameters: crate::RuntimeArrayParameters,
    /// The optimization-pass switches the program was built under: the
    /// Problem's, which every program cut from it ([`RhsProgram::select`],
    /// tiles, lanes, cells, kernels) builds under too.
    passes: PassSwitches,
    /// What each pass did for this program ([`RhsProgram::passes`]).
    pass_records: Vec<PassRecord>,
    /// The native tape, built at construction (`None` under `interpreter`
    /// and `xla`).
    tape: Option<Arc<TapeProgram>>,
    /// The compiled XLA program (`xla` only), which every workspace of the
    /// program runs.
    #[cfg(feature = "xla")]
    xla: Option<Arc<xla::XlaRhs>>,
    /// The forcing slot each of the tape's forcing loads reads.
    slot_of: Vec<u32>,
    writes: Vec<String>,
    aux: Vec<String>,
    blocks: Blocks,
    layout: TileLayout,
    state_layout: Vec<StateBlock>,
    precisions: OnceLock<Vec<PrecisionSource>>,
    document_precision_source: PrecisionSource,
    inputs: InputPrecisions,
    params: Vec<ParamSlot>,
    param_rule: ParamRule,
    slots: Arc<[ForcingSlot]>,
    /// The Problem's forcing when the program was built.
    default_set: ForcingSet,
    /// Per variable of the compiled state vector, in its order: the input it
    /// is read from and the block offsets `(input base, state offset, len)`.
    scatter: Vec<(TileInput, usize, usize, usize)>,
    /// Whether `u` is the compiled state vector itself (every state written,
    /// each at its own offset), so a call reads `u` and writes `du` in place.
    identity: bool,
    declared: Arc<HashSet<String>>,
    /// The shape table of the build ([`ShapeTable`]): the shape each
    /// unshaped mixed-rank-`ifelse` variable was built at (esm-spec §4.3.4),
    /// which `flat`'s declarations do not carry (esm-libraries-spec §4.7.5).
    /// Decided once, over the WHOLE system, and handed down to every program
    /// [`RhsProgram::select`] cuts from it: the cut system may no longer
    /// decide it.
    shapes: Arc<ShapeTable>,
    /// The program's column tiling ([`column_tiles`]), decided when the
    /// first workspace is made: `None` when the whole-domain tape runs.
    tiles: OnceLock<Option<column_tiles::ColumnTiles>>,
}

impl ProgramInner {
    fn flat(&self) -> &FlattenedSystem {
        self.flat
            .as_deref()
            .expect("a program built by `rhs_program` keeps its flattened system")
    }

    /// Visit the native tape's possible derivative writes as
    /// (caller offset, tape offset, length) runs.
    fn for_each_native_output(&self, mut visit: impl FnMut(usize, usize, usize)) {
        let ranges = self
            .tape
            .as_ref()
            .expect("a native program has a tape")
            .derivative_write_ranges();
        if self.identity {
            for &(start, end) in ranges {
                visit(start, start, end - start);
            }
            return;
        }
        for &(input, base, off, len) in &self.scatter {
            if input != TileInput::U {
                continue;
            }
            let first = ranges.partition_point(|&(_, end)| end <= off);
            for &(start, end) in &ranges[first..] {
                if start >= off + len {
                    break;
                }
                let start = start.max(off);
                let end = end.min(off + len);
                visit(base + (start - off), start, end - start);
            }
        }
    }
}

impl std::fmt::Debug for RhsProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RhsProgram")
            .field("compiler", &self.inner.compiler)
            .field("writes", &self.inner.writes)
            .field("aux", &self.inner.aux)
            .field("passes", &self.passes())
            .finish()
    }
}

/// The right-hand side `prob` compiled, as a program [`RhsProgram::select`],
/// [`RhsProgram::halo`], [`RhsProgram::tile`] and [`RhsProgram::lanes`]
/// accept (API_SPEC §5.8). Its names are the flattened (dot-namespaced)
/// names on every route; it writes every state.
///
/// `native` and `interpreter` problems are accepted; any other compiler is
/// `compiler_unavailable`. Under `native` a rule the tape cannot express is
/// `compiler_refused_rule`.
pub fn rhs_program(prob: &EsmProblem) -> Result<RhsProgram, SimulateError> {
    rhs_program_at_precision(prob, problem_precision_source(prob))
}

/// The precision source (esm-spec §11.3.3) of the document `prob` was built
/// from, which every program compiled against it reports.
pub(super) fn problem_precision_source(prob: &EsmProblem) -> PrecisionSource {
    prob.program_source.as_ref().map_or(
        PrecisionSource::Declared(prob.precision.document),
        |source| source.precision,
    )
}

/// Build an external RHS with a working precision for unspecified variables.
///
/// The choice applies before the ordinary Problem build so compiler passes,
/// constant folding and provider ingress run at the same working precision
/// as the resulting program. The input file remains unchanged.
pub fn rhs_program_with_options(
    file: &crate::EsmFile,
    tspan: (f64, f64),
    problem_options: ProblemOptions,
    options: RhsOptions,
) -> Result<RhsProgram, SimulateError> {
    if !options.unspecified_evaluation.is_f32() {
        return rhs_program(&crate::esm_problem(file, tspan, problem_options)?);
    }
    let document_source = precision_source(file, None)?;
    if let PrecisionSource::Declared(p) = document_source {
        return Err(choice_error(format!(
            "the root declares {} working precision",
            p.element_type()
        )));
    }
    if let Some(site) = crate::precision_infer::unspecified_keys(file)
        .into_iter()
        .next()
    {
        return Err(range_error(
            crate::diagnostic::codes::KEY_PRECISION_UNSPECIFIED,
            site.message,
        ));
    }
    let mut chosen = file.clone();
    chosen
        .domain
        .get_or_insert_with(Default::default)
        .element_type = Some(options.unspecified_evaluation.element_type().to_string());
    let prob = crate::esm_problem(&chosen, tspan, problem_options).map_err(map_choice_error)?;
    let rhs = rhs_program_at_precision(&prob, document_source).map_err(map_choice_error)?;
    let flat = rhs.flattened();
    let mut used = HashSet::new();
    for eq in &flat.equations {
        crate::expression::collect_variables(&eq.lhs, &mut used);
        crate::expression::collect_variables(&eq.rhs, &mut used);
    }
    let declared = flat
        .state_variables
        .iter()
        .chain(&flat.observed_variables)
        .chain(&flat.parameters)
        .filter(|(name, _)| used.contains(*name));
    if !declared.clone().any(|(_, var)| var.element_type.is_none()) {
        let witnesses: Vec<_> = declared
            .map(|(name, var)| {
                format!(
                    "{name} ({})",
                    var.element_type.as_deref().unwrap_or_default()
                )
            })
            .collect();
        return Err(choice_error(format!(
            "no variable read or written has unspecified precision; declarations: {}",
            witnesses.join(", ")
        )));
    }
    Ok(rhs)
}

fn rhs_program_at_precision(
    prob: &EsmProblem,
    document_source: PrecisionSource,
) -> Result<RhsProgram, SimulateError> {
    let compiler = prob.compiler;
    if !matches!(compiler, Compiler::Native | Compiler::Interpreter) {
        return Err(SimulateError::CompilerUnavailable {
            compiler: compiler.as_str(),
            details: "`rhs_program` serves the `native` and `interpreter` compilers; \
                      build a `native` problem and call `rhs_program_compiled` for `xla`"
                .to_string(),
        });
    }
    rhs_program_built(prob, document_source, compiler)
}

/// [`rhs_program`] of `prob`, compiled by `compiler` rather than the
/// problem's own: `native` and `interpreter` as [`rhs_program`] builds them,
/// or `xla` (feature `xla`), the whole-domain program lowered to XLA and run
/// through PJRT ([`RhsProgram::eval_into`] only: a tile, lane or cell
/// program of it is refused).
///
/// `prob` must have been built with `native`: the program is cut from the
/// problem's compiled model, and an `xla` problem compiles a second,
/// whole-problem XLA program of its own that this one would not use.
pub fn rhs_program_compiled(
    prob: &EsmProblem,
    compiler: Compiler,
) -> Result<RhsProgram, SimulateError> {
    if compiler == prob.compiler {
        return rhs_program(prob);
    }
    let supported =
        compiler == Compiler::Xla && cfg!(feature = "xla") && prob.compiler == Compiler::Native;
    if !supported {
        return Err(SimulateError::CompilerUnavailable {
            compiler: compiler.as_str(),
            details: format!(
                "`rhs_program_compiled` builds a `{}` program from a problem built with `{}`; \
                 it builds an `xla` program (feature `xla`) from a `native` problem, and any \
                 other program from a problem built with its own compiler",
                compiler.as_str(),
                prob.compiler.as_str()
            ),
        });
    }
    rhs_program_built(prob, problem_precision_source(prob), compiler)
}

fn rhs_program_built(
    prob: &EsmProblem,
    document_source: PrecisionSource,
    compiler: Compiler,
) -> Result<RhsProgram, SimulateError> {
    let (Some(source), Backend::Array(c)) = (&prob.program_source, &*prob.backend) else {
        return Err(build_error(
            "`rhs_program`: this problem has no right-hand side to restrict".to_string(),
        ));
    };
    let _precision = prob.precision.enter();
    // The Problem and its program use the same rules under the same names.
    let forcing = problem_forcing(c, &source.flat);
    RhsProgram::from_compiled(
        c.program_copy(),
        Arc::clone(&source.flat),
        compiler,
        None,
        ForcingSource::Problem(&forcing),
        prob.runtime_array_parameters.clone(),
        document_source,
        prob.compiler_report().passes(),
        Some(c),
    )
}

fn choice_error(details: String) -> SimulateError {
    range_error(
        crate::diagnostic::codes::PRECISION_CHOICE_CONFLICT,
        format!("RhsOptions::unspecified_evaluation = Float32: {details}"),
    )
}

fn map_choice_error(error: SimulateError) -> SimulateError {
    if error.code() == Some("mixed_element_type") {
        choice_error(error.to_string())
    } else {
        error
    }
}

/// The Problem's forcing buffer, keyed by the flattened names: an entry whose
/// name the flattened system does not declare is matched to the one
/// flattened parameter it is the bare name of.
fn problem_forcing(c: &ArrayCompiled, flat: &FlattenedSystem) -> HashMap<String, ArrayD<f64>> {
    c.forcing
        .borrow()
        .iter()
        .filter_map(|(k, v)| {
            if flat.parameters.contains_key(k) {
                return Some((k.clone(), v.clone()));
            }
            let suffix = format!(".{k}");
            let mut m = flat.parameters.keys().filter(|n| n.ends_with(&suffix));
            match (m.next(), m.next()) {
                (Some(n), None) => Some((n.clone(), v.clone())),
                _ => None,
            }
        })
        .collect()
}

/// Where a program's forcing slots and their default buffers come from.
enum ForcingSource<'a> {
    /// The Problem's forcing buffer, by flattened name.
    Problem(&'a HashMap<String, ArrayD<f64>>),
    /// The program a selection is made from: the same slots and buffers.
    Parent(&'a ProgramInner),
}

/// The forcing slots of `model`: every name its forcing buffer serves that
/// has a shape, in byte order of the name, each with its default buffer (the
/// Problem's data, else the declared default, else `NaN`: a slot nothing
/// fills has no value until the caller's set gives it one).
fn forcing_slots(
    model: &ProgramModel,
    problem: &HashMap<String, ArrayD<f64>>,
    array_params: &HashSet<String>,
) -> (Vec<ForcingSlot>, Vec<Arc<[f64]>>) {
    let mut names: Vec<&String> = model.forcing_decls.keys().collect();
    names.sort();
    let mut slots = Vec::new();
    let mut defaults = Vec::new();
    for name in names {
        let Some(shape) = model.forcing_decls[name].clone() else {
            continue;
        };
        let len = shape.iter().product::<usize>();
        let default = match problem.get(name) {
            Some(a) => Some(column_major(a)),
            None => model
                .forcing_defaults
                .get(name)
                .cloned()
                .flatten()
                .and_then(|(s, v)| ArrayD::from_shape_vec(IxDyn(&s), v).ok())
                .map(|a| column_major(&a)),
        }
        .filter(|b| b.len() == len)
        .unwrap_or_else(|| vec![f64::NAN; len].into());
        slots.push(ForcingSlot {
            name: name.clone(),
            shape,
            kind: if array_params.contains(name) {
                SlotKind::ArrayParameter
            } else {
                SlotKind::Forcing
            },
        });
        defaults.push(default);
    }
    (slots, defaults)
}

/// The slot each forcing load of `tape` reads, refusing a load of a name no
/// slot serves or at a shape the slot does not have.
fn slot_map(tape: &TapeProgram, slots: &[ForcingSlot]) -> Result<Vec<u32>, SimulateError> {
    tape.forcings
        .iter()
        .map(|fr| {
            let k = slots
                .iter()
                .position(|s| s.name == fr.name)
                .ok_or_else(|| {
                    build_error(format!(
                        "`rhs_program`: the program reads forcing `{}`, which no forcing slot serves",
                        fr.name
                    ))
                })?;
            if slots[k].shape[..] != fr.shape[..] {
                return Err(build_error(format!(
                    "`rhs_program`: the program reads forcing `{}` as {:?}, its slot is {:?}",
                    fr.name, &fr.shape[..], slots[k].shape
                )));
            }
            Ok(k as u32)
        })
        .collect()
}

impl RhsProgram {
    /// Compile `flat` under `compiler` and the pass switches `passes`.
    /// `writes` is the selection's `W_k` (`None`: every state); `document`
    /// is the records of the document passes the Problem ran.
    #[allow(clippy::too_many_arguments)]
    fn compile(
        flat: Arc<FlattenedSystem>,
        compiler: Compiler,
        writes: Option<&[String]>,
        forcing: ForcingSource,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        document_precision_source: PrecisionSource,
        passes: PassSwitches,
        document: &[PassRecord],
    ) -> Result<RhsProgram, SimulateError> {
        // A selection is built at the shapes its parent was (esm-spec §4.3.4).
        let inherited = match &forcing {
            ForcingSource::Parent(p) => Some(&*p.shapes),
            ForcingSource::Problem(_) => None,
        };
        let mut compiled = ArrayCompiled::from_flattened_shaped(
            &flat,
            runtime_array_parameters.clone(),
            inherited,
            compiler,
        )?;
        compiled.passes = passes;
        Self::from_compiled(
            compiled,
            flat,
            compiler,
            writes,
            forcing,
            runtime_array_parameters,
            document_precision_source,
            document,
            None,
        )
    }

    /// The program of `compiled`, a build of `flat` under `compiler`, as
    /// [`Self::compile`] makes it.
    #[allow(clippy::too_many_arguments)]
    fn from_compiled(
        mut compiled: ArrayCompiled,
        flat: Arc<FlattenedSystem>,
        compiler: Compiler,
        writes: Option<&[String]>,
        forcing: ForcingSource,
        runtime_array_parameters: crate::RuntimeArrayParameters,
        document_precision_source: PrecisionSource,
        document: &[PassRecord],
        original: Option<&ArrayCompiled>,
    ) -> Result<RhsProgram, SimulateError> {
        let passes = compiled.passes;
        let shape_table = Arc::clone(&compiled.built_variables().shapes);
        // Every forcing read compiles against the shape the data has.
        let shapes: Vec<(String, Vec<usize>)> = match &forcing {
            ForcingSource::Problem(m) => m
                .iter()
                .map(|(k, a)| (k.clone(), a.shape().to_vec()))
                .collect(),
            ForcingSource::Parent(p) => p
                .slots
                .iter()
                .map(|s| (s.name.clone(), s.shape.clone()))
                .collect(),
        };
        for (name, shape) in shapes {
            if let Some(decl) = compiled.forcing_decls.get_mut(&name) {
                *decl = Some(shape);
            }
        }
        // With the data's shapes known, a rule whose shape that data decides
        // (esm-spec §4.3.4) is built at it: the range analysis and the tile
        // layout read it from the rule's declared shape.
        compiled.settle_data_shapes();
        let tape = match compiler {
            Compiler::Native => {
                let discrete: HashSet<String> = compiled.forcing_decls.keys().cloned().collect();
                let tape = original.and_then(|c| compiled.cached_program_tape(c, &discrete));
                Some(match tape {
                    Some(tape) => tape,
                    None => compiled.strict_tape(&discrete)?,
                })
            }
            _ => None,
        };
        // The XLA program is lowered from the same tape build, before the
        // compiled model is consumed, and compiled once the slots are known.
        #[cfg(feature = "xla")]
        let emitted = match compiler {
            Compiler::Xla => {
                let discrete: HashSet<String> = compiled.forcing_decls.keys().cloned().collect();
                Some(xla::emit(&compiled, &discrete)?)
            }
            _ => None,
        };
        // What each pass did for the program the caller runs: the
        // Problem's document passes, then the backend passes of the backend
        // that built this program (the tape's, or the XLA emitter's).
        let mut pass_records: Vec<PassRecord> = document
            .iter()
            .filter(|r| r.level == PassLevel::Document)
            .copied()
            .collect();
        if let Some(t) = &tape {
            pass_records.extend(t.pass_counts.backend_records("tape"));
        }
        if let Some(xla) = compiled.xla_passes.get() {
            pass_records.extend(xla.iter().copied());
        }
        let param_rule = ParamRule::new(
            &compiled,
            tape.as_deref(),
            match &forcing {
                ForcingSource::Parent(p) => Some(&p.param_rule),
                ForcingSource::Problem(_) => None,
            },
        );
        let model = ProgramModel::from_compiled(compiled);
        let array_params: HashSet<String> = if runtime_array_parameters.any() {
            model
                .forcing_decls
                .keys()
                .filter(|n| {
                    flat.parameters.get(*n).is_some_and(|v| {
                        v.update.is_none() && v.shape.as_ref().is_some_and(|s| !s.is_empty())
                    })
                })
                .cloned()
                .collect()
        } else {
            HashSet::new()
        };
        let default_set = match forcing {
            ForcingSource::Problem(m) => {
                let (s, d) = forcing_slots(&model, m, &array_params);
                let precisions = s
                    .iter()
                    .map(|slot| model.precision.variable(&slot.name))
                    .collect();
                ForcingSet::for_slots(s.into(), precisions, d)
                    .expect("each default holds its slot's shape")
            }
            ForcingSource::Parent(p) => p.default_set.clone(),
        };
        let slots = default_set.slots_arc();
        #[cfg(feature = "xla")]
        let xla = match emitted {
            Some(e) => Some(Arc::new(xla::XlaRhs::compile(e, &slots)?)),
            None => None,
        };
        let slot_of = match &tape {
            Some(t) => slot_map(t, &slots)?,
            None => Vec::new(),
        };
        let states: Vec<String> = model.var_shapes.keys().cloned().collect();
        let writes: Vec<String> = match writes {
            None => states.clone(),
            Some(w) => states.iter().filter(|s| w.contains(s)).cloned().collect(),
        };
        let aux: Vec<String> = states
            .iter()
            .filter(|s| !writes.contains(s))
            .cloned()
            .collect();
        let set_names = state_set_names(&flat, &model, &shape_table);
        let mut entries = Vec::new();
        for (input, names) in [(TileInput::U, &writes), (TileInput::Aux, &aux)] {
            for name in names {
                let vs = &model.var_shapes[name];
                let bx: Vec<(i64, i64)> = vs
                    .shape
                    .iter()
                    .zip(&vs.origin)
                    .map(|(&n, &o)| (o, o + n as i64 - 1))
                    .collect();
                entries.push((name.clone(), input, set_names[name].clone(), bx.clone(), bx));
            }
        }
        let blocks = Blocks::build(entries);
        let layout = blocks.public();
        let scatter: Vec<(TileInput, usize, usize, usize)> = model
            .var_shapes
            .iter()
            .map(|(name, vs)| {
                let v = blocks.var(name).expect("every state is in the layout");
                let len = vs.shape.iter().product::<usize>();
                (v.input, v.base, vs.flat_offset, len)
            })
            .collect();
        let identity = scatter
            .iter()
            .all(|&(input, base, off, _)| input == TileInput::U && base == off);
        let state_layout: Vec<_> = layout
            .u
            .iter()
            .map(|b| StateBlock {
                name: b.name.clone(),
                flat_offset: b.base,
                shape: b
                    .storage
                    .iter()
                    .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
                    .collect(),
            })
            .collect();
        let inputs = InputPrecisions::new(&blocks, &model.param_names, &model.precision);
        let params = model
            .param_names
            .iter()
            .zip(&model.param_defaults)
            .map(|(name, default)| ParamSlot {
                name: name.clone(),
                default: *default,
            })
            .collect();
        let declared = Arc::new(model.declared_names.clone());
        Ok(RhsProgram {
            inner: Arc::new(ProgramInner {
                id: next_program_id(),
                flat: Some(flat),
                model: Arc::new(model),
                compiler,
                runtime_array_parameters,
                passes,
                pass_records,
                tape,
                #[cfg(feature = "xla")]
                xla,
                slot_of,
                writes,
                aux,
                blocks,
                layout,
                state_layout,
                precisions: OnceLock::new(),
                tiles: OnceLock::new(),
                document_precision_source,
                inputs,
                params,
                param_rule,
                slots,
                default_set,
                scatter,
                identity,
                declared,
                shapes: shape_table,
            }),
        })
    }

    /// What each optimization pass did for this program
    /// (esm-libraries-spec §2.5.14, API_SPEC §5.8): the Problem's document
    /// passes, then the backend passes of the backend that built it (`tape`
    /// under `native`, `xla` under `xla`; none under `interpreter`), each with
    /// whether it ran and how often it fired. A program cut from this one
    /// ([`Self::select`], a tile, a lane or cell program) is built under the
    /// same switches and reports its own records.
    ///
    /// Once [`Self::new_workspace`] chooses automatic column tiling, these
    /// are the combined records of the lane and gather tapes. Use
    /// [`Self::whole_domain_passes`] for the fallback tape's records.
    pub fn passes(&self) -> &[PassRecord] {
        self.inner
            .tiles
            .get()
            .and_then(Option::as_ref)
            .map_or_else(|| self.whole_domain_passes(), |tiles| tiles.cells.passes())
    }

    /// Pass records of the original whole-domain program, which serves as
    /// the fallback when an automatic tiled evaluation faults.
    pub fn whole_domain_passes(&self) -> &[PassRecord] {
        &self.inner.pass_records
    }

    /// The compiler this program was built with.
    pub fn compiler(&self) -> Compiler {
        self.inner.compiler
    }

    /// The variables the program writes (`u`), in flat-layout order.
    pub fn writes(&self) -> &[String] {
        &self.inner.writes
    }

    /// The states the program reads but does not write (`aux`), in
    /// flat-layout order.
    pub fn aux(&self) -> &[String] {
        &self.inner.aux
    }

    /// The whole-domain layout of `u` and `aux`.
    pub fn layout(&self) -> &TileLayout {
        &self.inner.layout
    }

    /// The length of `u` (and of `du`).
    pub fn n_states(&self) -> usize {
        self.inner.blocks.u_len
    }

    /// `u`'s blocks in flat order, each column-major (first index fastest):
    /// the `u` half of [`Self::layout`].
    pub fn state_layout(&self) -> &[StateBlock] {
        &self.inner.state_layout
    }

    /// The `(offset, length)` ranges of `u` the program reads, ascending,
    /// when they are known: the values of `u` outside them do not change
    /// what [`Self::eval_into`] writes, so a caller may leave them stale.
    /// `None` means the program may read all of `u` (an `interpreter`
    /// program, or one whose state is laid out again).
    ///
    /// A `native` program reports the blocks of the state variables its tape
    /// may read ([`crate::simulate_array::tape`]'s per-variable read flag):
    /// a program built for one part of a large model carries that model's
    /// whole state vector but reads a few of its variables (EarthSciAST
    /// #1038).
    pub fn state_reads(&self) -> Option<Vec<(usize, usize)>> {
        let inner = &*self.inner;
        if !inner.identity {
            return None;
        }
        #[cfg(feature = "xla")]
        if let Some(x) = &inner.xla {
            let mut r = x.inputs().to_vec();
            r.sort_unstable();
            return Some(r);
        }
        let tape = inner.tape.as_ref()?;
        let mut r: Vec<(usize, usize)> = Vec::new();
        let mut blocks: Vec<_> = tape.state_read_blocks().collect();
        blocks.sort_unstable();
        for (offset, len) in blocks {
            match r.last_mut() {
                Some((off, n)) if *off + *n == offset => *n += len,
                _ => r.push((offset, len)),
            }
        }
        Some(r)
    }

    /// The positions in [`Self::parameters`] of the scalar parameters
    /// [`Self::eval_into`] may read, in order: what it writes does not depend
    /// on the others, so a caller that compares two parameter vectors may
    /// leave them out. `None` where that is not known (a program without a
    /// native tape), and then it may read all of them.
    pub fn parameter_reads(&self) -> Option<Vec<usize>> {
        let tape = self.inner.tape.as_ref()?;
        let read = tape.params_read.iter().enumerate();
        Some(read.filter_map(|(k, &r)| r.then_some(k)).collect())
    }

    /// The program as an XLA emission fragment ([`crate::XlaFragment`]),
    /// for a caller that emits it into a larger XLA computation of its own
    /// (a whole integrator step) rather than running it through
    /// [`Self::eval_into`]. A program built with the `xla` compiler only
    /// ([`rhs_program_compiled`], and its [`Self::select`]ions); any other is
    /// `compiler_unavailable`.
    ///
    /// The fragment speaks this program's layout, as [`Self::eval_into`]
    /// does: bind its reads with [`crate::StateBinding::program`] over
    /// [`Self::layout`] (`u` and `aux` in two slots of the caller's), and
    /// each [`crate::DuBlock`]'s offset is in this program's `du`, the `u`
    /// of [`Self::state_layout`] — not the compiled model's state vector,
    /// which a [`Self::select`]ion lays out differently. A block of an `aux`
    /// variable is left out, as `eval_into` writes none.
    ///
    /// Built on the first call and kept: a program that is only evaluated
    /// never holds it.
    #[cfg(feature = "xla")]
    pub fn xla_fragment(
        &self,
    ) -> Result<&crate::simulate_array::tape::xla_emit::XlaFragment, SimulateError> {
        let inner = &*self.inner;
        let Some(x) = &inner.xla else {
            return Err(SimulateError::CompilerUnavailable {
                compiler: inner.compiler.as_str(),
                details: "`xla_fragment` serves a program built with the `xla` compiler \
                          (`rhs_program_compiled`)"
                    .to_string(),
            });
        };
        let du_at = |name: &str| {
            inner
                .blocks
                .var(name)
                .filter(|v| v.input == TileInput::U)
                .map(|v| v.base)
        };
        x.fragment(&inner.model, du_at, inner.blocks.u_len)
    }

    /// The document's arithmetic precision (Float64 when unspecified).
    pub fn precision(&self) -> Precision {
        self.inner.model.precision.document
    }

    /// The effective precision of each slot in `u` and `du`.
    pub fn state_precisions(&self) -> &[Precision] {
        &self.inner.inputs.u
    }

    /// Round each state slot in place to its effective precision.
    pub fn round_state(&self, u: &mut [f64]) -> Result<(), RhsError> {
        if u.len() != self.n_states() {
            return Err(forcing::shape("u", self.n_states(), u.len()));
        }
        for (value, precision) in u.iter_mut().zip(self.state_precisions()) {
            *value = precision.round(*value);
        }
        Ok(())
    }

    /// The parameters `p` holds, in its order: the order the program's tape
    /// reads them in (sorted flattened names).
    pub fn parameters(&self) -> &[ParamSlot] {
        &self.inner.params
    }

    /// The parameter vector with `overrides` applied over the declared
    /// defaults. Strict: a key naming no parameter, or a parameter with
    /// neither an override nor a default, is an error naming it.
    pub fn parameter_vector(
        &self,
        overrides: &HashMap<String, f64>,
    ) -> Result<Vec<f64>, SimulateError> {
        self.inner.model.parameter_vector(overrides)
    }

    /// The buffers a [`ForcingSet`] for this program holds, in its order.
    pub fn forcing_slots(&self) -> &[ForcingSlot] {
        &self.inner.slots
    }

    /// The Problem's forcing when the program was built: provider data, a
    /// caller's array, or the declared default, and for an array-parameter
    /// slot the parameter's value. Every call returns the same set (the same
    /// buffers and epoch). A slot none of these fills holds `NaN`.
    pub fn default_forcing(&self) -> ForcingSet {
        self.inner.default_set.clone()
    }

    /// The declared default of every state cell, as `(u, aux)` in this
    /// program's whole-domain layout (`NaN` where none is declared).
    pub fn default_state(&self) -> (Vec<f64>, Vec<f64>) {
        let inner = &*self.inner;
        let mut u = vec![f64::NAN; inner.blocks.u_len];
        let mut aux = vec![f64::NAN; inner.blocks.aux_len];
        for ((name, vs), default) in inner
            .model
            .var_shapes
            .iter()
            .zip(&inner.model.state_defaults)
        {
            let v = inner
                .blocks
                .var(name)
                .expect("every state is in the layout");
            let dst = match v.input {
                TileInput::U => &mut u,
                TileInput::Aux => &mut aux,
            };
            let len = vs.shape.iter().product::<usize>();
            match default {
                super::StateDefault::Scalar(Some(x)) => dst[v.base..v.base + len].fill(*x),
                super::StateDefault::Scalar(None) => {}
                super::StateDefault::Field(rm) => {
                    // Row-major data into the column-major block.
                    let shape = &vs.shape;
                    for (k, &x) in rm.iter().enumerate().take(len) {
                        let mut rem = k;
                        let mut off = 0usize;
                        let mut stride_cm = vec![1usize; shape.len()];
                        for d in 1..shape.len() {
                            stride_cm[d] = stride_cm[d - 1] * shape[d - 1];
                        }
                        for d in (0..shape.len()).rev() {
                            let i = rem % shape[d];
                            rem /= shape[d];
                            off += i * stride_cm[d];
                        }
                        dst[v.base + off] = x;
                    }
                }
            }
        }
        (u, aux)
    }

    /// The precision source of each flat state slot in the `u` buffer.
    pub fn precision_sources(&self) -> &[PrecisionSource] {
        let inner = &self.inner;
        inner.precisions.get_or_init(|| {
            let mut sources = vec![inner.document_precision_source; inner.blocks.u_len];
            for block in &inner.state_layout {
                if inner
                    .flat()
                    .state_variables
                    .get(&block.name)
                    .is_some_and(|v| v.element_type.is_some())
                {
                    let slots = block.flat_offset
                        ..block.flat_offset + block.shape.iter().product::<usize>();
                    sources[slots].fill(PrecisionSource::Declared(
                        inner.model.precision.variable(&block.name),
                    ));
                }
            }
            sources
        })
    }

    /// The flattened system this program was compiled from.
    pub fn flattened(&self) -> &FlattenedSystem {
        self.inner.flat()
    }

    /// The program for one operator: the summands of each `D(x)` whose
    /// provenance is in `sel.terms`, writing only `sel.writes` (API_SPEC
    /// §5.8). `range_selection_writes_incomplete` when `writes` omits a
    /// variable a kept summand writes. It takes the same forcing sets.
    pub fn select(&self, sel: &RhsSelection) -> Result<RhsProgram, SimulateError> {
        let (flat, writes) = select::select(self.inner.flat(), sel)?;
        let _precision = self.inner.model.precision.enter();
        RhsProgram::compile(
            Arc::new(flat),
            self.inner.compiler,
            Some(&writes),
            ForcingSource::Parent(&self.inner),
            self.inner.runtime_array_parameters.clone(),
            self.inner.document_precision_source,
            self.inner.passes,
            &self.inner.pass_records,
        )
    }

    /// How far the owned output reaches into each state along each decomposed
    /// or face index set of `dec` (RFC U3 §3). `native` only.
    pub fn halo(&self, dec: &Decomposition) -> Result<HaloReport, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "halo"));
        }
        analysis::halo(self, dec)
    }

    /// Which elements of each state and of each array parameter an element of
    /// the right-hand side reads (API_SPEC §5.8, "Element reads"), as rules in
    /// the output's own indices. Never refuses a rule: a subscript that is not
    /// resolved when the program is built reads every element of its axis.
    /// The cost is that of evaluating each subscript along one axis, whatever
    /// the number of cells. `native` only.
    pub fn element_reads(&self) -> Result<ElementReads, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "element_reads"));
        }
        Ok(reads::element_reads(self))
    }

    /// This program restricted to one tile of `dec` (RFC U3 §4). `native` only.
    pub fn tile(&self, dec: &Decomposition, bx: &TileBox) -> Result<TileProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "tile"));
        }
        tile::build(self, dec, bx)
    }

    /// This program over a run-time list of at most `capacity` cells or
    /// columns (RFC U3 §6). `native` only.
    pub fn lanes(&self, kind: LaneKind, capacity: usize) -> Result<LaneProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "lanes"));
        }
        lanes::build(self, &kind, capacity, false, &[], &[], &[], false)
    }

    /// [`Self::lanes`] with the forcing slots `arrays` held per lane instead of
    /// shared by all of them: run-time arrays that differ between the columns
    /// of a domain. Each has the lane axis first in the lane program's own
    /// [`LaneProgram::forcing_slots`], which [`LaneProgram::forcing_set`] fills.
    pub fn lanes_with_arrays(
        &self,
        kind: LaneKind,
        capacity: usize,
        arrays: &[String],
    ) -> Result<LaneProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "lanes"));
        }
        lanes::build(self, &kind, capacity, false, arrays, &[], &[], false)
    }

    /// [`Self::lanes`] whose lanes may belong to columns that differ in the
    /// forcing slots and scalar parameters `inputs`. The lane program reads
    /// none of them, nor a state-free observed of them, directly: each lane has
    /// its own values, gathered with the whole program's parameters and
    /// forcing set of its column ([`LaneProgram::gather_lane_inputs`]) and
    /// brought together by [`LaneProgram::copy_lane_inputs`]. A named array may
    /// run over the lane's sets: a lane then holds its own cell of it, whole
    /// along the other axes where a rule reads more than one element. What is
    /// not named is shared by all lanes of a call.
    pub fn lanes_with_inputs(
        &self,
        kind: LaneKind,
        capacity: usize,
        inputs: &[String],
    ) -> Result<LaneProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "lanes"));
        }
        lanes::build(self, &kind, capacity, false, &[], inputs, &[], false)
    }

    /// [`Self::lanes_with_inputs`] whose lanes may also differ in the scalar
    /// parameters `scalars`, each of which a lane holds as it holds a state: a
    /// 0-d block of [`LaneProgram::layout`]'s `aux`, after the program's own
    /// and in the order named, that a call is given with the lane's state. What
    /// depends on one is computed per lane in the call and never gathered, so a
    /// lane's new value (its own step length) costs no gather. The value in the
    /// parameter vector is not read.
    pub fn lanes_with_scalars(
        &self,
        kind: LaneKind,
        capacity: usize,
        inputs: &[String],
        scalars: &[String],
    ) -> Result<LaneProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "lanes"));
        }
        lanes::build(self, &kind, capacity, false, &[], inputs, scalars, false)
    }

    /// [`Self::lanes`] of an operator that also has states which are totals
    /// over the cells (API_SPEC §5.8, "Shares of a total"). Each 0-d state is one
    /// value per lane:
    ///
    /// * One whose rule is a total over the lane sets has a block of
    ///   [`LaneProgram::layout`] with [`LaneBlock::share`] set. Its `du` at a
    ///   lane is that cell's term of the total, so the sum over every cell is
    ///   the whole program's `du`.
    /// * One that other rules read and whose own rows are zero has a block too.
    ///   A call is given its value for each lane.
    /// * One of zero rows that no rule reads is left out, as in
    ///   [`Self::lanes`].
    ///
    /// Any other 0-d state is `range_box_invalid`, naming the state and why its
    /// rule is not a total.
    ///
    /// An array state that does not fit the lanes and whose rule is a total over
    /// the lane sets, each of its positions fixed, free or the lane's own cell
    /// plus a constant, has a block with `share` for each list of positions
    /// ([`LaneBlock::positions`]). [`LaneProgram::add_shares`] adds a call's to
    /// the state.
    pub fn lanes_with_shares(
        &self,
        kind: LaneKind,
        capacity: usize,
    ) -> Result<LaneProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "lanes"));
        }
        lanes::build(self, &kind, capacity, false, &[], &[], &[], true)
    }

    /// [`Self::lanes_with_arrays`] whose lanes also hold the scalar parameters
    /// `scalars` each for itself, as [`Self::lanes_with_scalars`] does. What
    /// depends on one of either is computed per lane in the call, all lanes
    /// together; nothing is gathered for a lane beforehand.
    pub fn lanes_holding(
        &self,
        kind: LaneKind,
        capacity: usize,
        arrays: &[String],
        scalars: &[String],
    ) -> Result<LaneProgram, SimulateError> {
        if self.inner.compiler != Compiler::Native {
            return Err(native_only(self.inner.compiler, "lanes"));
        }
        lanes::build(self, &kind, capacity, false, arrays, &[], scalars, false)
    }

    /// The program's column tiling, decided once ([`column_tiles`]).
    fn column_tiles(&self) -> Option<&column_tiles::ColumnTiles> {
        self.inner
            .tiles
            .get_or_init(|| {
                column_tiles::plan(
                    self,
                    column_tiles::MIN_SLAB_BYTES,
                    column_tiles::TILE_SLAB_BYTES,
                )
            })
            .as_ref()
    }

    /// Buffers for [`Self::eval_into`]. Its calls run serially on the
    /// calling thread (API_SPEC §5.8, "No internal threads").
    pub fn new_workspace(&self) -> RhsWorkspace {
        self.workspace(1)
    }

    /// Buffers for [`Self::eval_into`] whose calls may run on up to
    /// `threads` threads, the calling thread included (API_SPEC §5.8, "No
    /// internal threads", the exception). A call splits the large
    /// instructions of the program's tape, and runs independent ones side by
    /// side, on the process-wide pool of the tape executor; the budget is
    /// capped by `RAYON_NUM_THREADS` or else the machine's available
    /// parallelism, independently of the caller's Rayon pool. Every split
    /// divides independent elements, each computed
    /// by the same kernels in the same order as on the serial path, so a
    /// call's result is the serial workspace's bitwise. One threaded call
    /// runs on the pool at a time: a call that finds it busy (another
    /// workspace's call) runs serially, with the same result.
    /// `threads = 1` is [`Self::new_workspace`]. A program evaluated in
    /// column tiles, or by XLA, evaluates serially on any workspace.
    pub fn new_workspace_threaded(&self, threads: std::num::NonZeroUsize) -> RhsWorkspace {
        self.workspace(threads.get())
    }

    /// A workspace whose tape calls may run on `threads` threads.
    fn workspace(&self, threads: usize) -> RhsWorkspace {
        let inner = &*self.inner;
        #[cfg(feature = "xla")]
        let xla_exec = inner.xla.as_ref().map(|_| WsExec::Xla(Box::default()));
        #[cfg(not(feature = "xla"))]
        let xla_exec: Option<WsExec> = None;
        let tiles = match (&xla_exec, &inner.tape) {
            (None, Some(_)) => self.column_tiles(),
            _ => None,
        };
        let exec = match (xla_exec, &inner.tape, tiles) {
            (Some(exec), _, _) => exec,
            (None, Some(_), Some(tiles)) => WsExec::Tiled(Box::new(column_tiles::TiledWs {
                ws: tiles.cells.new_workspace(),
            })),
            (None, Some(t), None) => {
                let mut ctx = TapeCtx::new(Arc::clone(t));
                ctx.set_max_threads(threads);
                WsExec::Tape(Box::new(ctx))
            }
            (None, None, _) => {
                let mut s = RhsScratch::new(&inner.model.var_shapes);
                s.set_const_arrays(Arc::clone(&inner.model.const_scope));
                WsExec::Interp(Box::new(InterpWs {
                    scratch: s,
                    forcing: RefCell::new(HashMap::new()),
                    epoch: 0,
                }))
            }
        };
        // A tiled call reads `u` and writes `du` where they lie.
        let n = if inner.identity || tiles.is_some() {
            0
        } else {
            inner.model.n_states
        };
        RhsWorkspace {
            owner: inner.id,
            state: vec![0.0; n],
            dy: vec![0.0; n],
            ingress: Ingress::default(),
            exec,
            keep_unwritten: false,
            _not_sync: PhantomData,
        }
    }

    /// Evaluate the program over the whole domain: `du = f(u, aux, p, t)` in
    /// [`Self::layout`], reading `forcing`. Every element of `du` is written
    /// (zero for a state with no `D` equation) by default. See
    /// [`RhsWorkspace::set_keep_unwritten`]. This is the reference every tile
    /// and lane of the program is bitwise against.
    ///
    /// The result depends only on the program and the arguments' values:
    /// not on the thread, the workspace's history, or any other call.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_into<T: StateScalar>(
        &self,
        u: &[T],
        aux: &[f64],
        p: &[f64],
        t: f64,
        forcing: &ForcingSet,
        du: &mut [T],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        check_lengths(&inner.blocks, u, aux, du, p, &inner.param_rule)?;
        check_owner(ws, inner.id)?;
        check_forcing(forcing, inner.default_set.signature())?;
        let _precision = inner.model.precision.enter();
        if T::PRECISION.is_f32() {
            if let Some(block) = inner.state_layout.iter().find(|b| {
                b.shape.iter().product::<usize>() != 0
                    && !inner.model.precision.variable(&b.name).is_f32()
            }) {
                return Err(RhsError::StatePrecision {
                    variable: block.name.clone(),
                    declared: Precision::Float64,
                });
            }
        }
        let scope = super::FaultScope::enter();
        if let Some(du) = T::as_f64_mut(du).filter(|_| !inner.inputs.any_f32) {
            self.run(&T::widen_slice(u), aux, p, t, Forcing::Set(forcing), du, ws)?;
        } else {
            let mut ingress = std::mem::take(&mut ws.ingress);
            let tape = inner.tape.as_deref().filter(|_| inner.identity);
            inner.inputs.round_into(&mut ingress, u, aux, p, tape);
            ingress.du.resize(du.len(), 0.0);
            let ran = self.run(
                &ingress.u,
                &ingress.aux,
                &ingress.params,
                t,
                Forcing::Set(forcing),
                &mut ingress.du,
                ws,
            );
            let len = du.len();
            let mut copy = |offset: usize, len: usize| {
                let range = offset..offset + len;
                for ((target, &value), &prec) in du[range.clone()]
                    .iter_mut()
                    .zip(&ingress.du[range.clone()])
                    .zip(&inner.inputs.u[range])
                {
                    *target = T::narrow(prec.round(value));
                }
            };
            if ws.keep_unwritten && inner.tape.is_some() {
                inner.for_each_native_output(|offset, _, len| copy(offset, len));
            } else {
                copy(0, len);
            }
            ws.ingress = ingress;
            ran?;
        }
        match scope.finish() {
            Some(msg) => {
                if let WsExec::Tape(ctx) = &mut ws.exec {
                    ctx.invalidate_sections();
                }
                Err(forcing::fault(msg))
            }
            None => Ok(()),
        }
    }

    /// The program the solve integrates (`native`): `c`'s own state vector
    /// as `u` (so a call reads `y` and writes `dy` in place) and the solve's
    /// tape, reading the forcing buffer the solve refreshes.
    #[cfg(feature = "solve")]
    pub(in crate::simulate_array) fn for_solve(
        c: &ArrayCompiled,
        tape: Arc<TapeProgram>,
    ) -> RhsProgram {
        let entries = c
            .var_shapes
            .iter()
            .map(|(name, vs)| {
                let bx: Vec<(i64, i64)> = vs
                    .shape
                    .iter()
                    .zip(&vs.origin)
                    .map(|(&n, &o)| (o, o + n as i64 - 1))
                    .collect();
                (name.clone(), TileInput::U, Vec::new(), bx.clone(), bx)
            })
            .collect();
        let blocks = Blocks::build(entries);
        let layout = blocks.public();
        let model = ProgramModel {
            var_shapes: c.var_shapes.clone(),
            param_names: c.param_names.clone(),
            n_states: c.n_states,
            precision: c.precision.clone(),
            ..ProgramModel::default()
        };
        RhsProgram {
            inner: Arc::new(ProgramInner {
                id: next_program_id(),
                flat: None,
                compiler: Compiler::Native,
                runtime_array_parameters: crate::RuntimeArrayParameters::None,
                passes: c.passes,
                pass_records: tape.pass_counts.backend_records("tape"),
                tape: Some(tape),
                #[cfg(feature = "xla")]
                xla: None,
                slot_of: Vec::new(),
                writes: c.var_shapes.keys().cloned().collect(),
                aux: Vec::new(),
                state_layout: Vec::new(),
                precisions: OnceLock::new(),
                tiles: OnceLock::new(),
                document_precision_source: PrecisionSource::Declared(c.precision.document),
                inputs: InputPrecisions::default(),
                params: Vec::new(),
                param_rule: ParamRule::default(),
                slots: Arc::from(Vec::new()),
                default_set: ForcingSet::for_slots(Arc::from([]), Arc::from([]), Vec::new())
                    .expect("an empty set"),
                scatter: Vec::new(),
                identity: true,
                declared: Arc::new(c.declared_names.clone()),
                shapes: Arc::default(),
                blocks,
                layout,
                model: Arc::new(model),
            }),
        }
    }

    /// A workspace for [`Self::eval_solve`]: the executor may split a call
    /// across the process pool, as the solve's right-hand side always has.
    #[cfg(feature = "solve")]
    pub(in crate::simulate_array) fn solve_workspace(&self) -> RhsWorkspace {
        let tape = self
            .inner
            .tape
            .as_ref()
            .expect("the solve's program is taped");
        RhsWorkspace {
            owner: self.inner.id,
            state: Vec::new(),
            dy: Vec::new(),
            ingress: Ingress::default(),
            exec: WsExec::Tape(Box::new(TapeCtx::new(Arc::clone(tape)))),
            keep_unwritten: false,
            _not_sync: PhantomData,
        }
    }

    /// The solve's right-hand side: [`Self::eval_into`]'s evaluation, reading
    /// the forcing buffer by name. A fault stays latched on the thread for
    /// the solve to report after the run (the integrator's right-hand side
    /// has no error channel), and the SEGMENT section re-runs when the solve
    /// says the buffer was refreshed ([`RhsWorkspace::forcing_refreshed`]).
    #[cfg(feature = "solve")]
    pub(in crate::simulate_array) fn eval_solve(
        &self,
        u: &[f64],
        p: &[f64],
        t: f64,
        forcing: &HashMap<String, ArrayD<f64>>,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) {
        let _precision = self.inner.model.precision.enter();
        self.run(u, &[], p, t, Forcing::Buffer(forcing), du, ws)
            .expect("the solve's program is taped, and a tape call cannot fail");
    }

    /// One evaluation: `u`/`aux` into the state the program addresses, the
    /// program run, the written rows out to `du`. A model fault is latched;
    /// `Err` is a compiled program's runtime failing
    /// ([`RhsError::Runtime`]).
    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        u: &[f64],
        aux: &[f64],
        p: &[f64],
        t: f64,
        forcing: Forcing,
        du: &mut [f64],
        ws: &mut RhsWorkspace,
    ) -> Result<(), RhsError> {
        let inner = &*self.inner;
        if let WsExec::Tiled(tw) = &mut ws.exec {
            let tiles = self
                .column_tiles()
                .expect("a tiled workspace's program is tiled");
            let Forcing::Set(set) = forcing else {
                unreachable!("the solve's program is never tiled");
            };
            // The rows no lane writes (a state the lanes leave out) are
            // zero, as the whole-domain program writes them.
            if !ws.keep_unwritten {
                du.fill(0.0);
            }
            let tiled = tiles
                .cells
                .eval_cells_into(u, aux, p, t, set, &tiles.all, du, &mut tw.ws);
            if tiled.is_ok() {
                return Ok(());
            }
            // A fault: evaluate the whole domain, which reports the fault
            // the whole-domain program meets first.
            let tape = inner.tape.as_ref().expect("a tiled program is taped");
            let mut ctx = TapeCtx::new(Arc::clone(tape));
            ctx.set_serial();
            let mut whole = RhsWorkspace {
                owner: inner.id,
                state: vec![
                    0.0;
                    if inner.identity {
                        0
                    } else {
                        inner.model.n_states
                    }
                ],
                dy: vec![
                    0.0;
                    if inner.identity {
                        0
                    } else {
                        inner.model.n_states
                    }
                ],
                ingress: Ingress::default(),
                exec: WsExec::Tape(Box::new(ctx)),
                keep_unwritten: ws.keep_unwritten,
                _not_sync: PhantomData,
            };
            return self.run(u, aux, p, t, forcing, du, &mut whole);
        }
        let RhsWorkspace {
            state,
            dy,
            exec,
            keep_unwritten,
            ..
        } = ws;
        let (state, dy): (&[f64], &mut [f64]) = if inner.identity {
            (u, &mut *du)
        } else {
            for &(input, base, off, len) in &inner.scatter {
                let src = match input {
                    TileInput::U => u,
                    TileInput::Aux => aux,
                };
                state[off..off + len].copy_from_slice(&src[base..base + len]);
            }
            (state.as_slice(), dy.as_mut_slice())
        };
        match exec {
            WsExec::Tape(ctx) => {
                let (view, epoch) = match forcing {
                    Forcing::Set(set) => (
                        ForcingView::Slots {
                            bufs: set.bufs(),
                            slot_of: &inner.slot_of,
                        },
                        Some(set.epoch()),
                    ),
                    Forcing::Buffer(map) => (ForcingView::Map(map), None),
                };
                let inputs = CallInputs {
                    state,
                    params: p,
                    forcing: view,
                    forcing_epoch: epoch,
                    t,
                    declared: &inner.declared,
                };
                // A caller that keeps the unwritten elements of its own `du`
                // zero ([`RhsWorkspace::set_keep_unwritten`]) is spared the
                // zeroing, which on a program carrying a large model's whole
                // state vector touches all of it on every call.
                let zero_dy = if *keep_unwritten {
                    ZeroDy::Unsure
                } else {
                    ZeroDy::Unwritten
                };
                run_tape_inputs(ctx, &inputs, dy, zero_dy);
            }
            WsExec::Lanes { .. } | WsExec::Tiled(_) => {
                unreachable!("a whole-domain workspace runs one program")
            }
            #[cfg(feature = "xla")]
            WsExec::Xla(xw) => {
                let Forcing::Set(set) = forcing else {
                    unreachable!("the solve's program is taped");
                };
                let program = inner
                    .xla
                    .as_ref()
                    .expect("an xla workspace's program is xla");
                program
                    .eval(state, p, t, set, xw, dy, *keep_unwritten)
                    .map_err(|detail| RhsError::Runtime {
                        compiler: Compiler::Xla.as_str(),
                        detail,
                    })?;
            }
            WsExec::Interp(iw) => {
                let Forcing::Set(set) = forcing else {
                    unreachable!("the solve's program is taped");
                };
                if iw.epoch != set.epoch() {
                    fill_forcing_map(&mut iw.forcing.borrow_mut(), set);
                    iw.epoch = set.epoch();
                }
                let m = &*inner.model;
                evaluate_rhs_with_scratch(
                    &RhsCall {
                        rhs_rules: &m.rhs_rules,
                        observed_rules: &m.observed_rules,
                        var_shapes: &m.var_shapes,
                        param_names: &m.param_names,
                        state,
                        params: p,
                        forcing: &iw.forcing,
                        t,
                        declared: &m.declared_names,
                        ops: &m.operators,
                    },
                    dy,
                    &mut RhsStats::default(),
                    &mut iw.scratch,
                );
            }
        }
        if !inner.identity {
            if ws.keep_unwritten && inner.tape.is_some() {
                inner.for_each_native_output(|base, off, len| {
                    du[base..base + len].copy_from_slice(&ws.dy[off..off + len]);
                });
            } else {
                for &(input, base, off, len) in &inner.scatter {
                    if input == TileInput::U {
                        du[base..base + len].copy_from_slice(&ws.dy[off..off + len]);
                    }
                }
            }
        }
        Ok(())
    }
}

/// What a call's forcing loads read.
#[derive(Clone, Copy)]
enum Forcing<'a> {
    /// A forcing set (every public call).
    Set(&'a ForcingSet),
    /// The solve's forcing buffer, by name.
    #[cfg_attr(not(feature = "solve"), allow(dead_code))]
    Buffer(&'a HashMap<String, ArrayD<f64>>),
}

impl RhsWorkspace {
    /// Whether a call with this workspace may leave the elements of `du`
    /// its program never writes as they are instead of zeroing them. For a
    /// caller that keeps those elements zero (a `du` buffer of its own that
    /// nothing else writes, zero when allocated), every call's result is
    /// the same either way; on an `xla` or `native` program it saves zeroing
    /// the unwritten part of `du` on every call, which on a program carrying
    /// a large model's whole state vector also keeps that part of a fresh
    /// `du` untouched. A program that writes every element ignores it. Off
    /// by default.
    pub fn set_keep_unwritten(&mut self, keep: bool) {
        self.keep_unwritten = keep;
    }

    /// The solve refreshed its forcing buffer: the next call re-runs the
    /// SEGMENT section.
    #[cfg(feature = "solve")]
    pub(in crate::simulate_array) fn forcing_refreshed(&mut self) {
        if let WsExec::Tape(ctx) = &mut self.exec {
            ctx.bump_forcing_epoch();
        }
    }
}

/// The by-name forcing buffer the per-cell evaluator reads, from `set`:
/// row-major arrays, overwritten in place when one of that shape is there.
fn fill_forcing_map(map: &mut HashMap<String, ArrayD<f64>>, set: &ForcingSet) {
    for (k, slot) in set.slots().iter().enumerate() {
        let src = ndarray::ArrayViewD::from_shape(IxDyn(&slot.shape).f(), set.buffer(k))
            .expect("a forcing set's buffer holds its slot's shape");
        match map.get_mut(&slot.name) {
            Some(a) if a.shape() == &slot.shape[..] => a.assign(&src),
            _ => {
                map.insert(slot.name.clone(), src.as_standard_layout().into_owned());
            }
        }
    }
}

fn check_forcing(set: &ForcingSet, signature: &forcing::ForcingSignature) -> Result<(), RhsError> {
    if !set.fits(signature) {
        return Err(set.mismatch(signature));
    }
    Ok(())
}

fn check_owner(ws: &RhsWorkspace, id: u64) -> Result<(), RhsError> {
    if ws.owner != id {
        return Err(RhsError::ForeignProgram { what: "workspace" });
    }
    Ok(())
}

/// The fault a tape call latched, as an error, forgetting the sections the
/// call primed (they hold the fault's values).
fn tape_fault(scope: super::FaultScope, ctx: &mut TapeCtx) -> Result<(), RhsError> {
    match scope.finish() {
        Some(msg) => {
            ctx.invalidate_sections();
            Err(forcing::fault(msg))
        }
        None => Ok(()),
    }
}

fn round_inputs<T: StateScalar>(buf: &mut Vec<f64>, input: &[T], precisions: &[Precision]) {
    buf.clear();
    buf.extend(
        input
            .iter()
            .zip(precisions)
            .map(|(&value, precision)| precision.round(value.widen())),
    );
}

fn check_lengths<T>(
    layout: &Blocks,
    u: &[T],
    aux: &[f64],
    du: &[T],
    p: &[f64],
    params: &ParamRule,
) -> Result<(), RhsError> {
    if u.len() != layout.u_len {
        return Err(forcing::shape("u", layout.u_len, u.len()));
    }
    if du.len() != layout.u_len {
        return Err(forcing::shape("du", layout.u_len, du.len()));
    }
    if aux.len() != layout.aux_len {
        return Err(forcing::shape("aux", layout.aux_len, aux.len()));
    }
    params.check(p)
}

/// What a parameter vector must be to serve a program: its length, and the
/// values the build used up.
#[derive(Clone, Default)]
struct ParamRule {
    n: usize,
    /// The parameters a join's match set or a derived index set was computed
    /// from ([`RhsError::FixedParameter`]): position in `p`, name, and the
    /// value of the build. Empty for most programs.
    fixed: Arc<[(usize, String, f64)]>,
}

impl ParamRule {
    /// The rule of the program built from `compiled`; a selection also keeps
    /// what its `parent` holds fixed, since it may drop the rule that read it.
    fn new(
        compiled: &ArrayCompiled,
        tape: Option<&TapeProgram>,
        parent: Option<&ParamRule>,
    ) -> ParamRule {
        let analyzed;
        let joined = match tape {
            Some(tape) => &tape.baked_params,
            None => {
                analyzed = super::tape::baked_join_key_params(compiled);
                &analyzed
            }
        };
        let inherited: HashSet<&str> = parent
            .into_iter()
            .flat_map(|p| p.fixed.iter().map(|(_, name, _)| name.as_str()))
            .collect();
        let fixed = (compiled.param_names.iter().zip(&compiled.param_defaults))
            .enumerate()
            .filter(|(_, (name, _))| {
                joined.contains_key(*name)
                    || compiled.invention_params.binary_search(name).is_ok()
                    || inherited.contains(name.as_str())
            })
            .filter_map(|(i, (name, value))| value.map(|v| (i, name.clone(), v)))
            .collect();
        ParamRule {
            n: compiled.param_names.len(),
            fixed,
        }
    }

    fn check(&self, p: &[f64]) -> Result<(), RhsError> {
        if p.len() != self.n {
            return Err(forcing::shape("p", self.n, p.len()));
        }
        for (i, parameter, built) in self.fixed.iter() {
            let got = p[*i];
            if got != *built && !(got.is_nan() && built.is_nan()) {
                return Err(RhsError::FixedParameter {
                    parameter: parameter.clone(),
                    detail: format!("the program was built with {built}, `p` holds {got}"),
                });
            }
        }
        Ok(())
    }
}

/// The index-set name of each axis of each compiled state ([`axis_set_names`]
/// over [`ShapeTable::unstacked_axes`], else over the sets its derivative is
/// defined on, [`derivative_sets`]); empty when none names it at the compiled
/// extents.
fn state_set_names(
    flat: &FlattenedSystem,
    compiled: &ProgramModel,
    shapes: &ShapeTable,
) -> HashMap<String, Vec<String>> {
    let sizes = index_set_sizes(flat);
    compiled
        .var_shapes
        .iter()
        .map(|(name, vs)| {
            let extents: Vec<i64> = vs.shape.iter().map(|&n| n as i64).collect();
            let derived;
            let named = match shapes.unstacked_axes(name) {
                Some(a) => Some(a),
                None => {
                    derived = derivative_sets(flat, name);
                    derived.as_deref()
                }
            };
            (name.clone(), axis_set_names(named, &extents, &sizes))
        })
        .collect()
}

/// The index sets a state declared with no shape is defined on: those of the
/// first equation `D(name[i, …]) = …` under a `faq` whose output indices each
/// range over a whole index set, in subscript order. The build records no
/// axes for such a state; it sizes it from these ranges.
fn derivative_sets(flat: &FlattenedSystem, name: &str) -> Option<Vec<String>> {
    use crate::types::{Expr, RangeSpec};
    flat.equations.iter().find_map(|eq| {
        let Expr::Operator(f) = &eq.lhs else {
            return None;
        };
        let (ranges, Some(Expr::Operator(d))) = (f.ranges.as_ref()?, f.expr.as_deref()) else {
            return None;
        };
        if f.op != "faq" || d.op != "D" {
            return None;
        }
        let Some(Expr::Operator(ix)) = d.args.first() else {
            return None;
        };
        let (Some(Expr::Variable(v)), subs) = (ix.args.first(), ix.args.get(1..)?) else {
            return None;
        };
        if ix.op != "index" || v != name || subs.is_empty() {
            return None;
        }
        subs.iter()
            .map(|sub| match sub {
                Expr::Variable(i) if f.output_idx.as_ref()?.contains(i) => match ranges.get(i)? {
                    RangeSpec::IndexSetRef { from, of: None } => Some(from.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    })
}

/// The index-set name of each axis of extents `extents`. `named` — the axes
/// a variable is declared over, the build decided for it, or the build
/// inferred from its defining equation — names them when it has one set per
/// axis and each set of recorded size holds that axis's extent `1..=n`. A
/// loop over part of a set (a rule defining `F[1:n-1]`) is on that set,
/// whose cells stay the variable's domain ([`axis_spec`]); one past the
/// set's end is not. Else, axis by axis, the one interval index set of that
/// size names it when exactly one has it (a state the pointwise lift
/// promoted carries no recorded axes), else none does.
fn axis_set_names(
    named: Option<&[String]>,
    extents: &[i64],
    sizes: &HashMap<String, i64>,
) -> Vec<String> {
    if let Some(named) = named.filter(|a| {
        a.len() == extents.len()
            && a.iter()
                .zip(extents)
                .all(|(s, n)| sizes.get(s).is_none_or(|m| n <= m))
    }) {
        return named.to_vec();
    }
    let names: Vec<Option<String>> = extents
        .iter()
        .map(|&n| {
            let mut c = sizes
                .iter()
                .filter(|(_, m)| **m == n)
                .map(|(k, _)| k.clone());
            match (c.next(), c.next()) {
                (Some(k), None) => Some(k),
                _ => None,
            }
        })
        .collect();
    if names.iter().all(Option::is_some) {
        names.into_iter().flatten().collect()
    } else {
        Vec::new()
    }
}

/// The size of each index set the flattened system declares (an interval
/// set's `size`).
fn index_set_sizes(flat: &FlattenedSystem) -> HashMap<String, i64> {
    flat.index_sets
        .iter()
        .filter_map(|(k, v)| v.size.map(|n| (k.clone(), n)))
        .collect()
}

/// How one axis named `set` (of global extent `lo..=hi`) sits in `dec`.
fn axis_spec(dec: &Decomposition, set: Option<&str>, sizes: &HashMap<String, i64>) -> AxisSpec {
    let Some(set) = set else {
        return AxisSpec::Whole { set: None };
    };
    if let Some(cut) = dec.axes.iter().find(|a| a.index_set == set) {
        let n = sizes.get(set).copied().unwrap_or(0);
        return AxisSpec::Cut {
            set: set.to_string(),
            cell: set.to_string(),
            hi: n,
            period: cut.period,
            face: false,
        };
    }
    if let Some((_, cell)) = dec.faces.iter().find(|(f, _)| f == set)
        && let Some(cut) = dec.axes.iter().find(|a| &a.index_set == cell)
    {
        let n = sizes.get(cell.as_str()).copied().unwrap_or(0);
        return AxisSpec::Cut {
            set: set.to_string(),
            cell: cell.clone(),
            hi: n + 1,
            period: cut.period,
            face: true,
        };
    }
    AxisSpec::Whole {
        set: Some(set.to_string()),
    }
}

/// The walker's view of every state and every array observed of `prog` under
/// `dec`.
fn var_infos(prog: &RhsProgram, dec: &Decomposition) -> HashMap<String, VarInfo> {
    let prog = &*prog.inner;
    let flat = prog.flat();
    let sizes = index_set_sizes(flat);
    let set_names = state_set_names(flat, &prog.model, &prog.shapes);
    let mut out = HashMap::new();
    for (name, vs) in &prog.model.var_shapes {
        let sets = &set_names[name];
        let axes = (0..vs.shape.len())
            .map(|d| axis_spec(dec, sets.get(d).map(String::as_str), &sizes))
            .collect();
        let extent = vs
            .shape
            .iter()
            .zip(&vs.origin)
            .map(|(&n, &o)| (o, o + n as i64 - 1))
            .collect();
        out.insert(name.clone(), VarInfo { axes, extent });
    }
    for rule in &prog.model.observed_rules {
        let (var, ranges) = match rule {
            super::AlgebraicRule::ArrayLoop {
                var, output_ranges, ..
            }
            | super::AlgebraicRule::Recurrence {
                var, output_ranges, ..
            } => (var, output_ranges.clone()),
            super::AlgebraicRule::Scalar {
                var,
                declared_shape,
                ..
            } => (
                var,
                declared_shape
                    .as_ref()
                    .map(|s| s.iter().map(|&n| (1, n as i64)).collect())
                    .unwrap_or_default(),
            ),
        };
        let extents: Vec<i64> = ranges.iter().map(|r| r.1).collect();
        let sets = axis_set_names(prog.shapes.unstacked_axes(var), &extents, &sizes);
        let axes = (0..ranges.len())
            .map(|d| axis_spec(dec, sets.get(d).map(String::as_str), &sizes))
            .collect();
        let extent = ranges.iter().map(|&(_, hi)| (1, hi)).collect();
        out.insert(var.clone(), VarInfo { axes, extent });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn selected_rhs_program_keeps_parent_pass_switches() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../bench/interp_bracket/interp_bracket_const_compose_N59.esm");
        for on in [true, false] {
            let prob = crate::esm_problem(
                path.as_path(),
                (0.0, 1.0),
                ProblemOptions {
                    passes: crate::PassSwitches::new().with("count_fold", on).unwrap(),
                    ..Default::default()
                },
            )
            .unwrap();
            let parent = rhs_program(&prob).unwrap();
            let selected = parent.select(&RhsSelection::default()).unwrap();
            assert_eq!(selected.inner.model.passes.is_on("count_fold"), Ok(on));
        }
    }

    /// The compiled state has the published order, whichever kinds of state a
    /// document has, so its workspace holds no copy of the state.
    #[test]
    fn a_whole_domain_workspace_holds_no_state() {
        for (states, order) in [
            (["a[2]", "b", "c[2]", "d"], ["b", "d", "a", "c"]),
            (["d[2]", "a[2]", "c[2]", "b[2]"], ["a", "b", "c", "d"]),
            (["d", "a", "c", "b"], ["a", "b", "c", "d"]),
        ] {
            let (mut variables, mut equations) = (json!({}), vec![]);
            for s in states {
                let name = &s[..1];
                variables[name] = json!({"type": "unknown", "default": 1.0});
                if s.len() > 1 {
                    variables[name]["shape"] = json!(["cell"]);
                }
                equations.push(json!({"lhs": {"op": "D", "args": [name], "wrt": "t"},
                    "rhs": {"op": "*", "args": [2.0, name]}}));
            }
            let doc = json!({
                "esm": "2.6.0",
                "metadata": {"name": "state order"},
                "index_sets": {"cell": {"kind": "interval", "size": 2}},
                "models": {"M": {"variables": variables, "equations": equations}}
            });
            let options = ProblemOptions {
                compiler: Some(Compiler::Native),
                ..Default::default()
            };
            let prob = crate::esm_problem(&doc, (0.0, 1.0), options).expect("problem");
            let prog = rhs_program(&prob).expect("program");
            let published: Vec<_> = (prog.state_layout().iter())
                .map(|b| b.name.rsplit('.').next().unwrap())
                .collect();
            assert_eq!(published, order);
            let ws = prog.new_workspace();
            assert_eq!((ws.state.len(), ws.dy.len()), (0, 0), "{states:?}");
            // The Problem's own rows come in the same order.
            let mut rows: Vec<String> = (prob.state_variable_names().iter())
                .map(|n| {
                    n.split('[')
                        .next()
                        .unwrap()
                        .rsplit('.')
                        .next()
                        .unwrap()
                        .to_owned()
                })
                .collect();
            rows.dedup();
            assert_eq!(rows, order);
        }
    }

    #[test]
    fn rhs_program_reuses_problem_build() {
        let doc = json!({
            "esm": "2.6.0",
            "metadata": {"name": "shared build"},
            "index_sets": {"cell": {"kind": "interval", "size": 2}},
            "models": {"M": {
                "variables": {
                    "x": {"type": "unknown", "default": 0.0},
                    "gain": {"type": "unknown"},
                    "weights": {"type": "parameter", "shape": ["cell"], "default": [3.0, 2.0]}
                },
                "equations": [
                    {"lhs": "gain", "rhs": {"op": "index", "args": ["weights", 1]}},
                    {"lhs": {"op": "D", "args": ["x"], "wrt": "t"}, "rhs": "gain"}
                ]
            }}
        });
        for runtime_array_parameters in [false, true] {
            let prob = crate::esm_problem(
                &doc,
                (0.0, 1.0),
                ProblemOptions {
                    compiler: Some(Compiler::Native),
                    runtime_array_parameters: runtime_array_parameters.into(),
                    ..Default::default()
                },
            )
            .expect("problem");
            let prog = rhs_program(&prob).expect("program");
            assert!(Arc::ptr_eq(
                &prob.program_source.as_ref().unwrap().flat,
                prog.inner.flat.as_ref().unwrap(),
            ));
            let Backend::Array(c) = &*prob.backend else {
                panic!("expected the array backend");
            };
            let (Ok(report_tape), _) = c.tape(&HashSet::new()) else {
                panic!("the report's tape must lower");
            };
            assert!(Arc::ptr_eq(&report_tape, prog.inner.tape.as_ref().unwrap()));

            let forcing = prog.default_forcing();
            let mut ws = prog.new_workspace();
            let mut du = [f64::NAN];
            let p = prog.parameter_vector(&HashMap::new()).unwrap();
            prog.eval_into(&[0.0], &[], &p, 0.0, &forcing, &mut du, &mut ws)
                .unwrap();
            assert_eq!(du[0].to_bits(), 3.0_f64.to_bits());
            if runtime_array_parameters {
                let replaced = forcing.replace(0, Arc::from([7.0, 2.0])).unwrap();
                prog.eval_into(&[0.0], &[], &p, 0.0, &replaced, &mut du, &mut ws)
                    .unwrap();
                assert_eq!(du[0].to_bits(), 7.0_f64.to_bits());
            }
        }
    }

    /// An observed the build has to evaluate (a computed join key column) is
    /// evaluated once for the Problem, its program and every workspace.
    #[test]
    fn an_observed_known_at_build_is_evaluated_once() {
        use crate::simulate_array::tape::{FOLDS, Instr};
        let path =
            "../../tests/conformance/native_model_shapes/fixtures/join_on_parameter_key_static.esm";
        let text = std::fs::read_to_string(path).expect("fixture");
        let mut doc: serde_json::Value = serde_json::from_str(&text).expect("parses");
        let model = &mut doc["models"]["JoinOnParameterKey"];
        // Materialize a ramp and a square root before the final addition.
        model["equations"][0]["rhs"]["expr"]["args"][1] =
            json!({"op":"sqrt","args":[{"op":"-","args":["k",1]}]});
        // A forcing input, which a program can replace and the Problem does not refresh.
        model["variables"]["w"] =
            json!({"type": "parameter", "shape": ["rows"], "default": [3.0, 2.0, 1.0, 0.0]});
        model["variables"]["x"] = json!({"type": "unknown", "default": 0.0});
        model["equations"].as_array_mut().unwrap().push(json!({
            "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
            "rhs": {"op": "+", "args": [
                {"op": "index", "args": ["w", 1]}, {"op": "index", "args": ["total", 1]},
                {"op": "index", "args": ["want", 2]}]}
        }));
        let options = ProblemOptions {
            compiler: Some(Compiler::Native),
            runtime_array_parameters: crate::RuntimeArrayParameters::named([
                "JoinOnParameterKey.w",
            ]),
            ..Default::default()
        };
        FOLDS.set(0);
        let prob = crate::esm_problem(&doc, (0.0, 1.0), options).expect("problem");
        let prog = rhs_program(&prob).expect("program");
        assert_eq!(prog.default_forcing().slots().len(), 1);
        assert_eq!(FOLDS.get(), 1);

        let tape = prog.inner.tape.as_ref().unwrap();
        let want = |(n, _): &&(String, _)| n == "JoinOnParameterKey.want";
        let want = tape.exports.iter().find(want).unwrap().1;
        let tables = tape.slot_tables();
        let writers: Vec<&Instr> = (tape.instrs.iter())
            .filter(|i| {
                let mut writes = false;
                i.for_each_def(&tables, |s| writes |= s == want);
                writes
            })
            .collect();
        assert!(
            matches!(writers[..], [Instr::ConstArray { .. }]),
            "a workspace reads the key instead of computing it: {writers:?}"
        );

        assert!(
            !tape
                .instrs
                .iter()
                .any(|i| matches!(i, Instr::Ramp { .. } | Instr::Un { .. }))
        );

        let p = prog.parameter_vector(&HashMap::new()).unwrap();
        for _ in 0..2 {
            let (mut ws, mut du) = (prog.new_workspace(), [f64::NAN]);
            prog.eval_into(
                &[0.0],
                &[],
                &p,
                0.0,
                &prog.default_forcing(),
                &mut du,
                &mut ws,
            )
            .unwrap();
            // w[1], the two rows of 2020, and want[2].
            assert_eq!(du, [2026.0]);
        }
        assert_eq!(FOLDS.get(), 1);
    }

    #[test]
    fn named_axes_hold_only_loops_that_fit_their_sets() {
        let sizes: HashMap<String, i64> = [("x", 8), ("x_nodes", 9), ("y", 7)]
            .into_iter()
            .map(|(k, n)| (k.to_string(), n))
            .collect();
        let x = names(&["x"]);
        // The whole set, and a loop over part of it, are on `x`.
        assert_eq!(axis_set_names(Some(&x), &[8], &sizes), x);
        assert_eq!(axis_set_names(Some(&x), &[7], &sizes), x);
        // A loop past `x`'s cells is not on `x`: its size names it.
        assert_eq!(axis_set_names(Some(&x), &[9], &sizes), names(&["x_nodes"]));
        // A face set is named at its own size.
        let faces = names(&["x_nodes"]);
        assert_eq!(axis_set_names(Some(&faces), &[9], &sizes), faces);
        // A set of no recorded size has nothing to contradict.
        let z = names(&["z"]);
        assert_eq!(axis_set_names(Some(&z), &[5], &sizes), z);
        assert_eq!(axis_set_names(None, &[7], &sizes), names(&["y"]));
        assert!(axis_set_names(None, &[5], &sizes).is_empty());
    }

    /// `F` declared over `x` and defined over `F[2:n]`, with `F[1]` set to 0:
    /// the rule's loop lies inside `x`, so `F` is cut along `x` over all of
    /// `x`'s cells.
    #[test]
    fn an_observed_defined_over_part_of_its_set_is_cut_along_it() {
        let n = 8;
        let ix = |v: &str, i: serde_json::Value| json!({"op": "index", "args": [v, i]});
        let faq = |lhs, rhs, ranges: serde_json::Value| {
            json!({
                "lhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": ranges, "expr": lhs},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i"], "ranges": ranges, "expr": rhs}
            })
        };
        let doc = json!({
            "esm": "2.0.0",
            "metadata": {"name": "split", "authors": ["test"]},
            "index_sets": {"x": {"kind": "interval", "size": n}},
            "models": {"M": {
                "variables": {
                    "u": {"type": "unknown", "units": "1", "shape": ["x"], "default": 1.0},
                    "F": {"type": "unknown", "units": "1", "shape": ["x"]}
                },
                "equations": [
                    faq(ix("F", json!("i")), json!({"op": "*", "args": [2.0, ix("u", json!("i"))]}),
                        json!({"i": [2, n]})),
                    json!({"lhs": ix("F", json!(1)), "rhs": 0.0}),
                    faq(json!({"op": "D", "args": [ix("u", json!("i"))], "wrt": "t"}),
                        ix("F", json!("i")), json!({"i": {"from": "x"}}))
                ]
            }}
        });
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(&doc),
            (0.0, 1.0),
            crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        let prog = crate::rhs_program(&prob).expect("program");
        let dec = Decomposition {
            axes: vec![AxisCut {
                index_set: "x".to_string(),
                period: None,
            }],
            faces: Vec::new(),
        };
        let infos = var_infos(&prog, &dec);
        for v in ["M.F", "M.u"] {
            match infos[v].axes.as_slice() {
                [AxisSpec::Cut { set, hi, .. }] => {
                    assert_eq!((set.as_str(), *hi), ("x", n), "{v}")
                }
                other => panic!("{v}: {other:?}"),
            }
        }
    }
}
