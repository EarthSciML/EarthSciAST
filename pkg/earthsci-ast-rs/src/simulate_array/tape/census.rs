//! The tape census: a read-only count of the work one call of a tape
//! program does, taken from its instruction stream.
//!
//! Nothing here runs a program or changes one. The census reads the
//! instructions of the section a call runs (the CONTINUOUS section's
//! right-hand-side part, [`TapeProgram::n_rhs`] instructions after the CONST
//! and SEGMENT sections, which a call re-runs only when the parameters or
//! the forcing set change) and counts, per call:
//!
//! - the instructions dispatched, by kind (a recurrence sweep's body once
//!   per cell of the sweep, a called function's instructions once per call),
//!   and the micro-operations of fused groups and lane instructions, by kind,
//!   once per dispatch of their group;
//! - the element operations: one per element an arithmetic kernel computes
//!   (a binary or unary kernel, a negation, a select, one step of a fold or
//!   a scan, two for a merged pair of binary kernels), by operation, and
//!   separately the elements data-movement instructions write (gathers,
//!   copies, fills, the writes of the derivative);
//! - how many of those element operations are calls of `pow`, `exp` and
//!   `log` (`log` counts natural and base-10 logarithms);
//! - the element operations that sit under a select (`ifelse` over arrays):
//!   both operands of a select are computed for every element, and one of
//!   them is discarded there. An operation belongs to the branch of a select
//!   when every path from it to the call's outputs passes through that
//!   operand of that select (its exclusive cone, which nests as the selects
//!   do). Which branch an element discards depends on the values, which the
//!   census does not read, so it reports two bounds: `discarded_min` takes,
//!   at every select, the branch whose discarded side is smallest, and
//!   `discarded_max` the largest, including potentially discarded work
//!   shared across regions. The work an element discards at the
//!   values of a call lies between the two when each branch's cone is
//!   computed element by element alongside the select (a cone that reaches
//!   through a reduction or a gather is counted whole on its side).
//!
//! A scalar `ifelse` the tape lowers to a jump ([`Instr::JmpIfZero`]) runs
//! only its taken branch: the census counts both branches' instructions, and
//! reports the element operations inside jump regions as `behind_jumps`, so
//! the reader can tell how much of the count may not run.

use super::super::{BinCode, UnCode};
use super::ir::*;
use smallvec::SmallVec;
use std::collections::BTreeMap;

/// The work one call of a compiled program does, counted from its
/// instruction stream (see the module documentation of
/// `simulate_array::tape::census`). All counts are per call.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TapeCensus {
    /// Instructions dispatched, in all.
    pub dispatches: u64,
    /// Instructions dispatched, by kind.
    pub instructions: BTreeMap<String, u64>,
    /// Micro-operations of fused groups and lane instructions, by kind,
    /// counted once per dispatch of their group (not per element).
    pub micro_ops: BTreeMap<String, u64>,
    /// Element operations of arithmetic, by operation.
    pub operations: BTreeMap<String, u64>,
    /// Element operations of arithmetic, in all.
    pub arithmetic: u64,
    /// Elements written by data-movement instructions (gathers, copies,
    /// fills, loads of inputs, writes of the derivative).
    pub moves: u64,
    /// Element calls of `pow`.
    pub pow: u64,
    /// Element calls of `exp`.
    pub exp: u64,
    /// Element calls of `log` (natural or base 10).
    pub log: u64,
    /// Element selects.
    pub selects: u64,
    /// Element operations of arithmetic in some branch of a select.
    pub under_select: u64,
    /// Element operations of arithmetic discarded by the selects, at the
    /// smallest choice of branches.
    pub discarded_min: u64,
    /// An upper bound including shared work that may be discarded.
    pub discarded_max: u64,
    /// Element operations of arithmetic whose result reaches no output of
    /// the call.
    pub unused: u64,
    /// Scalar jumps dispatched ([`Instr::JmpIfZero`]).
    pub jumps: u64,
    /// Element operations of arithmetic inside jump regions, both branches.
    pub behind_jumps: u64,
    /// Whether a long Count window's order, and thus its cost, is known
    /// only at runtime. Its query comparisons are counted at the scan cost.
    pub value_dependent_count: bool,
    /// Setup arithmetic, including called function sections primed once per
    /// context. Excluded from the steady-state counts above.
    pub primed_arithmetic: u64,
    /// The selects inside called functions.
    pub call_selects: CallSelects,
}

/// The selects inside the functions a program calls (operator bodies, each
/// compiled once for every call site), per call of the program: their element
/// selects and the arithmetic in their branches, by what their condition
/// depends on (indexed by [`CondDepends`]). A function's arguments count as
/// the state: what a call site passes is not known inside the body.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CallSelects {
    /// Element selects.
    pub select_ops: [u64; 3],
    /// Element operations of arithmetic in their branches, each counted at
    /// the innermost select it sits under.
    pub branch_work: [u64; 3],
}

impl CallSelects {
    fn add_scaled(&mut self, other: &CallSelects, k: u64) {
        for c in 0..3 {
            self.select_ops[c] += other.select_ops[c] * k;
            self.branch_work[c] += other.branch_work[c] * k;
        }
    }

    /// The selects of one call of `func`, those of the functions it calls
    /// included.
    fn of(census: &TapeCensus, graph: &Graph, regions: &Regions) -> CallSelects {
        let mut out = census.call_selects;
        // Each live select opens two consecutive regions.
        for &(select, _) in regions.opened_by.iter().skip(1).step_by(2) {
            let graph_node = &graph.nodes[select as usize];
            out.select_ops[graph_node.depends as usize] += graph_node.arithmetic;
        }
        for (graph_node, &r) in graph.nodes.iter().zip(&regions.region) {
            if r != 0 && r != DEAD && !graph_node.behind_jump {
                let (select, _) = regions.opened_by[r as usize];
                out.branch_work[graph.nodes[select as usize].depends as usize] +=
                    graph_node.arithmetic;
            }
        }
        out
    }
}

impl TapeCensus {
    /// Adds `k` times `other` to this census.
    pub fn add_scaled(&mut self, other: &TapeCensus, k: u64) {
        fn add_map(a: &mut BTreeMap<String, u64>, b: &BTreeMap<String, u64>, k: u64) {
            for (name, n) in b {
                *a.entry(name.clone()).or_insert(0) += n * k;
            }
        }
        self.dispatches += other.dispatches * k;
        add_map(&mut self.instructions, &other.instructions, k);
        add_map(&mut self.micro_ops, &other.micro_ops, k);
        add_map(&mut self.operations, &other.operations, k);
        self.arithmetic += other.arithmetic * k;
        self.moves += other.moves * k;
        self.pow += other.pow * k;
        self.exp += other.exp * k;
        self.log += other.log * k;
        self.selects += other.selects * k;
        self.under_select += other.under_select * k;
        self.discarded_min += other.discarded_min * k;
        self.discarded_max += other.discarded_max * k;
        self.unused += other.unused * k;
        self.jumps += other.jumps * k;
        self.behind_jumps += other.behind_jumps * k;
        self.value_dependent_count |= k != 0 && other.value_dependent_count;
        self.primed_arithmetic += other.primed_arithmetic * k;
        self.call_selects.add_scaled(&other.call_selects, k);
    }
}

/// Which operand of its user a value is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// Any operand but a select's branches (a select's condition included).
    Plain,
    /// The operand a select takes where its condition is true.
    True,
    /// The operand a select takes where its condition is false.
    False,
}

