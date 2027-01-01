//! Named, switchable optimization passes (esm-libraries-spec §2.5.14).
//!
//! A pass is a transformation a build applies on the way from a document to a
//! program. Every pass has a name, a place in a fixed order, a default (on or
//! off), and a statement of what it may change in a result. There are two
//! levels:
//!
//! * a **document pass** rewrites the document's expression trees before any
//!   compiler sees them, so every compiler (`native`, `xla`, `interpreter`)
//!   consumes the rewritten tree and they agree by construction. The set of
//!   document passes, their order and their defaults are specified, and every
//!   binding applies the same set;
//! * a **backend pass** changes how one backend executes the program and never
//!   what it computes. It belongs to the backends it lists
//!   ([`PassInfo::backends`]): in this binding the tape executor (`"tape"`,
//!   what `native` runs) and the XLA emitter (`"xla"`, which lowers a tape
//!   built without the passes that only prepare the tape executor's fused
//!   groups and lane programs). A pass may change what a backend does at run
//!   time as well as what it builds, subject to its declared result effect;
//!   its build-time decisions then live in the program it hands that backend's
//!   executor (for the tape, in [`crate::simulate_array::tape`]'s program
//!   tables). A backend a pass does not list never runs it, so a pass made for
//!   a central processor need not exist for a backend that runs on a graphics
//!   processor.
//!
//! A build takes its switches through [`crate::ProblemOptions::passes`] and
//! reports what ran in [`crate::CompilerReport::passes`]: for each pass of the
//! build's compiler, whether it ran and how often it fired.
//!
//! The switches are a value, not an environment: a host that builds many
//! documents (a plan of an integrator) holds one [`PassSwitches`] and sets it
//! on every build, on every target, `wasm32` included.

use std::fmt;

/// Whether a pass rewrites the document or the program of one compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassLevel {
    /// Rewrites the document's expression trees before any compiler sees them.
    Document,
    /// Changes how one compiler executes the program, never what it computes.
    Backend,
}

impl PassLevel {
    /// `"document"` or `"backend"`.
    pub fn as_str(self) -> &'static str {
        match self {
            PassLevel::Document => "document",
            PassLevel::Backend => "backend",
        }
    }
}

/// What a pass may change in a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassEffect {
    /// Nothing: every value is bit for bit the value without the pass.
    Nothing,
    /// The last bits of a value. Only a document pass may say this, because
    /// every compiler then computes from the same rewritten tree.
    LastBits,
    /// Which NaN a NaN result is: every value that is not NaN keeps its bits,
    /// and a NaN stays a NaN, but its sign and payload may differ.
    NanPayload,
}

impl PassEffect {
    /// `"nothing"`, `"last_bits"`, or `"nan_payload"`.
    pub fn as_str(self) -> &'static str {
        match self {
            PassEffect::Nothing => "nothing",
            PassEffect::LastBits => "last_bits",
            PassEffect::NanPayload => "nan_payload",
        }
    }
}

/// One pass: its name, level, default and what it may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassInfo {
    /// The name a switch and a report use.
    pub name: &'static str,
    /// Document or backend.
    pub level: PassLevel,
    /// The backends a backend pass exists for: `"tape"` (the tape executor,
    /// what `native` runs) and `"xla"` (the XLA emitter). A build for a
    /// backend not listed never runs the pass, whatever its switch says.
    /// Empty for a document pass, which every compiler consumes.
    pub backends: &'static [&'static str],
    /// Whether the pass runs when no switch names it.
    pub default_on: bool,
    /// What the pass may change in a result.
    pub may_change: PassEffect,
    /// One line on what the pass does.
    pub summary: &'static str,
}

/// The passes of this binding, by position in [`PASSES`] (the order they run).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum Pass {
    ProjectionPushdown = 0,
    PowerLowering,
    Simplification,
    ValueNumbering,
    CountFold,
    StaticSelect,
    SparseContraction,
    CoveredRegions,
    ConstDedup,
    ScanReads,
    StateLayout,
    SumLayout,
    SweepLayout,
    Reroll,
    Narrow,
    ReadAxes,
    SharedConstants,
    TableSum,
    Prune,
    Fuse,
    TakenBranch,
    DecidedSelect,
    UnreadRows,
    CallBatching,
    SmallerBatches,
    KeptReach,
}

impl Pass {
    /// Every pass, in [`PASSES`] order.
    pub(crate) const ALL: [Pass; 26] = [
        Pass::ProjectionPushdown,
        Pass::PowerLowering,
        Pass::Simplification,
        Pass::ValueNumbering,
        Pass::CountFold,
        Pass::StaticSelect,
        Pass::SparseContraction,
        Pass::CoveredRegions,
        Pass::ConstDedup,
        Pass::ScanReads,
        Pass::StateLayout,
        Pass::SumLayout,
        Pass::SweepLayout,
        Pass::Reroll,
        Pass::Narrow,
        Pass::ReadAxes,
        Pass::SharedConstants,
        Pass::TableSum,
        Pass::Prune,
        Pass::Fuse,
        Pass::TakenBranch,
        Pass::DecidedSelect,
        Pass::UnreadRows,
        Pass::CallBatching,
        Pass::SmallerBatches,
        Pass::KeptReach,
    ];

    pub(crate) fn info(self) -> &'static PassInfo {
        &PASSES[self as usize]
    }

    fn bit(self) -> u32 {
        1 << (self as u32)
    }

    /// Whether the pass exists for `backend` (`"tape"` or `"xla"`).
    pub(crate) fn serves(self, backend: &str) -> bool {
        self.info().backends.contains(&backend)
    }
}

/// The tape executor alone.
const TAPE: &[&str] = &["tape"];
/// The tape executor, and the XLA emitter, which lowers the same tape.
const BOTH: &[&str] = &["tape", "xla"];