/// One node of the data-flow graph of a call: an instruction, or a
/// micro-operation of a fused group or a lane instruction.
#[derive(Default)]
struct Node {
    /// Element operations of arithmetic it computes.
    arithmetic: u64,
    /// Its work may not run because a scalar jump chooses an arm.
    behind_jump: bool,
    /// The bounds of what a called function discards inside itself.
    inner_min: u64,
    inner_max: u64,
    /// Whether it is an output of the call (a write of the derivative, an
    /// export, a fault check, a jump's condition).
    sink: bool,
    /// Whether it is a select (whose branch operands open two regions).
    select: bool,
    /// Of `arithmetic`, the calls of `pow`, `exp` and `log`.
    costly: [u64; 3],
    /// For a select instruction a call runs once, outside any recurrence
    /// sweep, jump region or fused group: its position in the program, where
    /// [`select_census`] finds what its condition held.
    select_pc: Option<u32>,
    /// For a select, what its condition depends on.
    depends: CondDepends,
    /// Output of a top-level elementwise instruction. Only equal-shaped
    /// slots on both ends of a dependency preserve its element mapping.
    elementwise_out: Option<SlotId>,
}

/// The region of a node whose value reaches no output of the call.
const DEAD: u32 = u32::MAX;

/// The regions of a call's data-flow graph ([`Graph::regions`]).
struct Regions {
    /// Per node, its region: the innermost branch every path from it to the
    /// call's outputs passes through (0, the root, when there is none), or
    /// [`DEAD`].
    region: Vec<u32>,
    /// Per region, the region it lies in (the root's is itself).
    parent: Vec<u32>,
    /// Per select node, the regions of its true and false operands.
    branches: Vec<(u32, u32)>,
    /// Per region, the select node that opened it and which operand it is
    /// (the root's is `(u32::MAX, true)`).
    opened_by: Vec<(u32, bool)>,
    /// Per node, whether a use the region guarantees needs it.
    needed_in_region: Vec<bool>,
}

/// The data-flow graph of one call, in program order.
#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    /// Per node, its users and which of their operands it is.
    uses: Vec<Vec<(u32, Side)>>,
}

impl Graph {
    fn node(&mut self, n: Node) -> u32 {
        self.nodes.push(n);
        self.uses.push(Vec::new());
        (self.nodes.len() - 1) as u32
    }

    fn read(&mut self, producers: &[u32], user: u32, side: Side) {
        for &p in producers {
            self.uses[p as usize].push((user, side));
        }
    }

    /// Every node's region, with the tree of regions: see [`Regions`].
    fn regions(&self) -> Regions {
        let n = self.nodes.len();
        // Regions: 0 is the root (work with no exclusive branch); every other is
        // one branch of one select, inside the region of the select itself.
        let mut parent: Vec<u32> = vec![0];
        let mut depth: Vec<u32> = vec![0];
        let mut region = vec![DEAD; n];
        let mut needed_in_region = vec![false; n];
        let mut branches = vec![(0u32, 0u32); n];
        let mut opened_by: Vec<(u32, bool)> = vec![(u32::MAX, true)];
        let lca = |mut a: u32, mut b: u32, parent: &[u32], depth: &[u32]| {
            while depth[a as usize] > depth[b as usize] {
                a = parent[a as usize];
            }
            while depth[b as usize] > depth[a as usize] {
                b = parent[b as usize];
            }
            while a != b {
                a = parent[a as usize];
                b = parent[b as usize];
            }
            a
        };
        for x in (0..n).rev() {
            let mut r = if self.nodes[x].sink { 0 } else { DEAD };
            for &(user, side) in &self.uses[x] {
                let ru = region[user as usize];
                if ru == DEAD {
                    continue;
                }
                let re = match side {
                    Side::Plain => ru,
                    Side::True => branches[user as usize].0,
                    Side::False => branches[user as usize].1,
                };
                r = if r == DEAD {
                    re
                } else {
                    lca(r, re, &parent, &depth)
                };
            }
            region[x] = r;
            // A plain use in the same region, or the select operand that
            // opened this region, can make this value necessary here.
            needed_in_region[x] = self.nodes[x].sink
                || self.uses[x].iter().any(|&(user, side)| {
                    let user = user as usize;
                    needed_in_region[user]
                        && r == match side {
                            Side::Plain => region[user],
                            Side::True => branches[user].0,
                            Side::False => branches[user].1,
                        }
                });
            if r != DEAD && self.nodes[x].select {
                let d = depth[r as usize] + 1;
                parent.push(r);
                depth.push(d);
                parent.push(r);
                depth.push(d);
                let a = (parent.len() - 2) as u32;
                branches[x] = (a, a + 1);
                opened_by.push((x as u32, true));
                opened_by.push((x as u32, false));
            }
        }
        Regions {
            region,
            parent,
            branches,
            opened_by,
            needed_in_region,
        }
    }

    /// The bounds of the discarded work and the work under any select:
    /// `(discarded_min, discarded_max, under_select, unused)`.
    fn discarded(&self, regions: &Regions) -> (u64, u64, u64, u64) {
        let Regions {
            region,
            parent,
            branches,
            needed_in_region,
            ..
        } = regions;
        let n = self.nodes.len();
        let n_regions = parent.len();
        // Each region's work, its own and its subregions' (a subregion is
        // made after its parent, so has a larger number).
        let mut weight = vec![0u64; n_regions];
        let mut inner = vec![(0u64, 0u64); n_regions];
        let mut unused = 0u64;
        for x in 0..n {
            let r = region[x];
            if r == DEAD {
                unused += self.nodes[x].arithmetic;
                continue;
            }
            weight[r as usize] += self.nodes[x].arithmetic;
            inner[r as usize].0 += self.nodes[x].inner_min;
            inner[r as usize].1 += self.nodes[x].inner_max;
            // Shared work is charged in its common region. It may all be
            // discarded there when it has no use guaranteed by that region.
            if !needed_in_region[x] {
                inner[r as usize].1 += self.nodes[x].arithmetic - self.nodes[x].inner_max;
            }
        }
        for r in (1..n_regions).rev() {
            let p = parent[r] as usize;
            weight[p] += weight[r];
        }
        let under_select = weight[0]
            - self
                .nodes
                .iter()
                .zip(region)
                .filter(|(_, r)| **r == 0)
                .map(|(nd, _)| nd.arithmetic)
                .sum::<u64>();
        // The selects directly in each region.
        let mut selects_in: Vec<Vec<u32>> = vec![Vec::new(); n_regions];
        for x in 0..n {
            if region[x] != DEAD && self.nodes[x].select {
                selects_in[region[x] as usize].push(x as u32);
            }
        }
        // Bottom up: what a region discards when it runs, at the smallest
        // and the largest choice of branches.
        let mut low = vec![0u64; n_regions];
        let mut high = vec![0u64; n_regions];
        for r in (0..n_regions).rev() {
            let (mut lo, mut hi) = inner[r];
            for &s in &selects_in[r] {
                let (a, b) = branches[s as usize];
                let (a, b) = (a as usize, b as usize);
                // Taking the true branch discards the false one whole.
                let take_a = (weight[b] + low[a], weight[b] + high[a]);
                let take_b = (weight[a] + low[b], weight[a] + high[b]);
                lo += take_a.0.min(take_b.0);
                hi += take_a.1.max(take_b.1);
            }
            low[r] = lo;
            high[r] = hi;
        }
        (low[0], high[0], under_select, unused)
    }
}