/// Every pass of this binding, in the order a build runs them: the document
/// passes first (esm-libraries-spec §2.5.14 fixes their names, order and
/// defaults for every binding), then the tape's backend passes.
pub const PASSES: [PassInfo; 26] = [
    PassInfo {
        name: "projection_pushdown",
        level: PassLevel::Document,
        backends: &[],
        default_on: false,
        may_change: PassEffect::Nothing,
        summary: "the projection-pushdown desugar of a binning `faq` over loaded records \
                  (CONFORMANCE_SPEC §5.5.7); `pushdown_rewrite` is the same switch",
    },
    PassInfo {
        name: "power_lowering",
        level: PassLevel::Document,
        backends: &[],
        default_on: true,
        may_change: PassEffect::LastBits,
        summary: "a power whose exponent is a literal multiple of one half between -4 and 4 \
                  becomes multiplications, a division and a square root (esm-libraries-spec \
                  §2.5.14, \"Power lowering\")",
    },
    PassInfo {
        name: "simplification",
        level: PassLevel::Document,
        backends: &[],
        default_on: true,
        may_change: PassEffect::NanPayload,
        summary: "exact algebraic rewrites: double negation, signs, identities with one and \
                  zero, exact literal folds, and an `ifelse` whose condition is known or \
                  repeated (esm-libraries-spec §2.5.14, \"Simplification\")",
    },
    PassInfo {
        name: "value_numbering",
        level: PassLevel::Backend,
        backends: BOTH,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "lowering shares a sub-tree it has already lowered over the same box, \
                  within a rule and, for build-time values, across rules",
    },
    PassInfo {
        name: "count_fold",
        level: PassLevel::Backend,
        backends: BOTH,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a rank-0 `faq` summing `ifelse(axis[k] REL x, 1, 0)` is lowered to one \
                  count of the axis window instead of the fold",
    },
    PassInfo {
        name: "static_select",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a select whose condition is known when the program is built (indices, \
                  literals, arrays the build knows) and uniform across its box lowers \
                  only the selected operand",
    },
    PassInfo {
        name: "sparse_contraction",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::NanPayload,
        summary: "a sum or product over a range lists, when the program is built, only the \
                  terms a factor known then does not make the reduction's identity (a zero \
                  factor of a sum, a zero exponent of a product, a filter or select to the \
                  identity), and keeps a sum's infinite and NaN results with a guard",
    },
    PassInfo {
        name: "covered_regions",
        level: PassLevel::Backend,
        backends: BOTH,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a `makearray` region holding a literal that a later region covers entirely \
                  is not lowered, and an array left with one region over its whole box is \
                  that region's value",
    },
    PassInfo {
        name: "const_dedup",
        level: PassLevel::Backend,
        backends: BOTH,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "one copy of each repeated pure instruction of the build-time section",
    },
    PassInfo {
        name: "scan_reads",
        level: PassLevel::Backend,
        // XLA can reassociate the reduction that supplies the last row.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "reads of a scan `makearray` that the scan itself answers become reads of \
                  the scan",
    },
    PassInfo {
        name: "state_layout",
        level: PassLevel::Backend,
        backends: BOTH,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "the program is stored axis-reversed so its boxes agree with the \
                  column-major state vector",
    },
    PassInfo {
        name: "sum_layout",
        level: PassLevel::Backend,
        // The sums run term by term over rows of lanes, which suits a central
        // processor's executor. XLA compiles and runs the program slower for
        // it (EarthSciIntegrator#521), so the emitter keeps the lowered form.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "extend axis reversal to programs that sum over several axes or \
                  over a list of terms (needs `state_layout`). Only sums evaluated on each call \
                  count toward the minimum row length",
    },
    PassInfo {
        name: "sweep_layout",
        level: PassLevel::Backend,
        // The emitter's loop keeps its array in the frame's own axis order.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "extend axis reversal to programs with a recurrence, whose cells stay in \
                  the order of their document (needs `state_layout`)",
    },
    PassInfo {
        name: "reroll",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "scalar instructions repeated with one structure become one lane program",
    },
    PassInfo {
        name: "narrow",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a build-time value that varies along only some axes of its box is kept at \
                  its natural size and read with stride 0 along the rest, as is a data \
                  subscript the call broadcasts over a table read",
    },
    PassInfo {
        name: "read_axes",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "arithmetic of the call that does not vary along some axes of its box is \
                  computed once along them and read with stride 0",
    },
    PassInfo {
        name: "shared_constants",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a constant table is read where the program holds it, shared by every \
                  execution context, instead of copied into each context's storage",
    },
    PassInfo {
        name: "table_sum",
        level: PassLevel::Backend,
        // How a processor's loops walk the box; an accelerator reads the table
        // as its compiler arranges.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a sum of products with one factor read at a position of the innermost axis \
                  reads it inside the sum instead of writing the reads over the whole box",
    },
    PassInfo {
        name: "prune",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "observeds no derivative reads move after the derivative part, which a \
                  right-hand-side call runs alone",
    },
    PassInfo {
        name: "fuse",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "elementwise instructions over one box run as one fused group, with \
                  build-time broadcasts moved next to their readers",
    },
    PassInfo {
        name: "taken_branch",
        level: PassLevel::Backend,
        // A run-time decision of a central processor's executor: an
        // accelerator program keeps every select (EarthSciIntegrator#293).
        // Off by default: on the chemistry column the cells of a chunk
        // rarely agree on a select's side, so the condition checks cost
        // more than the spans they skip; it is kept to be switched on and
        // measured.
        backends: TAPE,
        default_on: false,
        may_change: PassEffect::Nothing,
        summary: "inside a fused group, the operations only one operand of a select reads \
                  run as one span, which a chunk of elements skips when none of its \
                  elements takes that operand (needs `fuse`)",
    },
    PassInfo {
        name: "decided_select",
        level: PassLevel::Backend,
        // A list of operations per row of a processor's loops: an accelerator
        // program keeps one form for the whole box.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "inside a fused group over short rows, a select whose condition the build \
                  knows along a row is replaced there by the operand it takes, and what \
                  nothing reads any more is left out (without `fuse` it finds nothing)",
    },
    PassInfo {
        name: "unread_rows",
        level: PassLevel::Backend,
        // Rows are left out of a processor's loops; an accelerator program
        // keeps its boxes.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "arithmetic and table sums are left out for the rows of a value that no \
                  instruction, output or fault can depend on (without `fuse` it finds nothing)",
    },
    PassInfo {
        name: "call_batching",
        level: PassLevel::Backend,
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "independent calls of one operator definition run as one batched execution",
    },
    PassInfo {
        name: "smaller_batches",
        level: PassLevel::Backend,
        // A choice of the central processor's executor among programs of
        // fixed batches: an accelerator runs the full batch with its
        // padding lanes (EarthSciIntegrator#264's rules).
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "a cell program is also built at a quarter of its capacity, a sixteenth, \
                  and so on down to one cell, and a batch of fewer cells runs at the smallest that \
                  holds it instead of computing padding lanes",
    },
    PassInfo {
        name: "kept_reach",
        level: PassLevel::Backend,
        // A decision the executor makes between calls, outside the
        // kernels; an accelerator program keeps its sections as they are.
        backends: TAPE,
        default_on: true,
        may_change: PassEffect::Nothing,
        summary: "when parameters or the forcing change, the build-time and forcing \
                  sections run again only as far as a changed input reaches",
    },
];

/// The passes of this binding, in the order a build runs them.
pub fn optimization_passes() -> &'static [PassInfo] {
    &PASSES
}

/// A pass name no binding defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownPass {
    /// The name as given.
    pub name: String,
}

impl fmt::Display for UnknownPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no optimization pass is named `{}`; the passes are ",
            self.name
        )?;
        for (i, p) in PASSES.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            f.write_str(p.name)?;
        }
        Ok(())
    }
}

impl std::error::Error for UnknownPass {}

/// The text form's name of [`PassSwitches::read_axes_min_saved`].
const READ_AXES_SETTING: &str = "read_axes.min_saved";

/// The default of [`PassSwitches::read_axes_min_saved`].
const READ_AXES_MIN_SAVED: u32 = 4096;

/// The text form's name of [`PassSwitches::state_layout_min_row`].
const STATE_LAYOUT_SETTING: &str = "state_layout.min_row";

/// The default of [`PassSwitches::state_layout_min_row`].
const STATE_LAYOUT_MIN_ROW: u32 = 32;

/// Which passes a build runs: each pass's default, except where a switch says
/// otherwise.
///
/// A small `Copy` value, so a host that builds many documents keeps one and
/// sets it on every [`crate::ProblemOptions`]. Its text form, `fuse=off,
/// narrow=off`, is what [`PassSwitches::parse`] reads and `Display` writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PassSwitches {
    /// A bit per pass a switch names.
    set: u32,
    /// For a named pass: on (1) or off (0).
    on: u32,
    /// [`Self::read_axes_min_saved`].
    read_axes_min_saved: u32,
    /// [`Self::state_layout_min_row`].
    state_layout_min_row: u32,
}

impl Default for PassSwitches {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl PassSwitches {
    /// Every pass at its default.
    pub const DEFAULT: PassSwitches = PassSwitches {
        set: 0,
        on: 0,
        read_axes_min_saved: READ_AXES_MIN_SAVED,
        state_layout_min_row: STATE_LAYOUT_MIN_ROW,
    };

    /// Every pass at its default.
    pub fn new() -> Self {
        Self::DEFAULT
    }

    fn lookup(name: &str) -> Result<Pass, UnknownPass> {
        Pass::ALL
            .into_iter()
            .find(|p| p.info().name == name)
            .ok_or_else(|| UnknownPass {
                name: name.to_string(),
            })
    }

    /// Switch the pass `name` on or off. An unknown name is refused, never
    /// ignored: a misspelled switch would otherwise measure nothing.
    pub fn set(&mut self, name: &str, on: bool) -> Result<&mut Self, UnknownPass> {
        self.set_pass(Self::lookup(name)?, on);
        Ok(self)
    }

    /// [`Self::set`] by value.
    pub fn with(mut self, name: &str, on: bool) -> Result<Self, UnknownPass> {
        self.set(name, on)?;
        Ok(self)
    }

    /// Every pass of `level` off.
    pub fn all_off(mut self, level: PassLevel) -> Self {
        for p in Pass::ALL {
            if p.info().level == level {
                self.set_pass(p, false);
            }
        }
        self
    }

    pub(crate) fn set_pass(&mut self, p: Pass, on: bool) {
        self.set |= p.bit();
        if on {
            self.on |= p.bit();
        } else {
            self.on &= !p.bit();
        }
    }

    /// Whether the pass `name` runs under these switches.
    pub fn is_on(&self, name: &str) -> Result<bool, UnknownPass> {
        Ok(self.on(Self::lookup(name)?))
    }

    /// Whether a switch names the pass `name` (rather than leaving it at its
    /// default).
    pub fn is_set(&self, name: &str) -> Result<bool, UnknownPass> {
        Ok(self.set & Self::lookup(name)?.bit() != 0)
    }

    pub(crate) fn on(&self, p: Pass) -> bool {
        if self.set & p.bit() != 0 {
            self.on & p.bit() != 0
        } else {
            p.info().default_on
        }
    }

    /// The `read_axes` pass's one setting: the fewest elements a value it moves
    /// must save. A moved value costs an instruction of its own in every call,
    /// which a call of one lane never earns back and a wide one does.
    pub fn read_axes_min_saved(&self) -> u32 {
        self.read_axes_min_saved
    }

    /// Set [`Self::read_axes_min_saved`]; the text form is
    /// `read_axes.min_saved=<elements>`.
    pub fn with_read_axes_min_saved(mut self, elements: u32) -> Self {
        self.read_axes_min_saved = elements;
        self
    }