/// Of `n` element operations named `name`, the calls of `pow`, `exp` and
/// `log`.
fn costly(name: &str, n: u64) -> [u64; 3] {
    match name {
        "Pow" => [n, 0, 0],
        "Exp" => [0, n, 0],
        "Ln" | "Log10" => [0, 0, n],
        _ => [0; 3],
    }
}

fn bin_name(op: BinCode) -> String {
    format!("{op:?}")
}

fn un_name(op: UnCode) -> String {
    format!("{op:?}")
}

/// The census of one call of `prog`: the instructions of its
/// right-hand-side part, with priming accounted for separately.
pub(crate) fn census(prog: &TapeProgram) -> TapeCensus {
    let (mut census, graph) = count(prog, &mut FunctionCensuses::default());
    set_discarded(&mut census, &graph, &graph.regions());
    census
}

fn set_discarded(census: &mut TapeCensus, graph: &Graph, regions: &Regions) {
    let (lo, hi, under, unused) = graph.discarded(regions);
    census.discarded_min = lo;
    census.discarded_max = hi;
    census.under_select = under;
    census.unused = unused;
}

// Function tables share program bodies, including across different callers.
type FunctionCensuses = std::collections::HashMap<*const TapeProgram, (TapeCensus, CallSelects)>;

/// The counts of one call of `prog` and the data-flow graph of its
/// right-hand-side part.
fn count(prog: &TapeProgram, functions: &mut FunctionCensuses) -> (TapeCensus, Graph) {
    let mut c = Counter {
        prog,
        census: TapeCensus::default(),
        graph: Graph::default(),
        def: vec![None; prog.tables.slots.len()],
        functions,
        primed_functions: Default::default(),
        pc: 0,
        observable: false,
        sweep_depth: 0,
        deps: vec![CondDepends::State; prog.tables.slots.len()],
        micro_deps: Default::default(),
    };
    let prime_end = (prog.n_const + prog.n_segment) as usize;
    let end = (prime_end + prog.n_rhs as usize).min(prog.instrs.len());
    if prime_end != 0 {
        c.walk(0..prime_end, 1, 0);
        let primed = std::mem::take(&mut c.census);
        c.census.primed_arithmetic = primed.arithmetic + primed.primed_arithmetic;
        c.graph = Graph::default();
        c.def.fill(None);
    }
    c.walk(prime_end..end, 1, 0);
    (c.census, c.graph)
}

/// What the condition of one select instruction held in one call, element
/// by element over the select's result (see [`select_census`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CondSeen {
    /// The select's position in the program.
    pub(crate) pc: u32,
    /// The shape of the select's result (empty for a scalar).
    pub(crate) shape: Vec<usize>,
    /// Per element of the result, in its storage order: whether the
    /// condition was nonzero, so the element took the true operand.
    pub(crate) taken_true: Vec<bool>,
}

/// What the condition of a select depends on, from the values its cone
/// reads (see [`SelectUse::depends`]). The order is the order of
/// refreshing: a condition that mixes classes takes the latest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CondDepends {
    /// Literals, arrays written in the document and index positions only:
    /// fixed when the program is built.
    Constant,
    /// Parameters or forcing data as well, but no state or time: fixed for
    /// a solve (a segment for discrete forcing), so known before the calls.
    Parameter,
    /// The state or the time: known only at each call. Also the default
    /// for a condition the census cannot follow (computed inside a fused
    /// group or a lane instruction).
    #[default]
    State,
}

impl CondDepends {
    /// The class's name: `constant`, `parameter` or `state`.
    pub fn as_str(self) -> &'static str {
        match self {
            CondDepends::Constant => "constant",
            CondDepends::Parameter => "parameter",
            CondDepends::State => "state",
        }
    }
}

/// One select of a [`SelectCensus`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SelectUse {
    /// The select instruction's position in the program, when a call runs it
    /// once at the top level of its instructions; `None` for a select inside
    /// a fused group, a lane program, a recurrence sweep or a jump region,
    /// whose condition is not observed.
    pub pc: Option<u32>,
    /// The elements of its result, per call.
    pub elements: u64,
    /// Of those, the elements whose condition was nonzero (`None` when not
    /// observed).
    pub taken_true: Option<u64>,
    /// What its condition depends on: the latest class its cone reads. The
    /// state and the time are [`CondDepends::State`]; a scalar parameter, a
    /// forcing entry (array parameters are read from the forcing buffer) or
    /// anything computed in the SEGMENT section is
    /// [`CondDepends::Parameter`]; literals, arrays written in the document
    /// and index positions are [`CondDepends::Constant`]. In a cell or lane
    /// program a cell's indices (`__cell_*`) count as constants and its
    /// pre-gathered inputs (`__lane_input_*`, parameters and data read at the
    /// cell) as parameters. A value behind a scalar jump takes the jump's
    /// condition's class too; a recurrence sweep's results and a function
    /// call's results count as state. A parameter the build folded into a
    /// literal counts as a constant.
    pub depends: CondDepends,
    /// The name of the rule the select was lowered from (`None` when not
    /// known).
    pub rule: Option<String>,
}

/// One branch (operand) of a select in a [`SelectCensus`]: the work whose
/// every path to the call's outputs passes through that operand.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BranchUse {
    /// Its select, an index into [`SelectCensus::selects`].
    pub select: usize,
    /// Whether it is the operand taken where the condition is nonzero.
    pub when_true: bool,
    /// The branch it lies in, an index into [`SelectCensus::branches`]
    /// (`None` at the top level).
    pub parent: Option<usize>,
    /// Element operations of arithmetic computed in this branch and in no
    /// branch nested in it, excluding work behind scalar jumps and calls
    /// containing such work.
    pub arithmetic: u64,
    /// Of those, the calls of `pow`, `exp` and `log`.
    pub costly: [u64; 3],
    /// Of `costly`, the calls included in `unmapped`.
    pub unmapped_costly: [u64; 3],
    /// The share of the branch's elements whose value reached the call's
    /// outputs: their own select and every enclosing one took the operand
    /// they lie in. It applies to the work whose elements map one to one onto
    /// the select's (`arithmetic - unmapped`). `None` when a condition was
    /// not observed or the mapping cannot be traced to the select.
    pub live: Option<f64>,
    /// Of `arithmetic`, the work whose elements do not map one to one onto
    /// the select's (it reaches the select through a gather, a reduction, a
    /// scan or a change of shape): it is counted as thrown away only when no
    /// element takes the branch.
    pub unmapped: u64,
    /// Whether some element took this branch and every enclosing one
    /// (`None` when a condition on the way was not observed). Where one
    /// element took the enclosing branch and another this one, this is
    /// `true` even if no element took both.
    pub any_live: Option<bool>,
}

/// The selects of one call of a program and the work their branches did
/// and threw away, from the values the call's conditions held (see
/// `CellProgram::select_census`). The static census ([`TapeCensus`]) bounds
/// the discarded work over all values; this counts it at one call's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SelectCensus {
    /// Element operations of arithmetic in the static tape count,
    /// including both arms of scalar jumps.
    pub arithmetic: u64,
    /// Of those, the calls of `pow`, `exp` and `log`.
    pub costly: [u64; 3],
    /// Every select, in reverse program order of their discovery.
    pub selects: Vec<SelectUse>,
    /// Every branch, an enclosing branch before the branches inside it.
    pub branches: Vec<BranchUse>,
    /// The bounds of the work called functions discard inside themselves
    /// (static, as in [`TapeCensus`]): their selects are not observed.
    pub inner_discarded: (u64, u64),
    /// The selects inside called functions, by class ([`CallSelects`]).
    pub in_calls: CallSelects,
}

impl BranchUse {
    /// Element operations of this branch computed and thrown away at this
    /// call, a lower bound: the mapped work times the share of its elements
    /// not live, and the rest whole when no element takes the branch. `None`
    /// when a condition on the way was not observed.
    pub fn thrown(&self) -> Option<f64> {
        let any = self.any_live?;
        let mapped = (self.arithmetic - self.unmapped) as f64;
        let unmapped = self.unmapped as f64;
        Some(match (any, self.live) {
            (false, _) => mapped + unmapped,
            (true, Some(l)) => mapped * (1.0 - l),
            (true, None) => 0.0,
        })
    }
}

impl SelectCensus {
    /// Element operations computed and thrown away at this call, a lower
    /// bound: the sum of [`BranchUse::thrown`]. Branches whose conditions
    /// were not observed are left out (see [`Self::unobserved`]).
    pub fn discarded(&self) -> f64 {
        self.branches.iter().filter_map(BranchUse::thrown).sum()
    }

    /// [`Self::discarded`] in the branches of the selects whose condition
    /// is of class `depends`.
    pub fn discarded_by(&self, depends: CondDepends) -> f64 {
        self.branches
            .iter()
            .filter(|b| self.selects[b.select].depends == depends)
            .filter_map(BranchUse::thrown)
            .sum()
    }

    /// Element operations in branches whose conditions were not observed.
    pub fn unobserved(&self) -> u64 {
        self.branches
            .iter()
            .filter(|b| b.any_live.is_none())
            .map(|b| b.arithmetic)
            .sum()
    }
}

/// The select census of one call of `prog` whose conditions held `seen`.
pub(crate) fn select_census(prog: &TapeProgram, seen: &[CondSeen]) -> SelectCensus {
    let (census, graph) = count(prog, &mut FunctionCensuses::default());
    let regions = graph.regions();
    let by_pc: std::collections::HashMap<u32, &CondSeen> = seen.iter().map(|c| (c.pc, c)).collect();
    let mut out = SelectCensus {
        arithmetic: census.arithmetic,
        costly: [census.pow, census.exp, census.log],
        in_calls: census.call_selects,
        ..SelectCensus::default()
    };
    // Follow the uses back from the selects. Even equal-sized arrays may have
    // a non-elementwise dependency (a scan or a gather, for instance).
    let mut mapped = vec![true; graph.nodes.len()];
    for (x, nd) in graph.nodes.iter().enumerate().rev() {
        let r = regions.region[x];
        if r == 0 || r == DEAD {
            continue;
        }
        mapped[x] = regions.needed_in_region[x]
            && nd.elementwise_out.is_some_and(|slot| {
                let shape = &prog.tables.slots[slot as usize].shape;
                graph.uses[x].iter().all(|&(user, _)| {
                    let user = user as usize;
                    regions.region[user] == DEAD
                        || (mapped[user]
                            && graph.nodes[user]
                                .elementwise_out
                                .is_some_and(|out| prog.tables.slots[out as usize].shape == *shape))
                })
            });
    }
    // Selects, numbered as their regions open.
    let mut select_of_node: std::collections::HashMap<u32, usize> = Default::default();
    let n_regions = regions.parent.len();
    // Per region, its live elements (when known element by element) and
    // live share.
    let mut mask: Vec<Option<(Vec<usize>, Vec<bool>)>> = vec![None; n_regions];
    // Per region, whether some element takes it and every enclosing one.
    let mut any: Vec<Option<bool>> = vec![Some(true); n_regions];
    let share = |m: &[bool]| {
        if m.is_empty() {
            1.0
        } else {
            m.iter().filter(|&&b| b).count() as f64 / m.len() as f64
        }
    };
    for r in 1..n_regions {
        let (node, when_true) = regions.opened_by[r];
        let nd = &graph.nodes[node as usize];
        let select = *select_of_node.entry(node).or_insert_with(|| {
            let cond = nd.select_pc.and_then(|pc| by_pc.get(&pc));
            out.selects.push(SelectUse {
                pc: nd.select_pc,
                depends: nd.depends,
                rule: nd
                    .select_pc
                    .and_then(|pc| prog.provenance.get(pc as usize))
                    .and_then(|&r| prog.rules.get(r as usize))
                    .map(|r| r.name.clone()),
                elements: nd.arithmetic,
                taken_true: cond.map(|c| c.taken_true.iter().filter(|&&b| b).count() as u64),
            });
            out.selects.len() - 1
        });
        let p = regions.parent[r] as usize;
        let cond = nd.select_pc.and_then(|pc| by_pc.get(&pc));
        any[r] = match (any[p], cond) {
            (Some(ap), Some(c)) => Some(ap && c.taken_true.contains(&when_true)),
            _ => None,
        };
        let (m, l) = match cond.filter(|_| mapped[node as usize]) {
            Some(c) => {
                let own: Vec<bool> = c.taken_true.iter().map(|&t| t == when_true).collect();
                match &mask[p] {
                    Some((shape, pm)) if *shape == c.shape => {
                        let both: Vec<bool> = own.iter().zip(pm).map(|(&a, &b)| a && b).collect();
                        let l = share(&both);
                        (Some((c.shape.clone(), both)), Some(l))
                    }
                    _ if p == 0 => {
                        let l = share(&own);
                        (Some((c.shape.clone(), own)), Some(l))
                    }
                    _ => (None, None),
                }
            }
            None => (None, None),
        };
        mask[r] = m;
        out.branches.push(BranchUse {
            select,
            when_true,
            parent: (p != 0).then(|| p - 1),
            live: l,
            any_live: any[r],
            ..BranchUse::default()
        });
    }
    for (x, nd) in graph.nodes.iter().enumerate() {
        let r = regions.region[x];
        if r == DEAD {
            continue;
        }
        out.inner_discarded.0 += nd.inner_min;
        out.inner_discarded.1 += nd.inner_max;
        // No arithmetic in either jump arm is guaranteed to have run.
        if r == 0 || nd.behind_jump {
            continue;
        }
        let b = &mut out.branches[r as usize - 1];
        b.arithmetic += nd.arithmetic;
        if !mapped[x] {
            b.unmapped += nd.arithmetic;
            for (a, c) in b.unmapped_costly.iter_mut().zip(nd.costly) {
                *a += c;
            }
        }
        for (a, c) in b.costly.iter_mut().zip(nd.costly) {
            *a += c;
        }
    }
    out
}

struct Counter<'a, 'f> {
    prog: &'a TapeProgram,
    census: TapeCensus,
    graph: Graph,
    /// Per slot, the nodes whose values it holds now.
    def: Vec<Option<SmallVec<[u32; 1]>>>,
    functions: &'f mut FunctionCensuses,
    /// The functions whose priming has been charged to this program.
    primed_functions: std::collections::HashSet<u32>,
    /// The position of the instruction being counted.
    pc: usize,
    /// Whether a call runs that instruction once, at the top level of the
    /// call's instructions: outside every recurrence sweep and jump region.
    observable: bool,
    /// How many recurrence sweeps enclose the instruction being counted.
    sweep_depth: usize,
    /// Per slot, what its value depends on (see [`SelectUse::depends`]).
    deps: Vec<CondDepends>,
    /// While the micro-operations of a group are counted: what each of its
    /// inputs and scalars depends on.
    micro_deps: (Vec<CondDepends>, Vec<CondDepends>),
}