    /// The minimum row length for axis reversal by `state_layout`. Among sums
    /// over several axes or over a list of terms evaluated on each call, the
    /// sum with the most terms decides. Its result's first axis gives the row
    /// length (the number of lanes in a lane program). Short rows do not earn
    /// back the fixed cost per row.
    ///
    /// If no such sum runs on each call, the minimum does not apply. With
    /// `sum_layout` off, any such sum anywhere in the program prevents reversal.
    pub fn state_layout_min_row(&self) -> u32 {
        self.state_layout_min_row
    }

    /// Set [`Self::state_layout_min_row`]; the text form is
    /// `state_layout.min_row=<elements>`.
    pub fn with_state_layout_min_row(mut self, elements: u32) -> Self {
        self.state_layout_min_row = elements;
        self
    }

    /// A bit per pass that runs, and both settings. Two switch sets that
    /// run the same passes with the same settings
    /// (one naming a pass at its default, one leaving it unnamed) agree here,
    /// which is what a cache of built programs keys on.
    pub(crate) fn effective(&self) -> (u32, u32, u32) {
        let on = Pass::ALL
            .into_iter()
            .filter(|&p| self.on(p))
            .fold(0, |m, p| m | p.bit());
        (on, self.read_axes_min_saved, self.state_layout_min_row)
    }

    pub(crate) fn explicitly_off(&self, p: Pass) -> bool {
        self.set & p.bit() != 0 && self.on & p.bit() == 0
    }

    /// Read the text form: comma-separated `name=on` / `name=off` (also
    /// `true`/`false`, `1`/`0`), `read_axes.min_saved=<elements>` and
    /// `state_layout.min_row=<elements>`. Spaces around the parts are ignored
    /// and an empty string sets nothing.
    pub fn parse(text: &str) -> Result<Self, PassSwitchError> {
        let mut s = Self::DEFAULT;
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (name, value) = part
                .split_once('=')
                .ok_or_else(|| PassSwitchError::Malformed(part.to_string()))?;
            let setting = match name.trim() {
                READ_AXES_SETTING => Some(&mut s.read_axes_min_saved),
                STATE_LAYOUT_SETTING => Some(&mut s.state_layout_min_row),
                _ => None,
            };
            if let Some(setting) = setting {
                *setting = value
                    .trim()
                    .parse()
                    .map_err(|_| PassSwitchError::Malformed(part.to_string()))?;
                continue;
            }
            let on = match value.trim() {
                "on" | "true" | "1" => true,
                "off" | "false" | "0" => false,
                _ => return Err(PassSwitchError::Malformed(part.to_string())),
            };
            s.set(name.trim(), on).map_err(PassSwitchError::Unknown)?;
        }
        Ok(s)
    }

    /// The switches a caller set, in pass order.
    pub fn explicit(&self) -> impl Iterator<Item = (&'static str, bool)> + '_ {
        Pass::ALL
            .into_iter()
            .filter(|p| self.set & p.bit() != 0)
            .map(|p| (p.info().name, self.on & p.bit() != 0))
    }
}

impl fmt::Display for PassSwitches {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (name, on)) in self.explicit().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            write!(f, "{name}={}", if on { "on" } else { "off" })?;
        }
        let mut comma = if self.set == 0 { "" } else { "," };
        for (name, value, default) in [
            (
                READ_AXES_SETTING,
                self.read_axes_min_saved,
                READ_AXES_MIN_SAVED,
            ),
            (
                STATE_LAYOUT_SETTING,
                self.state_layout_min_row,
                STATE_LAYOUT_MIN_ROW,
            ),
        ] {
            if value != default {
                write!(f, "{comma}{name}={value}")?;
                comma = ",";
            }
        }
        Ok(())
    }
}

impl std::str::FromStr for PassSwitches {
    type Err = PassSwitchError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Why [`PassSwitches::parse`] refused its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassSwitchError {
    /// A part that is not `name=on` or `name=off`.
    Malformed(String),
    /// A name no pass has.
    Unknown(UnknownPass),
}

impl fmt::Display for PassSwitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PassSwitchError::Malformed(p) => {
                write!(
                    f,
                    "`{p}` is not a pass switch; write `name=on` or `name=off`"
                )
            }
            PassSwitchError::Unknown(u) => u.fmt(f),
        }
    }
}

impl std::error::Error for PassSwitchError {}