impl Counter<'_, '_> {
    /// What an operand depends on.
    fn operand_dep(&self, o: &Operand) -> CondDepends {
        match o {
            Operand::Lit(_) => CondDepends::Constant,
            Operand::Param(_) => CondDepends::Parameter,
            Operand::Time => CondDepends::State,
            Operand::State(i) => self.state_dep(*i),
            Operand::Slot(s) => self.deps.get(*s as usize).copied().unwrap_or_default(),
            Operand::Const(_) => CondDepends::Constant,
        }
    }

    fn src_dep(&self, s: &SrcRef) -> CondDepends {
        match s {
            SrcRef::Slot(s) => self.operand_dep(&Operand::Slot(*s)),
            SrcRef::State(i) => self.state_dep(*i),
            SrcRef::Const(_) => CondDepends::Constant,
        }
    }

    /// What a state variable depends on: a lane program's cell indices and
    /// pre-gathered inputs are state variables only in name.
    fn state_dep(&self, i: u32) -> CondDepends {
        match self
            .prog
            .state_vars
            .get(i as usize)
            .map(|v| v.name.as_str())
        {
            Some(n) if n.starts_with("__cell_") => CondDepends::Constant,
            Some(n) if n.starts_with("__lane_input_") => CondDepends::Parameter,
            _ => CondDepends::State,
        }
    }

    /// Records what the slots `instr` defines depend on: the latest class
    /// of what it reads (see [`SelectUse::depends`]).
    fn note_deps(&mut self, instr: &Instr) {
        let prog = self.prog;
        let t = prog.slot_tables();
        let mut d = CondDepends::Constant;
        instr.for_each_read(&t, |s| d = d.max(self.operand_dep(&Operand::Slot(s))));
        let mut ops: Vec<&Operand> = Vec::new();
        let mut srcs: Vec<&SrcRef> = Vec::new();
        match instr {
            Instr::Bin { a, b, .. } => ops.extend([a, b]),
            Instr::Un { a, .. } | Instr::Neg { a, .. } | Instr::Copy { a, .. } => ops.push(a),
            Instr::Select { cond, a, b, .. } => ops.extend([cond, a, b]),
            Instr::Fill { v, .. } => ops.push(v),
            Instr::Region { src, .. } => ops.push(src),
            Instr::Count { axis, x, .. } => {
                ops.push(x);
                srcs.push(axis);
            }
            Instr::IndexGather { src, idx, .. } => {
                ops.push(idx);
                srcs.push(src);
            }
            Instr::TableSum { x, src, idx, .. } => {
                ops.push(idx);
                srcs.extend([x, src]);
            }
            Instr::DataGather { src, spec, .. } => {
                ops.extend(&prog.tables.data_gathers[*spec as usize].subs);
                srcs.push(src);
            }
            Instr::ScalarRead { src, spec, .. } => {
                ops.extend(&prog.tables.scalar_reads[*spec as usize].subs);
                srcs.push(src);
            }
            Instr::Gather { src, .. }
            | Instr::LoadElem { src, .. }
            | Instr::Reduce { src, .. }
            | Instr::Scan { src, .. }
            | Instr::TableGather { src, .. }
            | Instr::Reshape { src, .. } => srcs.push(src),
            Instr::Assemble { table, .. } => {
                if let Some(a) = prog.tables.assemblies.get(*table as usize) {
                    ops.extend(a.parts.iter().map(|(o, _)| o));
                }
            }
            Instr::LoadForcing { .. } | Instr::CheckForcing { .. } => {
                d = d.max(CondDepends::Parameter)
            }
            Instr::Fused { spec } => {
                let fs = &prog.fused[*spec as usize];
                ops.extend(&fs.scalars);
                srcs.extend(fs.inputs.iter().map(|i| &i.src));
            }
            Instr::Lanes { spec } => ops.extend(&prog.lanes[*spec as usize].scalars),
            // A function's body is not followed.
            Instr::Call { .. } => d = CondDepends::State,
            _ => {}
        }
        for o in ops {
            d = d.max(self.operand_dep(o));
        }
        for s in srcs {
            d = d.max(self.src_dep(s));
        }
        let mut defs: SmallVec<[SlotId; 2]> = SmallVec::new();
        instr.for_each_def(&t, |s| defs.push(s));
        for s in defs {
            let Some(desc) = prog.tables.slots.get(s as usize) else {
                continue;
            };
            self.deps[s as usize] = match desc.cadence {
                Cadence::Segment => d.max(CondDepends::Parameter),
                Cadence::Const | Cadence::Continuous => d,
            };
        }
    }

    fn slot(&self, s: SlotId) -> SmallVec<[u32; 1]> {
        self.def
            .get(s as usize)
            .and_then(|d| d.clone())
            .unwrap_or_default()
    }

    fn operand(&self, o: &Operand) -> SmallVec<[u32; 1]> {
        match o {
            Operand::Slot(s) => self.slot(*s),
            _ => SmallVec::new(),
        }
    }

    fn src(&self, s: &SrcRef) -> SmallVec<[u32; 1]> {
        match s {
            SrcRef::Slot(s) => self.slot(*s),
            SrcRef::State(_) | SrcRef::Const(_) => SmallVec::new(),
        }
    }

    fn elems(&self, s: SlotId) -> u64 {
        self.prog
            .tables
            .slots
            .get(s as usize)
            .map_or(1, |d| d.elems() as u64)
    }

    fn define(&mut self, s: SlotId, node: u32) {
        if let Some(d) = self.def.get_mut(s as usize) {
            *d = Some(smallvec::smallvec![node]);
        }
    }

    fn arith(&mut self, name: String, n: u64) {
        match name.as_str() {
            "Pow" => self.census.pow += n,
            "Exp" => self.census.exp += n,
            "Ln" | "Log10" => self.census.log += n,
            "Select" => self.census.selects += n,
            _ => {}
        }
        self.census.arithmetic += n;
        *self.census.operations.entry(name).or_insert(0) += n;
    }

    /// A node computing `arith` element operations that reads `reads` and
    /// defines `out`.
    fn plain(
        &mut self,
        reads: &[SmallVec<[u32; 1]>],
        arithmetic: u64,
        out: Option<SlotId>,
        sink: bool,
    ) -> u32 {
        let id = self.graph.node(Node {
            arithmetic,
            sink,
            ..Node::default()
        });
        for r in reads {
            self.graph.read(r, id, Side::Plain);
        }
        if let Some(o) = out {
            self.define(o, id);
        }
        id
    }