/// What one pass did in one build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassRecord {
    /// The pass's name.
    pub name: &'static str,
    /// Document or backend.
    pub level: PassLevel,
    /// The backend the build ran a backend pass for (`"tape"` or `"xla"`);
    /// `None` for a document pass.
    pub backend: Option<&'static str>,
    /// Whether the pass ran. A pass that ran may have found nothing to do.
    pub ran: bool,
    /// How often it changed something: `projection_pushdown`, the models it
    /// rewrote; `power_lowering`, the powers it rewrote; `simplification`, the
    /// rule applications; a backend pass, the
    /// sub-trees, instructions, slots or calls it rewrote (each pass's own
    /// unit, named in its module). `0` when it did not run.
    pub fired: u64,
}

/// Per pass, how often it fired in one build (indexed by [`Pass`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PassCounts {
    ran: u32,
    fired: [u64; Pass::ALL.len()],
}

impl PassCounts {
    /// Note that `p` ran and fired `n` times.
    pub(crate) fn note(&mut self, p: Pass, n: usize) {
        self.ran |= p.bit();
        self.fired[p as usize] += n as u64;
    }

    /// Add another build's counts (a function program's into its caller's).
    pub(crate) fn absorb(&mut self, other: &PassCounts) {
        self.ran |= other.ran;
        for (a, b) in self.fired.iter_mut().zip(other.fired) {
            *a += b;
        }
    }

    /// The records of the document passes, in pass order.
    pub(crate) fn document_records(&self) -> Vec<PassRecord> {
        self.records(PassLevel::Document, None)
    }

    /// The records of the backend passes that exist for `backend`, in pass
    /// order.
    pub(crate) fn backend_records(&self, backend: &'static str) -> Vec<PassRecord> {
        self.records(PassLevel::Backend, Some(backend))
    }

    /// The records of a program built from a Problem: the Problem's document
    /// records (`document`, its records of every level are given; only the
    /// document ones are kept), then the backend records of these counts for
    /// `backend`.
    pub(crate) fn program_records(
        &self,
        document: &[PassRecord],
        backend: &'static str,
    ) -> Vec<PassRecord> {
        let mut out: Vec<PassRecord> = document
            .iter()
            .filter(|r| r.level == PassLevel::Document)
            .copied()
            .collect();
        out.extend(self.backend_records(backend));
        out
    }

    fn records(&self, level: PassLevel, backend: Option<&'static str>) -> Vec<PassRecord> {
        Pass::ALL
            .into_iter()
            .filter(|p| p.info().level == level && backend.is_none_or(|b| p.serves(b)))
            .map(|p| PassRecord {
                name: p.info().name,
                level,
                backend,
                ran: self.ran & p.bit() != 0,
                fired: self.fired[p as usize],
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_is_in_pass_order_and_names_are_unique() {
        for (i, p) in Pass::ALL.iter().enumerate() {
            assert_eq!(*p as usize, i);
        }
        let mut names: Vec<_> = PASSES.iter().map(|p| p.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), PASSES.len());
        // Document passes come first: they run before any compiler.
        let first_backend = PASSES
            .iter()
            .position(|p| p.level == PassLevel::Backend)
            .unwrap();
        assert!(
            PASSES[first_backend..]
                .iter()
                .all(|p| p.level == PassLevel::Backend)
        );
        // A backend pass never changes a value that is not NaN.
        assert!(
            PASSES
                .iter()
                .filter(|p| p.level == PassLevel::Backend)
                .all(|p| p.may_change != PassEffect::LastBits)
        );
    }

    #[test]
    fn switches_default_set_parse_and_print() {
        let s = PassSwitches::new();
        assert!(s.is_on("fuse").unwrap());
        assert!(!s.is_on("projection_pushdown").unwrap());
        let s = PassSwitches::parse(" fuse=off, projection_pushdown = on ,").unwrap();
        assert!(!s.is_on("fuse").unwrap());
        assert!(s.is_on("projection_pushdown").unwrap());
        assert!(s.is_on("narrow").unwrap());
        assert_eq!(s.to_string(), "projection_pushdown=on,fuse=off");
        assert_eq!(PassSwitches::parse(&s.to_string()).unwrap(), s);
        assert!(matches!(
            PassSwitches::parse("fusion=off"),
            Err(PassSwitchError::Unknown(_))
        ));
        assert!(matches!(
            PassSwitches::parse("fuse"),
            Err(PassSwitchError::Malformed(_))
        ));
        assert!(PassSwitches::new().set("nope", false).is_err());
        let off = PassSwitches::new().all_off(PassLevel::Backend);
        assert!(
            PASSES
                .iter()
                .filter(|p| p.level == PassLevel::Backend)
                .all(|p| !off.is_on(p.name).unwrap())
        );
        assert!(!off.is_on("projection_pushdown").unwrap());
    }
}