    /// Walks `range`, each instruction `times` times per call; `jump_depth`
    /// is how many jump regions enclose it.
    fn walk(&mut self, range: std::ops::Range<usize>, times: u64, jump_depth: usize) {
        let prog = self.prog;
        let mut pc = range.start;
        while pc < range.end {
            let before = (self.census.arithmetic, self.census.behind_jumps);
            let instr = &prog.instrs[pc];
            self.census.dispatches += times;
            *self
                .census
                .instructions
                .entry(instr.opcode().to_string())
                .or_insert(0) += times;
            match instr {
                Instr::Sweep { spec } => {
                    let sw = &prog.tables.sweeps[*spec as usize];
                    let cells = sw.n_cells() as u64;
                    let head = self.plain(&[], 0, Some(sw.out), false);
                    for &c in &sw.coords {
                        self.define(c, head);
                    }
                    let end = (pc + 1 + sw.body_len as usize).min(range.end);
                    self.sweep_depth += 1;
                    // Each body of a recurrence group runs at its member's
                    // share of the cells.
                    let each = times * cells / sw.bodies.len() as u64;
                    for b in 0..sw.bodies.len() {
                        let body = sw.body(b).0;
                        self.walk(
                            pc + 1 + body.start..(pc + 1 + body.end).min(end),
                            each,
                            jump_depth,
                        );
                    }
                    self.sweep_depth -= 1;
                    let results: SmallVec<[_; 1]> =
                        sw.bodies.iter().map(|b| self.operand(&b.result)).collect();
                    self.plain(&results, 0, Some(sw.out), false);
                    // The body's walk counts its own work behind jumps.
                    pc = end;
                    continue;
                }
                Instr::JmpIfZero {
                    cond,
                    n_true,
                    n_false,
                } => {
                    self.census.jumps += times;
                    let cd = self.operand_dep(cond);
                    let c = self.operand(cond);
                    self.plain(&[c], 0, None, true);
                    let mid = pc + 1 + *n_true as usize;
                    let end = mid + *n_false as usize;
                    // Save the incoming definition and dependency of each slot either arm writes.
                    let mut defs = BTreeMap::new();
                    let tables = prog.slot_tables();
                    for arm_instr in &prog.instrs[pc + 1..end] {
                        arm_instr.for_each_def(&tables, |s| {
                            defs.entry(s).or_insert_with(|| {
                                (self.def[s as usize].clone(), self.deps[s as usize])
                            });
                        });
                    }
                    self.walk(pc + 1..mid, times, jump_depth + 1);
                    for (&s, (incoming, dep)) in &mut defs {
                        std::mem::swap(&mut self.def[s as usize], incoming);
                        std::mem::swap(&mut self.deps[s as usize], dep);
                    }
                    self.walk(mid..end, times, jump_depth + 1);
                    for (s, (true_arm, true_dep)) in defs {
                        let dep = &mut self.deps[s as usize];
                        *dep = (*dep).max(true_dep).max(cd);
                        let reaching = &mut self.def[s as usize];
                        if true_arm != *reaching
                            && let Some(true_arm) = true_arm
                        {
                            let reaching = reaching.get_or_insert_with(SmallVec::new);
                            for def in true_arm {
                                if !reaching.contains(&def) {
                                    reaching.push(def);
                                }
                            }
                        }
                    }
                    pc = end;
                    continue;
                }
                _ => {
                    self.pc = pc;
                    self.observable = jump_depth == 0 && self.sweep_depth == 0;
                    let first_node = self.graph.nodes.len();
                    self.instr(instr, times);
                    if jump_depth > 0 {
                        for node in &mut self.graph.nodes[first_node..] {
                            node.behind_jump = true;
                        }
                    }
                    self.observable = false;
                    self.note_deps(instr);
                }
            }
            if jump_depth > 0 {
                // A call's work may already include its own jump regions.
                self.census.behind_jumps = before.1 + self.census.arithmetic - before.0;
            }
            pc += 1;
        }
    }

    fn instr(&mut self, instr: &Instr, times: u64) {
        let prog = self.prog;
        match instr {
            Instr::Bin { op, a, b, out } => {
                let n = self.elems(*out) * times;
                self.arith(bin_name(*op), n);
                let (a, b) = (self.operand(a), self.operand(b));
                let id = self.plain(&[a, b], n, Some(*out), false);
                self.graph.nodes[id as usize].costly = costly(&bin_name(*op), n);
            }
            Instr::Un { op, a, out } => {
                let n = self.elems(*out) * times;
                self.arith(un_name(*op), n);
                let a = self.operand(a);
                let id = self.plain(&[a], n, Some(*out), false);
                self.graph.nodes[id as usize].costly = costly(&un_name(*op), n);
            }
            Instr::Neg { a, out } => {
                let n = self.elems(*out) * times;
                self.arith("Neg".into(), n);
                let a = self.operand(a);
                self.plain(&[a], n, Some(*out), false);
            }
            Instr::Select { cond, a, b, out } => {
                let n = self.elems(*out) * times;
                self.arith("Select".into(), n);
                let (c, a, b) = (self.operand(cond), self.operand(a), self.operand(b));
                let id = self.select(&c, &a, &b, n, *out);
                self.graph.nodes[id as usize].depends = self.operand_dep(cond);
                if self.observable {
                    self.graph.nodes[id as usize].select_pc = Some(self.pc as u32);
                }
            }
            Instr::Reduce {
                op,
                src,
                src_shape,
                out,
                ..
            } => {
                let n = src_shape.iter().product::<usize>() as u64 * times;
                self.arith(format!("Reduce:{}", bin_name(*op)), n);
                let s = self.src(src);
                self.plain(&[s], n, Some(*out), false);
            }
            Instr::Scan {
                op,
                src,
                src_shape,
                out,
                ..
            } => {
                let n = src_shape.iter().product::<usize>() as u64 * times;
                self.arith(format!("Scan:{}", bin_name(*op)), n);
                let s = self.src(src);
                self.plain(&[s], n, Some(*out), false);
            }
            Instr::SegReduce {
                op, src, mask, out, ..
            } => {
                let n = self.elems(*src) * times;
                self.arith(format!("SegReduce:{}", bin_name(*op)), n);
                let mut reads = vec![self.slot(*src)];
                if let Some(m) = mask {
                    reads.push(self.slot(*m));
                }
                self.plain(&reads, n, Some(*out), false);
            }
            Instr::Count {
                n,
                sorted,
                x,
                axis,
                out,
                ..
            } => {
                let steps = if *n as usize > super::exec::COUNT_SCAN_MAX {
                    if *sorted {
                        // Each bisection step rounds the remaining size up
                        // as it halves it, then compares the last entry.
                        u32::BITS - (*n - 1).leading_zeros() + 1
                    } else {
                        self.census.value_dependent_count = true;
                        *n
                    }
                } else {
                    *n
                };
                let k = self.elems(*out) * u64::from(steps) * times;
                self.arith("Count".into(), k);
                let (x, a) = (self.operand(x), self.src(axis));
                self.plain(&[x, a], k, Some(*out), false);
            }
            Instr::Fused { spec } => self.fused(&prog.fused[*spec as usize], times),
            Instr::Lanes { spec } => self.lanes(&prog.lanes[*spec as usize], times),
            Instr::Call { call, out } => {
                let spec = &prog.tables.calls[*call as usize];
                let func = &*prog.funcs[spec.func as usize];
                let key = std::ptr::from_ref(func);
                if !self.functions.contains_key(&key) {
                    let (mut body, graph) = count(func, self.functions);
                    let regions = graph.regions();
                    set_discarded(&mut body, &graph, &regions);
                    let selects = CallSelects::of(&body, &graph, &regions);
                    self.functions.insert(key, (body, selects));
                }
                let (body, selects) = &self.functions[&key];
                if self.primed_functions.insert(spec.func) {
                    self.census.primed_arithmetic += body.primed_arithmetic;
                }
                // The function's own counts, but not its discarded bounds or
                // unused work, which the graph below accounts.
                self.census.call_selects.add_scaled(selects, times);
                let mut counted = body.clone();
                counted.call_selects = CallSelects::default();
                counted.discarded_min = 0;
                counted.discarded_max = 0;
                counted.under_select = 0;
                counted.unused = 0;
                counted.primed_arithmetic = 0;
                self.census.add_scaled(&counted, times);
                let call_node = Node {
                    arithmetic: body.arithmetic * times,
                    behind_jump: body.behind_jumps != 0,
                    inner_min: body.discarded_min * times,
                    inner_max: body.discarded_max * times,
                    costly: [body.pow * times, body.exp * times, body.log * times],
                    ..Node::default()
                };
                let mut reads: Vec<SmallVec<[u32; 1]>> =
                    spec.arrays.iter().map(|s| self.src(s)).collect();
                reads.extend(spec.scalars.iter().map(|o| self.operand(o)));
                let id = self.graph.node(call_node);
                for r in &reads {
                    self.graph.read(r, id, Side::Plain);
                }
                self.define(*out, id);
            }
            Instr::DyWrite { write } => {
                let w = &prog.tables.dy_writes[*write as usize];
                self.census.moves += self.elems(w.slot) * times;
                let s = self.slot(w.slot);
                self.plain(&[s], 0, None, true);
            }
            Instr::Export { slot, .. } => {
                let s = self.slot(*slot);
                self.plain(&[s], 0, None, true);
            }
            other => {
                // Data movement, loads and fault checks: what they write is
                // moved, what they read is read.
                let mut reads: Vec<SmallVec<[u32; 1]>> = Vec::new();
                let t = prog.slot_tables();
                other.for_each_read(&t, |s| reads.push(self.slot(s)));
                let mut outs: SmallVec<[SlotId; 2]> = SmallVec::new();
                other.for_each_def(&t, |s| outs.push(s));
                let sink = matches!(other.effect(), Effect::Faults) && outs.is_empty();
                for &o in &outs {
                    self.census.moves += self.elems(o) * times;
                }
                let id = self.plain(&reads, 0, None, sink || outs.is_empty());
                for o in outs {
                    self.define(o, id);
                }
            }
        }
        if self.observable {
            match instr {
                Instr::Bin { out, .. }
                | Instr::Un { out, .. }
                | Instr::Neg { out, .. }
                | Instr::Copy { out, .. }
                | Instr::Select { out, .. } => {
                    self.graph.nodes.last_mut().unwrap().elementwise_out = Some(*out);
                }
                _ => {}
            }
        }
    }

    fn select(&mut self, cond: &[u32], a: &[u32], b: &[u32], arithmetic: u64, out: SlotId) -> u32 {
        let id = self.graph.node(Node {
            arithmetic,
            select: true,
            ..Node::default()
        });
        self.graph.read(cond, id, Side::Plain);
        self.graph.read(a, id, Side::True);
        self.graph.read(b, id, Side::False);
        self.define(out, id);
        id
    }

    /// The micro-operations of a fused group or a lane instruction, each on
    /// `n` elements: per register, the node holding its value.
    #[allow(clippy::too_many_arguments)]
    fn micro(
        &mut self,
        micro: &[MicroOp],
        n: u64,
        input: &dyn Fn(&Self, GroupIx) -> SmallVec<[u32; 1]>,
        scalar: &dyn Fn(&Self, GroupIx) -> SmallVec<[u32; 1]>,
        regs: &mut Vec<SmallVec<[u32; 1]>>,
        times: u64,
    ) {
        let get = |me: &Self, regs: &Vec<SmallVec<[u32; 1]>>, r: &MRef| match *r {
            MRef::Reg(i) => regs.get(i as usize).cloned().unwrap_or_default(),
            MRef::In(i) => input(me, i),
            MRef::Scal(i) => scalar(me, i),
        };
        let set = |regs: &mut Vec<SmallVec<[u32; 1]>>, i: GroupIx, id: u32| {
            if regs.len() <= i as usize {
                regs.resize(i as usize + 1, SmallVec::new());
            }
            regs[i as usize] = smallvec::smallvec![id];
        };
        for m in micro {
            let kind = match m {
                MicroOp::Bin { .. } => "Bin",
                MicroOp::Un { .. } => "Un",
                MicroOp::Neg { .. } => "Neg",
                MicroOp::Select { .. } => "Select",
                MicroOp::Mov { .. } => "Mov",
                MicroOp::Bin2 { .. } => "Bin2",
                MicroOp::Scan { .. } => "Scan",
                MicroOp::Load { .. } => "Load",
            };
            *self.census.micro_ops.entry(kind.to_string()).or_insert(0) += times;
            match m {
                MicroOp::Bin { op, a, b, out } => {
                    self.arith(bin_name(*op), n);
                    let (a, b) = (get(self, regs, a), get(self, regs, b));
                    let id = self.graph.node(Node {
                        arithmetic: n,
                        costly: costly(&bin_name(*op), n),
                        ..Node::default()
                    });
                    self.graph.read(&a, id, Side::Plain);
                    self.graph.read(&b, id, Side::Plain);
                    set(regs, *out, id);
                }
                MicroOp::Un { op, a, out } => {
                    self.arith(un_name(*op), n);
                    let a = get(self, regs, a);
                    let id = self.graph.node(Node {
                        arithmetic: n,
                        costly: costly(&un_name(*op), n),
                        ..Node::default()
                    });
                    self.graph.read(&a, id, Side::Plain);
                    set(regs, *out, id);
                }
                MicroOp::Neg { a, out } => {
                    self.arith("Neg".into(), n);
                    let a = get(self, regs, a);
                    let id = self.graph.node(Node {
                        arithmetic: n,
                        ..Node::default()
                    });
                    self.graph.read(&a, id, Side::Plain);
                    set(regs, *out, id);
                }
                MicroOp::Select { cond, a, b, out } => {
                    self.arith("Select".into(), n);
                    let (c, a, b) = (
                        get(self, regs, cond),
                        get(self, regs, a),
                        get(self, regs, b),
                    );
                    // A condition computed inside the group is not
                    // followed: it counts as depending on the state.
                    let depends = match *cond {
                        MRef::Reg(_) => CondDepends::State,
                        MRef::In(i) => self
                            .micro_deps
                            .0
                            .get(i as usize)
                            .copied()
                            .unwrap_or_default(),
                        MRef::Scal(i) => self
                            .micro_deps
                            .1
                            .get(i as usize)
                            .copied()
                            .unwrap_or_default(),
                    };
                    let id = self.graph.node(Node {
                        arithmetic: n,
                        select: true,
                        depends,
                        ..Node::default()
                    });
                    self.graph.read(&c, id, Side::Plain);
                    self.graph.read(&a, id, Side::True);
                    self.graph.read(&b, id, Side::False);
                    set(regs, *out, id);
                }
                MicroOp::Mov { a, out } => {
                    self.census.moves += n;
                    let a = get(self, regs, a);
                    let id = self.graph.node(Node::default());
                    self.graph.read(&a, id, Side::Plain);
                    set(regs, *out, id);
                }
                MicroOp::Bin2 {
                    op1,
                    a,
                    b,
                    op2,
                    c,
                    out,
                    ..
                } => {
                    self.arith(bin_name(*op1), n);
                    self.arith(bin_name(*op2), n);
                    let (a, b, c) = (get(self, regs, a), get(self, regs, b), get(self, regs, c));
                    let c1 = costly(&bin_name(*op1), n);
                    let c2 = costly(&bin_name(*op2), n);
                    let id = self.graph.node(Node {
                        arithmetic: 2 * n,
                        costly: [c1[0] + c2[0], c1[1] + c2[1], c1[2] + c2[2]],
                        ..Node::default()
                    });
                    for r in [a, b, c] {
                        self.graph.read(&r, id, Side::Plain);
                    }
                    set(regs, *out, id);
                }
                MicroOp::Scan { op, a, out, .. } => {
                    self.arith(format!("Scan:{}", bin_name(*op)), n);
                    let a = get(self, regs, a);
                    let id = self.graph.node(Node {
                        arithmetic: n,
                        ..Node::default()
                    });
                    self.graph.read(&a, id, Side::Plain);
                    set(regs, *out, id);
                }
                MicroOp::Load { a, src, out } => {
                    self.census.moves += n;
                    let (a, s) = (get(self, regs, a), input(self, *src));
                    let id = self.graph.node(Node::default());
                    self.graph.read(&a, id, Side::Plain);
                    self.graph.read(&s, id, Side::Plain);
                    set(regs, *out, id);
                }
            }
        }
    }

    fn fused(&mut self, fs: &FusedSpec, times: u64) {
        let n = fs.n_elems() as u64 * times;
        if let Some(p) = &fs.pre {
            let k = (p.rows * p.n_inner) as u64 * times;
            self.arith(format!("Reduce:{}", bin_name(p.op)), k);
            let s = self.src(&p.src);
            self.plain(&[s], k, Some(p.out), false);
        }
        let inputs: Vec<SmallVec<[u32; 1]>> = fs.inputs.iter().map(|i| self.src(&i.src)).collect();
        let scalars: Vec<SmallVec<[u32; 1]>> = fs.scalars.iter().map(|o| self.operand(o)).collect();
        self.micro_deps = (
            fs.inputs.iter().map(|i| self.src_dep(&i.src)).collect(),
            fs.scalars.iter().map(|o| self.operand_dep(o)).collect(),
        );
        let mut regs: Vec<SmallVec<[u32; 1]>> = Vec::new();
        self.micro(
            &fs.micro,
            n,
            &|_, i| inputs.get(i as usize).cloned().unwrap_or_default(),
            &|_, i| scalars.get(i as usize).cloned().unwrap_or_default(),
            &mut regs,
            times,
        );
        let reg = |i: GroupIx| regs.get(i as usize).cloned().unwrap_or_default();
        for &(r, slot) in &fs.outputs {
            let v = reg(r);
            self.plain(&[v], 0, Some(slot), false);
        }
        if let Some(red) = &fs.reduce {
            self.arith(format!("Reduce:{}", bin_name(red.op)), n);
            let v = reg(red.reg);
            self.plain(&[v], n, Some(red.out), false);
        }
    }

    fn lanes(&mut self, ls: &LaneSpec, times: u64) {
        let lanes = u64::from(ls.lanes).max(1);
        let n = lanes * times;
        let inputs: Vec<SmallVec<[u32; 1]>> = ls
            .inputs
            .iter()
            .map(|inp| {
                let mut v: SmallVec<[u32; 1]> = SmallVec::new();
                if inp.kind == LaneKind::Slot {
                    for l in 0..ls.lanes as usize {
                        for p in self.slot(inp.ix.at(l)) {
                            if !v.contains(&p) {
                                v.push(p);
                            }
                        }
                    }
                }
                v
            })
            .collect();
        let scalars: Vec<SmallVec<[u32; 1]>> = ls.scalars.iter().map(|o| self.operand(o)).collect();
        // A lane input's slot differs by lane: the latest class over the
        // lanes.
        self.micro_deps = (
            ls.inputs
                .iter()
                .map(|inp| {
                    if inp.kind == LaneKind::Slot {
                        (0..ls.lanes as usize)
                            .map(|l| self.operand_dep(&Operand::Slot(inp.ix.at(l))))
                            .max()
                            .unwrap_or_default()
                    } else {
                        CondDepends::State
                    }
                })
                .collect(),
            ls.scalars.iter().map(|o| self.operand_dep(o)).collect(),
        );
        let mut regs: Vec<SmallVec<[u32; 1]>> = Vec::new();
        self.micro(
            &ls.micro,
            n,
            &|_, i| inputs.get(i as usize).cloned().unwrap_or_default(),
            &|_, i| scalars.get(i as usize).cloned().unwrap_or_default(),
            &mut regs,
            times,
        );
        for w in &ls.writes {
            let v = match w.src {
                MRef::Reg(i) => regs.get(i as usize).cloned().unwrap_or_default(),
                MRef::In(i) => inputs.get(i as usize).cloned().unwrap_or_default(),
                MRef::Scal(i) => scalars.get(i as usize).cloned().unwrap_or_default(),
            };
            match &w.dst {
                LaneDst::Dy(_) => {
                    self.census.moves += n;
                    self.plain(&[v], 0, None, true);
                }
                LaneDst::Slot(s) => {
                    self.plain(&[v], 0, Some(*s), false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulate_array::tape::test_support::{compile, superop_cfg};
    use serde_json::json;

    #[test]
    fn nested_calls_share_function_censuses() {
        let apply = |i, x| {
            json!({
                "op": "apply_operator", "name": format!("f{i}"), "bindings": {"x": x}, "args": []
            })
        };
        let depth = 8;
        let operators: serde_json::Map<_, _> = (0..depth)
            .map(|i| {
                let body = if i == 0 {
                    json!({"op": "exp", "args": ["x"]})
                } else {
                    json!({"op": "+", "args": [
                        apply(i - 1, json!("x")),
                        apply(i - 1, json!({"op": "+", "args": ["x", 1]}))
                    ]})
                };
                (format!("f{i}"), json!({"params": ["x"], "body": body}))
            })
            .collect();
        let model = compile(json!({
            "esm": "2.0.0", "metadata": {"name": "nested functions", "authors": ["test"]},
            "models": {"M": {
                "variables": {"x": {"type": "unknown", "default": 1.0}},
                "operators": operators,
                "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                               "rhs": apply(depth - 1, json!("x"))}]
            }}
        }));
        let (tape, _) = model.build_tape_opts(&Default::default(), Some(superop_cfg()));
        let tape = tape.unwrap();
        let mut functions = FunctionCensuses::default();
        let (counts, _) = count(&tape, &mut functions);
        assert_eq!(functions.len(), depth);
        assert_eq!(counts.instructions["Call"], (1 << depth) - 1);
        assert_eq!(counts.exp, 1 << (depth - 1));
    }

    #[test]
    fn census_counts_function_priming_once() {
        let model = compile(json!({
            "esm": "2.0.0", "metadata": {"name": "primed function", "authors": ["test"]},
            "models": {"M": {
                "variables": {"x": {"type": "unknown", "default": 1.0}},
                "operators": {
                    "lookup": {"params": ["x"], "body": {
                        "op": "index", "args": [
                            {"op": "faq", "args": [], "output_idx": ["i"], "ranges": {"i": [1, 4]},
                             "expr": {"op": "exp", "args": ["i"]}},
                            "x"
                        ]
                    }}
                },
                "equations": [{"lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                    "rhs": {"op": "+", "args": [
                        {"op": "apply_operator", "name": "lookup", "bindings": {"x": "x"}, "args": []},
                        {"op": "apply_operator", "name": "lookup", "args": [],
                         "bindings": {"x": {"op": "+", "args": ["x", 1]}}}
                    ]}
                }]
            }}
        }));
        let (tape, _) = model.build_tape_opts(&Default::default(), Some(superop_cfg()));
        let tape = tape.unwrap();
        assert_eq!(
            tape.funcs.len(),
            1,
            "both call sites share one function context"
        );
        let c = census(&tape);
        assert_eq!(c.instructions["Call"], 2);
        assert_eq!(c.primed_arithmetic, 4);
        assert_eq!(c.exp, 0);
    }
}
