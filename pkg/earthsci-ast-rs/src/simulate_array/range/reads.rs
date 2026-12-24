//! `element_reads` (API_SPEC §5.8, "Element reads"): which elements of each
//! state and of each array parameter an element of the right-hand side reads.
//!
//! [`analysis::halo`](super::analysis) answers how far a tile reaches along a
//! decomposed axis, as one interval per variable, and refuses a program it
//! cannot bound. This report never refuses: a subscript it cannot resolve
//! reads every element along its own axis of its own variable, and says
//! nothing about any other read.
//!
//! The walk reads each compiled rule once. An index symbol is bound to the
//! elements it takes as a function of ONE output index, as runs
//! ([`ReadRun`]); a subscript is evaluated over the values of the symbol it
//! names and composed with that symbol's runs. The work is therefore the
//! number of subscripts times the length of an axis, never the number of
//! cells. A read of an observed is replaced by the reads of the observed's
//! own definition, composed the same way.

use super::super::vectorized::region_value_axes;
use super::super::{AlgebraicRule, ContractDim, RhsRule};
use super::walk::{contracted_of, faq_ranges, region_box};
use super::{Decomposition, RhsProgram, index_set_sizes, var_infos};
use crate::operator_refs::{APPLY_OP, Frame, Instances, reference_node};
use crate::types::{Expr, ExpressionNode, JoinClause, RangeSpec};
use ndarray::ArrayD;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// An inclusive range of 1-based indices.
type Span = (i64, i64);

/// How many value combinations of reduction indices one subscript is
/// evaluated at beside its output index; past it the subscript counts as
/// unresolved.
const MAX_COMBINATIONS: i64 = 64;
/// How many separate reads of one variable an output keeps; past it they are
/// merged into one that covers them all.
const MAX_READS: usize = 64;
/// How many boxes a `makearray` region is cut into by the regions written
/// after it; past it the region counts whole.
const MAX_BOXES: usize = 64;
/// How deep operator references may nest.
const MAX_DEPTH: usize = 64;

/// What kind of input a read is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReadKind {
    /// A state: a block of `u` or `aux`.
    State,
    /// An array parameter (a forcing slot, or a parameter with inline data).
    Parameter,
}

/// The element a run reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReadAt {
    /// The output index plus this offset.
    Offset(i64),
    /// This element, whatever the output index.
    Element(i64),
}

/// Output indices `lo..=hi`, each reading the element `at` names. Runs may
/// overlap: an output index then reads one element per run that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadRun {
    pub lo: i64,
    pub hi: i64,
    pub at: ReadAt,
}

/// The elements read along one axis of a variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxisRead {
    /// A function of the output's index along its axis `axis` (0-based).
    Runs { axis: usize, runs: Vec<ReadRun> },
    /// The same elements for every output index, as inclusive ranges.
    Fixed(Vec<(i64, i64)>),
    /// Every element: the subscript is not resolved when the program is
    /// built.
    Every,
}

/// One read (API_SPEC §5.8, "Element reads"): the elements `output` reads of
/// `variable`, for the output elements in `cells`. An output element reads the
/// product of what `axes` give at its indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementRead {
    pub output: String,
    /// Per axis of `output`, the indices this read applies at: ranges, sorted
    /// and disjoint.
    pub cells: Vec<Vec<(i64, i64)>>,
    pub variable: String,
    pub kind: ReadKind,
    axes: Vec<AxisRead>,
    /// Whether these are exactly the elements the definition names. When
    /// `false` some of them may not be read; none that is read is missing.
    pub exact: bool,
    /// One index per entry of `axes`, built with it: a pinned axis
    /// needs only a lookup.
    indexes: Vec<Vec<i64>>,
}

impl ElementRead {
    /// One entry per axis of `variable` (none for a 0-d state).
    pub fn axes(&self) -> &[AxisRead] {
        &self.axes
    }
}

fn run_indexes(axes: &[AxisRead]) -> Vec<Vec<i64>> {
    axes.iter()
        .map(|a| match a {
            AxisRead::Runs { runs, .. } => run_index(runs),
            _ => Vec::new(),
        })
        .collect()
}

/// The elements of one variable a list of cells reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellElements {
    /// The elements, ascending: 0-based offsets within the variable's block,
    /// column-major. `None`: every element.
    pub at: Option<Vec<usize>>,
    /// Whether each read they come from is exact ([`ElementRead::exact`]).
    pub exact: bool,
}

/// What [`ElementReads::at_cells`] has found of one variable.
struct Found {
    at: Option<HashSet<usize>>,
    exact: bool,
}

/// The report of [`RhsProgram::element_reads`].
#[derive(Debug, Clone)]
pub struct ElementReads {
    pub reads: Vec<ElementRead>,
    /// The index sets of each output, in shape order.
    output_sets: HashMap<String, Vec<String>>,
    output_extent: HashMap<String, Vec<Span>>,
    /// The global box of each variable read.
    extent: HashMap<String, Vec<Span>>,
    evaluations: u64,
}

impl ElementReads {
    /// The number of subscript evaluations the report took: what its cost is
    /// measured by.
    pub fn evaluations(&self) -> u64 {
        self.evaluations
    }

    /// The elements the outputs at `cells` read, per state and array
    /// parameter. `cells` holds one 1-based index per set of `sets` and per
    /// cell (`[sets, n]`, column-major), as [`RhsProgram::cell_program`]
    /// takes them. An output lies on a cell when its index along each set of
    /// `sets` it carries is the cell's; one that lacks a set, or has one
    /// element along it, lies on every cell. An output that carries a set
    /// twice is matched on its first axis over it.
    ///
    /// # Panics
    ///
    /// When the length of `cells` is not a multiple of the number of sets.
    pub fn at_cells(&self, sets: &[String], cells: &[i32]) -> BTreeMap<String, CellElements> {
        assert!(
            if sets.is_empty() {
                cells.is_empty()
            } else {
                cells.len().is_multiple_of(sets.len())
            },
            "`cells` holds {} indices for {} index sets",
            cells.len(),
            sets.len()
        );
        let mut found: BTreeMap<&str, Found> = BTreeMap::new();
        for r in &self.reads {
            let out_sets = &self.output_sets[&r.output];
            let out_extent = &self.output_extent[&r.output];
            let on: Vec<Option<usize>> = sets
                .iter()
                .map(|s| {
                    out_sets
                        .iter()
                        .position(|o| o == s)
                        .filter(|&d| out_extent[d].0 != out_extent[d].1)
                })
                .collect();
            let followed: Vec<_> = (0..r.cells.len()).map(|d| followers(&r.axes, d)).collect();
            let mut seen: HashSet<Vec<Option<i64>>> = HashSet::new();
            let n = if sets.is_empty() {
                1
            } else {
                cells.len() / sets.len()
            };
            for c in 0..n {
                let mut pin = vec![None; r.cells.len()];
                for (k, d) in on.iter().enumerate() {
                    if let Some(d) = d {
                        pin[*d] = Some(i64::from(cells[c * sets.len() + k]));
                    }
                }
                if pin
                    .iter()
                    .zip(&r.cells)
                    .any(|(x, domain)| x.is_some_and(|x| !holds(domain, x)))
                {
                    continue;
                }
                for (x, &n) in pin.iter_mut().zip(&followed) {
                    if n == 0 {
                        *x = None;
                    }
                }
                if seen.insert(pin.clone()) {
                    self.collect(r, &mut pin, 0, &mut found);
                }
            }
        }
        found
            .into_iter()
            .map(|(name, f)| {
                let at = f.at.map(|at| {
                    let mut v: Vec<usize> = at.into_iter().collect();
                    v.sort_unstable();
                    v
                });
                let exact = f.exact;
                (name.to_string(), CellElements { at, exact })
            })
            .collect()
    }

    /// Add what `r` reads at the output indices `pin` fixes (`None`: every
    /// index of that axis). An unfixed output axis that two axes of the
    /// variable follow is fixed index by index, so that they stay together.
    fn collect<'a>(
        &'a self,
        r: &'a ElementRead,
        pin: &mut Vec<Option<i64>>,
        from: usize,
        found: &mut BTreeMap<&'a str, Found>,
    ) {
        for d in from..pin.len() {
            if pin[d].is_none() && followers(&r.axes, d) > 1 {
                for x in points(&r.cells[d]) {
                    pin[d] = Some(x);
                    self.collect(r, pin, d + 1, found);
                }
                pin[d] = None;
                return;
            }
        }
        let extent = &self.extent[&r.variable];
        let mut spans: Vec<Vec<Span>> = Vec::with_capacity(r.axes.len());
        for ((a, &whole), index) in r.axes.iter().zip(extent).zip(&r.indexes) {
            let s = match a {
                AxisRead::Every => vec![whole],
                AxisRead::Fixed(s) => s.clone(),
                AxisRead::Runs { axis, runs } => match pin[*axis] {
                    Some(x) => {
                        let mut spans = Vec::new();
                        intersecting(runs, index, (x, x), &mut |r| {
                            let g = match r.at {
                                ReadAt::Offset(k) => x + k,
                                ReadAt::Element(g) => g,
                            };
                            spans.push((g, g));
                        });
                        union(spans)
                    }
                    None => image(runs),
                },
            };
            if s.is_empty() {
                return;
            }
            spans.push(s);
        }
        let slot = found.entry(&r.variable).or_insert_with(|| Found {
            at: Some(HashSet::new()),
            exact: true,
        });
        slot.exact &= r.exact;
        if !extent.is_empty() && spans.iter().zip(extent).all(|(s, &w)| s[..] == [w]) {
            slot.at = None;
        }
        let Some(at) = &mut slot.at else { return };
        let mut offsets = vec![0usize];
        let mut stride = 1usize;
        for (s, &(lo, hi)) in spans.iter().zip(extent) {
            let mut next = Vec::with_capacity(offsets.len() * size(s) as usize);
            for g in points(s) {
                let step = (g - lo) as usize * stride;
                next.extend(offsets.iter().map(|o| o + step));
            }
            offsets = next;
            stride *= (hi - lo + 1) as usize;
        }
        #[cfg(test)]
        work::add(work::OFFSETS, offsets.len());
        at.extend(offsets);
    }
}

// ---- ranges and runs ----

/// The union of `s` as sorted, disjoint, non-adjacent ranges.
fn union(mut s: Vec<Span>) -> Vec<Span> {
    s.retain(|(lo, hi)| lo <= hi);
    s.sort_unstable();
    let mut out: Vec<Span> = Vec::with_capacity(s.len());
    for (lo, hi) in s {
        match out.last_mut() {
            Some(p) if lo <= p.1 + 1 => p.1 = p.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

/// What two lists as [`union`] leaves them share, in one walk of both.
fn meet(a: &[Span], b: &[Span]) -> Vec<Span> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < a.len() && j < b.len() {
        #[cfg(test)]
        work::add(work::MEET, 1);
        out.push((a[i].0.max(b[j].0), a[i].1.min(b[j].1)));
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    union(out)
}

fn points(s: &[Span]) -> impl Iterator<Item = i64> + '_ {
    s.iter().flat_map(|&(lo, hi)| lo..=hi)
}

fn size(s: &[Span]) -> i64 {
    s.iter().map(|(lo, hi)| hi - lo + 1).sum()
}

/// The first range of `s`, sorted and disjoint, that ends at `x` or later.
fn first_reaching(s: &[Span], x: i64) -> usize {
    s.partition_point(|&(_, hi)| {
        #[cfg(test)]
        work::add(work::DOMAIN, 1);
        hi < x
    })
}

fn holds(s: &[Span], x: i64) -> bool {
    s.get(first_reaching(s, x)).is_some_and(|&(lo, _)| lo <= x)
}

fn run_image(r: &ReadRun) -> Span {
    match r.at {
        ReadAt::Offset(k) => (r.lo + k, r.hi + k),
        ReadAt::Element(g) => (g, g),
    }
}

fn image(runs: &[ReadRun]) -> Vec<Span> {
    #[cfg(test)]
    work::add(work::LOOKUP, runs.len());
    union(runs.iter().map(run_image).collect())
}

/// `runs` sorted, without repeats and joined where one run continues another.
/// One index alone reads a fixed element. An index and element can still be in
/// both a run of an offset and a longer one of a fixed element.
fn tidy(runs: Vec<ReadRun>) -> Vec<ReadRun> {
    let mut offsets: BTreeMap<i64, Vec<Span>> = BTreeMap::new();
    let mut elements: BTreeMap<i64, Vec<Span>> = BTreeMap::new();
    for r in runs.into_iter().filter(|r| r.lo <= r.hi) {
        match r.at {
            ReadAt::Offset(k) if r.lo < r.hi => offsets.entry(k).or_default().push((r.lo, r.hi)),
            ReadAt::Offset(k) => elements.entry(r.lo + k).or_default().push((r.lo, r.lo)),
            ReadAt::Element(g) => elements.entry(g).or_default().push((r.lo, r.hi)),
        }
    }
    for s in offsets.values_mut().chain(elements.values_mut()) {
        *s = union(std::mem::take(s));
    }
    // A lone index next to (or inside) a run of its offset belongs to it. The
    // lone indices of an offset are walked in order beside its runs, and one
    // that joined takes the next with it.
    let mut lone: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (&g, s) in &elements {
        for &(x, _) in s.iter().filter(|s| s.0 == s.1) {
            if offsets.contains_key(&(g - x)) {
                lone.entry(g - x).or_default().push(x);
            }
        }
    }
    let mut joined: HashSet<(i64, i64)> = HashSet::new();
    for (k, xs) in lone {
        let s = offsets.get_mut(&k).expect("an offset with runs");
        let mut i = 0;
        let mut last = None;
        let mut add = Vec::new();
        for x in xs {
            while i < s.len() && s[i].1 + 1 < x {
                i += 1;
                #[cfg(test)]
                work::add(work::TIDY, 1);
            }
            #[cfg(test)]
            work::add(work::TIDY, 1);
            if last == Some(x - 1) || s.get(i).is_some_and(|&(lo, _)| lo - 1 <= x) {
                last = Some(x);
                add.push((x, x));
                joined.insert((x, x + k));
            }
        }
        s.extend(add);
        *s = union(std::mem::take(s));
    }
    for (&g, s) in &mut elements {
        s.retain(|&(lo, hi)| lo != hi || !joined.contains(&(lo, g)));
    }
    let mut out = Vec::new();
    for (k, s) in offsets {
        out.extend(s.into_iter().map(|(lo, hi)| ReadRun {
            lo,
            hi,
            at: ReadAt::Offset(k),
        }));
    }
    for (g, s) in elements {
        out.extend(s.into_iter().map(|(lo, hi)| ReadRun {
            lo,
            hi,
            at: ReadAt::Element(g),
        }));
    }
    out.sort_unstable();
    out
}

/// What the scaling test counts, each kind of work apart from the others.
#[cfg(test)]
mod work {
    use std::cell::Cell;

    pub const BUILD: usize = 0; // runs put into an index
    pub const LOOKUP: usize = 1; // index nodes visited or runs scanned for an image
    pub const DOMAIN: usize = 2; // ranges of a domain probed
    pub const OFFSETS: usize = 3; // elements listed
    pub const MEET: usize = 4;
    pub const TIDY: usize = 5;

    thread_local! { static COUNTS: Cell<[usize; 6]> = const { Cell::new([0; 6]) }; }

    pub fn add(kind: usize, n: usize) {
        let mut c = COUNTS.get();
        c[kind] += n;
        COUNTS.set(c);
    }

    pub fn take() -> [usize; 6] {
        COUNTS.replace([0; 6])
    }
}

/// Runs are sorted by start. Store each subtree's maximum end at its midpoint
/// so even a long run overlapping many short ones cannot force a full scan.
fn run_index(runs: &[ReadRun]) -> Vec<i64> {
    fn build(runs: &[ReadRun], ends: &mut [i64]) -> i64 {
        if runs.is_empty() {
            return i64::MIN;
        }
        let m = runs.len() / 2;
        ends[m] = runs[m]
            .hi
            .max(build(&runs[..m], &mut ends[..m]))
            .max(build(&runs[m + 1..], &mut ends[m + 1..]));
        ends[m]
    }
    #[cfg(test)]
    work::add(work::BUILD, runs.len());
    let mut ends = vec![0; runs.len()];
    build(runs, &mut ends);
    ends
}

fn intersecting(runs: &[ReadRun], ends: &[i64], span: Span, visit: &mut impl FnMut(&ReadRun)) {
    if runs.is_empty() {
        return;
    }
    #[cfg(test)]
    work::add(work::LOOKUP, 1);
    let m = runs.len() / 2;
    if ends[m] < span.0 || runs[0].lo > span.1 {
        return;
    }
    intersecting(&runs[..m], &ends[..m], span, visit);
    if runs[m].lo <= span.1 && runs[m].hi >= span.0 {
        visit(&runs[m]);
    }
    intersecting(&runs[m + 1..], &ends[m + 1..], span, visit);
}

/// The runs that read `inner` at what each run of `outer` gives.
fn through(outer: &[ReadRun], inner: &[ReadRun]) -> Vec<ReadRun> {
    let mut out = Vec::new();
    let ends = run_index(inner);
    for o in outer {
        intersecting(inner, &ends, run_image(o), &mut |i| match o.at {
            ReadAt::Offset(k) => out.push(ReadRun {
                lo: o.lo.max(i.lo - k),
                hi: o.hi.min(i.hi - k),
                at: match i.at {
                    ReadAt::Offset(m) => ReadAt::Offset(k + m),
                    e => e,
                },
            }),
            ReadAt::Element(g) => out.push(ReadRun {
                lo: o.lo,
                hi: o.hi,
                at: match i.at {
                    ReadAt::Offset(m) => ReadAt::Element(g + m),
                    e => e,
                },
            }),
        });
    }
    tidy(out)
}

/// `runs` where the element they read lies in `to`.
fn runs_into(runs: &[ReadRun], to: &[Span]) -> Vec<ReadRun> {
    let same: Vec<ReadRun> = to
        .iter()
        .map(|&(lo, hi)| ReadRun {
            lo,
            hi,
            at: ReadAt::Offset(0),
        })
        .collect();
    through(runs, &same)
}

/// `runs` at the output indices `at` only.
fn runs_at(runs: &[ReadRun], at: &[Span]) -> Vec<ReadRun> {
    let mut out = Vec::new();
    for r in runs {
        for &(lo, hi) in at[first_reaching(at, r.lo)..]
            .iter()
            .take_while(|s| s.0 <= r.hi)
        {
            out.push(ReadRun {
                lo: lo.max(r.lo),
                hi: hi.min(r.hi),
                at: r.at,
            });
        }
    }
    tidy(out)
}

fn covered(runs: &[ReadRun]) -> Vec<Span> {
    union(runs.iter().map(|r| (r.lo, r.hi)).collect())
}

/// Whether some output index reads more than one element along the axis.
fn several(a: &AxisRead) -> bool {
    match a {
        AxisRead::Every => true,
        AxisRead::Fixed(s) => size(s) > 1,
        AxisRead::Runs { runs, .. } => {
            let mut s: Vec<Span> = runs.iter().map(|r| (r.lo, r.hi)).collect();
            s.sort_unstable();
            s.windows(2).any(|w| w[1].0 <= w[0].1)
        }
    }
}

/// How many of `axes` follow output axis `d`.
fn followers(axes: &[AxisRead], d: usize) -> usize {
    axes.iter()
        .filter(|a| matches!(a, AxisRead::Runs { axis, .. } if *axis == d))
        .count()
}

/// `a` restricted to the elements `to`; the output cells `dom` it leaves.
/// `None` when no output cell reads any of them.
fn restrict(a: &AxisRead, to: &[Span], dom: &mut [Vec<Span>]) -> Option<AxisRead> {
    match a {
        AxisRead::Every => Some(AxisRead::Every),
        AxisRead::Fixed(s) => {
            let s = meet(s, to);
            (!s.is_empty()).then_some(AxisRead::Fixed(s))
        }
        AxisRead::Runs { axis, runs } => {
            let runs = runs_into(runs, to);
            dom[*axis] = meet(&dom[*axis], &covered(&runs));
            (!dom[*axis].is_empty()).then_some(AxisRead::Runs { axis: *axis, runs })
        }
    }
}

// ---- reads ----

/// One read of `variable` by an output (a state's derivative or an
/// observed), over the output cells `dom`.
#[derive(Debug, Clone, PartialEq)]
struct Read {
    variable: String,
    dom: Vec<Vec<Span>>,
    axes: Vec<AxisRead>,
    exact: bool,
}

/// `outer`, a read of an observed, as the read `inner` its definition makes.
fn compose(outer: &Read, inner: &Read) -> Option<Read> {
    let mut dom = outer.dom.clone();
    let mut exact = outer.exact && inner.exact;
    let mut taken = Vec::with_capacity(outer.axes.len());
    for (d, (a, to)) in outer.axes.iter().zip(&inner.dom).enumerate() {
        let t = restrict(a, to, &mut dom)?;
        if *a == AxisRead::Every || (several(&t) && followers(&inner.axes, d) > 1) {
            exact = false;
        }
        taken.push(t);
    }
    let axes = inner
        .axes
        .iter()
        .map(|a| match a {
            AxisRead::Runs { axis, runs } => match &taken[*axis] {
                AxisRead::Every => AxisRead::Every,
                AxisRead::Fixed(s) => AxisRead::Fixed(image(&runs_at(runs, s))),
                AxisRead::Runs { axis, runs: o } => AxisRead::Runs {
                    axis: *axis,
                    runs: through(o, runs),
                },
            },
            a => a.clone(),
        })
        .collect();
    Some(Read {
        variable: inner.variable.clone(),
        dom,
        axes,
        exact,
    })
}

/// The reads of one output, per variable in the order first met.
#[derive(Debug, Default)]
struct ReadList {
    order: Vec<String>,
    by: HashMap<String, Vec<Read>>,
}

impl ReadList {
    fn add(&mut self, mut r: Read) {
        for a in &mut r.axes {
            if let AxisRead::Runs { axis, runs } = a {
                *runs = runs_at(runs, &r.dom[*axis]);
                if runs.is_empty() {
                    return;
                }
            }
        }
        if !self.by.contains_key(&r.variable) {
            self.order.push(r.variable.clone());
        }
        let list = self.by.entry(r.variable.clone()).or_default();
        for have in list.iter_mut().filter(|h| h.dom == r.dom) {
            let other: Vec<usize> = (0..r.axes.len())
                .filter(|&d| have.axes[d] != r.axes[d])
                .collect();
            match other[..] {
                [] => {
                    have.exact |= r.exact;
                    return;
                }
                [d] => {
                    let joined = match (&have.axes[d], &r.axes[d]) {
                        (AxisRead::Fixed(a), AxisRead::Fixed(b)) => {
                            Some(AxisRead::Fixed(union(a.iter().chain(b).copied().collect())))
                        }
                        (
                            AxisRead::Runs { axis: p, runs: a },
                            AxisRead::Runs { axis: q, runs: b },
                        ) if p == q => Some(AxisRead::Runs {
                            axis: *p,
                            runs: tidy(a.iter().chain(b).copied().collect()),
                        }),
                        _ => None,
                    };
                    if let Some(a) = joined {
                        have.axes[d] = a;
                        have.exact &= r.exact;
                        return;
                    }
                }
                _ => {}
            }
        }
        list.push(r);
        if list.len() > MAX_READS {
            *list = vec![hull(list)];
        }
    }

    fn into_reads(mut self) -> Vec<Read> {
        self.order
            .iter()
            .flat_map(|v| self.by.remove(v).unwrap_or_default())
            .collect()
    }
}

/// One read that covers every read of `list` (all of one variable).
fn hull(list: &[Read]) -> Read {
    let mut out = list[0].clone();
    out.exact = false;
    for r in &list[1..] {
        for (a, b) in out.dom.iter_mut().zip(&r.dom) {
            *a = union(a.iter().chain(b).copied().collect());
        }
        for (a, b) in out.axes.iter_mut().zip(&r.axes) {
            *a = match (&*a, b) {
                (AxisRead::Fixed(x), AxisRead::Fixed(y)) => {
                    AxisRead::Fixed(union(x.iter().chain(y).copied().collect()))
                }
                (AxisRead::Runs { axis: p, runs: x }, AxisRead::Runs { axis: q, runs: y })
                    if p == q =>
                {
                    AxisRead::Runs {
                        axis: *p,
                        runs: tidy(x.iter().chain(y).copied().collect()),
                    }
                }
                _ => AxisRead::Every,
            };
        }
    }
    out
}

// ---- the walk ----

#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    State,
    Parameter,
    Observed,
}

#[derive(Debug, Clone)]
struct Array {
    source: Source,
    extent: Vec<Span>,
}

/// The values a subscript or a loop symbol takes. `choices` names the
/// reduction indices (and other several-valued symbols) it varies with: two
/// axes that share one do not vary independently.
#[derive(Debug, Clone)]
struct Values {
    at: AxisRead,
    choices: BTreeSet<u32>,
}

impl Values {
    fn every() -> Values {
        Values {
            at: AxisRead::Every,
            choices: BTreeSet::new(),
        }
    }
}

/// Where the walk is: the loop symbols in force, the output cells that reach
/// it, and whether every one of them does.
#[derive(Debug, Clone)]
struct Env {
    symbols: HashMap<String, Values>,
    dom: Vec<Vec<Span>>,
    exact: bool,
}

struct Walk<'a> {
    ops: &'a Instances,
    arrays: &'a HashMap<String, Array>,
    tables: &'a HashMap<String, Arc<ArrayD<f64>>>,
    /// The observed a recurrence defines: its reads of itself are its own.
    defines: Option<&'a str>,
    reads: ReadList,
    choices: u32,
    depth: usize,
    evaluations: u64,
}

/// An `output_idx` entry that is a literal position, not a symbol.
fn is_literal_index(name: &str) -> bool {
    name.parse::<i64>().is_ok()
}

impl Walk<'_> {
    /// A symbol that takes every value of `s`.
    fn choice(&mut self, s: Vec<Span>) -> Values {
        let mut choices = BTreeSet::new();
        if size(&s) > 1 {
            self.choices += 1;
            choices.insert(self.choices);
        }
        Values {
            at: AxisRead::Fixed(s),
            choices,
        }
    }

    /// `v` restricted to `to`, narrowing `env` to the output cells it leaves;
    /// `None` when there are none.
    fn clip(&self, v: &Values, to: &[Span], env: &mut Env) -> Option<Values> {
        let at = restrict(&v.at, to, &mut env.dom)?;
        // Another axis that varies with the same choice is not narrowed.
        if v.at == AxisRead::Every || (!v.choices.is_empty() && at != v.at) {
            env.exact = false;
        }
        Some(Values {
            at,
            choices: v.choices.clone(),
        })
    }

    /// Record a read of `name` at `subs`.
    fn record(&mut self, name: &str, subs: &[Values], env: &Env) {
        if self.defines == Some(name) {
            return;
        }
        let Some(array) = self.arrays.get(name) else {
            return;
        };
        let mut env = env.clone();
        let mut axes = Vec::with_capacity(array.extent.len());
        let mut choices = BTreeSet::new();
        for (d, &whole) in array.extent.iter().enumerate() {
            // An axis no subscript names is read whole (a partial read, or a
            // read at the wrong rank).
            let v = match subs.get(d) {
                Some(v) if subs.len() <= array.extent.len() => v.clone(),
                _ => self.choice(vec![whole]),
            };
            if array.source == Source::Parameter && !within(&v.at, whole) {
                // Outside its range a parameter wraps, clamps or faults, by
                // its declared policy; a state or an observed reads zero.
                env.exact = false;
                axes.push(AxisRead::Every);
                continue;
            }
            let Some(v) = self.clip(&v, &[whole], &mut env) else {
                return;
            };
            for c in v.choices {
                if !choices.insert(c) {
                    env.exact = false;
                }
            }
            axes.push(v.at);
        }
        self.reads.add(Read {
            variable: name.to_string(),
            dom: env.dom,
            axes,
            exact: env.exact,
        });
    }

    /// A read of the whole of `name`.
    fn whole(&mut self, name: &str, env: &Env) {
        let Some(rank) = self.arrays.get(name).map(|a| a.extent.len()) else {
            return;
        };
        let mut env = env.clone();
        env.exact &= rank == 0;
        self.record(name, &[], &env);
    }

    /// Walk `e`, evaluated once at each output cell of `env`.
    fn expr(&mut self, e: &Expr, fr: &Frame, env: &Env) {
        match e {
            Expr::Number(_) | Expr::Integer(_) => {}
            Expr::Variable(v) => match fr.leaf(v) {
                (Expr::Variable(n), _) => {
                    if !env.symbols.contains_key(&n) {
                        self.whole(&n, env);
                    }
                }
                (x, f) => self.expr(&x, &f, env),
            },
            Expr::Operator(node) => match node.op.as_str() {
                "const" => {}
                "index" if !node.args.is_empty() => self.at(e, fr, &[], env),
                "faq" => self.faq(node, fr, None, env),
                "makearray" => {
                    let Some(Ok(extent)) =
                        node.regions.as_deref().map(crate::types::makearray_extent)
                    else {
                        return self.children(node, fr, env);
                    };
                    let subs: Vec<Values> =
                        extent.iter().map(|&n| self.choice(vec![(1, n)])).collect();
                    self.makearray(node, fr, &subs, env);
                }
                APPLY_OP => {
                    if let Some((body, f)) = self.enter(node, fr) {
                        self.expr(&body, &f, env);
                        self.depth -= 1;
                    } else {
                        self.children(node, fr, env);
                    }
                }
                "ifelse" if node.args.len() == 3 => {
                    self.expr(&node.args[0], fr, env);
                    let arms = self.arms(node, fr, env);
                    self.expr(&node.args[1], fr, &arms);
                    self.expr(&node.args[2], fr, &arms);
                }
                _ => self.children(node, fr, env),
            },
        }
    }

    /// Every child of `node`: what any operator reads whose operands are
    /// evaluated here. A symbol the operator binds itself is unknown to
    /// `env`, so a subscript that names it reads every element.
    fn children(&mut self, node: &ExpressionNode, fr: &Frame, env: &Env) {
        node.for_each_child(&mut |c| self.expr(c, fr, env));
    }

    /// Both arms of an `ifelse` count as read. Where the condition reads no
    /// input, one arm is never the value at a given cell.
    fn arms(&mut self, node: &ExpressionNode, fr: &Frame, env: &Env) -> Env {
        let mut out = env.clone();
        out.exact &= self.reads_input(&node.args[0], fr, env);
        out
    }

    fn reads_input(&mut self, e: &Expr, fr: &Frame, env: &Env) -> bool {
        match e {
            Expr::Variable(v) => match fr.leaf(v) {
                (Expr::Variable(n), _) => {
                    !env.symbols.contains_key(&n) && !self.tables.contains_key(&n)
                }
                (x, f) => self.reads_input(&x, &f, env),
            },
            Expr::Operator(node) => {
                node.op == APPLY_OP || node.any_child(&mut |c| self.reads_input(c, fr, env))
            }
            _ => false,
        }
    }

    /// The body of the instance `node` names and the frame it is read in.
    /// The caller leaves it with `self.depth -= 1`.
    fn enter(&mut self, node: &Arc<ExpressionNode>, fr: &Frame) -> Option<(Expr, Frame)> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let inst = self.ops.instance_of_node(node).ok()?;
        let r = reference_node(node)?;
        self.depth += 1;
        Some((inst.body.clone(), fr.enter(&r, &inst.definition)))
    }

    /// The element of the array `e` at `subs`.
    fn at(&mut self, e: &Expr, fr: &Frame, subs: &[Values], env: &Env) {
        match e {
            Expr::Number(_) | Expr::Integer(_) => {}
            Expr::Variable(v) => match fr.leaf(v) {
                (Expr::Variable(n), _) => {
                    if env.symbols.contains_key(&n) {
                        return;
                    }
                    if subs.is_empty() {
                        self.whole(&n, env);
                    } else {
                        self.record(&n, subs, env);
                    }
                }
                (x, f) => self.at(&x, &f, subs, env),
            },
            Expr::Operator(node) => match node.op.as_str() {
                "const" => {}
                "index" if !node.args.is_empty() => {
                    let mut all: Vec<Values> = Vec::with_capacity(node.args.len());
                    for s in &node.args[1..] {
                        self.expr(s, fr, env);
                        all.push(self.subscript(s, fr, env));
                    }
                    all.extend(subs.iter().cloned());
                    self.at(&node.args[0], fr, &all, env);
                }
                _ if subs.is_empty() => self.expr(e, fr, env),
                "faq" => self.faq(node, fr, Some(subs), env),
                "makearray" => self.makearray(node, fr, subs, env),
                APPLY_OP => {
                    if let Some((body, f)) = self.enter(node, fr) {
                        self.at(&body, &f, subs, env);
                        self.depth -= 1;
                    } else {
                        self.children(node, fr, env);
                    }
                }
                _ if crate::op_registry::is_elementwise_node(node) => {
                    let mut arms = env.clone();
                    if node.op == "ifelse" && node.args.len() == 3 {
                        arms = self.arms(node, fr, env);
                    }
                    for (k, a) in node.args.iter().enumerate() {
                        let env = if k == 0 { env } else { &arms };
                        // An operand of another rank is broadcast by rules
                        // the build has applied where it could: read whole.
                        if self.rank(a, fr, env) == Some(subs.len()) {
                            self.at(a, fr, subs, env);
                        } else {
                            self.expr(a, fr, env);
                        }
                    }
                }
                _ => self.expr(e, fr, env),
            },
        }
    }

    /// The rank of `e`, when the walk can tell.
    fn rank(&mut self, e: &Expr, fr: &Frame, env: &Env) -> Option<usize> {
        match e {
            Expr::Number(_) | Expr::Integer(_) => Some(0),
            Expr::Variable(v) => match fr.leaf(v) {
                (Expr::Variable(n), _) => {
                    if env.symbols.contains_key(&n) {
                        return Some(0);
                    }
                    if let Some(t) = self.tables.get(&n) {
                        return Some(t.ndim());
                    }
                    Some(self.arrays.get(&n).map_or(0, |a| a.extent.len()))
                }
                (x, f) => self.rank(&x, &f, env),
            },
            Expr::Operator(node) => match node.op.as_str() {
                "const" => Some(
                    node.value
                        .as_ref()
                        .and_then(crate::ConstValue::array)
                        .map_or(0, |a| a.ndim()),
                ),
                "index" if !node.args.is_empty() => self
                    .rank(&node.args[0], fr, env)?
                    .checked_sub(node.args.len() - 1),
                "faq" => Some(node.output_idx.as_ref().map_or(0, Vec::len)),
                "makearray" => node.regions.as_ref()?.first().map(Vec::len),
                APPLY_OP => {
                    let (body, f) = self.enter(node, fr)?;
                    let r = self.rank(&body, &f, env);
                    self.depth -= 1;
                    r
                }
                _ if crate::op_registry::is_elementwise_node(node) => {
                    let mut most = 0;
                    for a in &node.args {
                        most = most.max(self.rank(a, fr, env)?);
                    }
                    Some(most)
                }
                _ => None,
            },
        }
    }

    /// A `faq`: its element at the positions `subs`, or its whole value.
    fn faq(&mut self, node: &ExpressionNode, fr: &Frame, subs: Option<&[Values]>, env: &Env) {
        let names = node.output_idx.clone().unwrap_or_default();
        let symbols: Vec<String> = names
            .iter()
            .filter(|n| !is_literal_index(n))
            .cloned()
            .collect();
        let slots = match subs {
            Some(s) if s.len() == names.len() => &names,
            Some(s) if s.len() == symbols.len() => &symbols,
            Some(_) => return self.faq(node, fr, None, env),
            None => &names,
        };
        let mut inner = env.clone();
        for (d, name) in slots.iter().enumerate() {
            if is_literal_index(name) {
                continue;
            }
            let range = faq_ranges(node, std::slice::from_ref(name)).map(|r| r[0]);
            let v = match (subs, range) {
                (_, None) => Values::every(),
                (None, Some(r)) => self.choice(vec![r]),
                (Some(s), Some((lo, hi))) => {
                    // Position `p` along the axis is the symbol's `p`-th value.
                    let v = shifted(&s[d], lo - 1);
                    match self.clip(&v, &[(lo, hi)], &mut inner) {
                        Some(v) => v,
                        None => return,
                    }
                }
            };
            inner.symbols.insert(name.clone(), v);
        }
        for name in contracted_of(node) {
            let spec = node.ranges.as_ref().and_then(|r| r.get(&name));
            let v = match spec {
                Some(RangeSpec::RaggedDyn { offsets, of }) => {
                    self.ragged(offsets, of, env);
                    Values::every()
                }
                Some(s) => match s.bounds() {
                    Some([lo, hi]) if lo > hi => return,
                    Some([lo, hi]) => self.choice(vec![(lo, hi)]),
                    None => Values::every(),
                },
                None => Values::every(),
            };
            inner.symbols.insert(name, v);
        }
        if let Some(join) = &node.join {
            self.join(join, &inner);
            inner.exact = false;
        }
        if let Some(f) = &node.filter {
            self.expr(f, fr, &inner);
            inner.exact = false;
        }
        // (`args` is the declared operand list, which nothing evaluates.)
        for c in node.key.as_deref().into_iter().chain(node.expr.as_deref()) {
            self.expr(c, fr, &inner);
        }
    }

    /// The length table of a ragged range, read at its parent indices.
    fn ragged(&mut self, offsets: &str, of: &[String], env: &Env) {
        let subs: Vec<Values> = of
            .iter()
            .map(|n| env.symbols.get(n).cloned().unwrap_or_else(Values::every))
            .collect();
        self.record(offsets, &subs, env);
    }

    /// The key columns a join reads, each whole.
    fn join(&mut self, join: &[JoinClause], env: &Env) {
        for c in join {
            for n in c.on.iter().flatten() {
                self.whole(n, env);
            }
            if let Some(o) = &c.overlap {
                for n in o.src_env.iter().chain(&o.tgt_env) {
                    self.whole(n, env);
                }
            }
        }
    }

    /// The element of a `makearray` at `subs`: of the last region that holds
    /// it.
    fn makearray(&mut self, node: &ExpressionNode, fr: &Frame, subs: &[Values], env: &Env) {
        let (Some(regions), Some(values)) = (&node.regions, &node.values) else {
            return self.children(node, fr, env);
        };
        let Some(boxes) = regions
            .iter()
            .map(|r| region_box(r).filter(|b| b.len() == subs.len()))
            .collect::<Option<Vec<_>>>()
        else {
            return self.children(node, fr, env);
        };
        for (r, (own, value)) in boxes.iter().zip(values).enumerate() {
            if own.iter().any(|(lo, hi)| lo > hi) {
                continue;
            }
            let (parts, whole) = seen_boxes(own, &boxes[r + 1..]);
            for b in parts {
                let mut inner = env.clone();
                inner.exact &= whole;
                let mut at = Vec::with_capacity(subs.len());
                for (s, &range) in subs.iter().zip(&b) {
                    match self.clip(s, &[range], &mut inner) {
                        Some(v) => at.push(v),
                        None => break,
                    }
                }
                if at.len() < subs.len() {
                    continue;
                }
                for (n, v) in node.output_idx.iter().flatten().zip(&at) {
                    inner.symbols.insert(n.clone(), v.clone());
                }
                self.region_value(value, fr, own, &at, &inner);
            }
        }
    }

    /// The value of the region `own` at the positions `at` of the assembled
    /// array.
    fn region_value(&mut self, e: &Expr, fr: &Frame, own: &[Span], at: &[Values], env: &Env) {
        if let Expr::Variable(v) = e
            && let (x @ Expr::Operator(_), f) = fr.leaf(v)
        {
            return self.region_value(&x, &f, own, at, env);
        }
        if let Expr::Operator(node) = e {
            if node.op == APPLY_OP
                && let Some((body, f)) = self.enter(node, fr)
            {
                self.region_value(&body, &f, own, at, env);
                self.depth -= 1;
                return;
            }
            if node.op == "faq"
                && let Some(names) = node.output_idx.as_ref().filter(|n| !n.is_empty())
                && let Some(ranges) = faq_ranges(node, names)
            {
                let extent = |s: &[Span]| -> Vec<usize> {
                    s.iter()
                        .map(|(lo, hi)| (hi - lo + 1).max(0) as usize)
                        .collect()
                };
                if let Some(axes) = region_value_axes(&extent(&ranges), &extent(own)) {
                    let subs: Vec<Values> = (0..own.len())
                        .filter(|&d| axes[d])
                        .map(|d| shifted(&at[d], 1 - own[d].0))
                        .collect();
                    return self.faq(node, fr, Some(&subs), env);
                }
                return self.expr(e, fr, env);
            }
            if crate::op_registry::is_elementwise_node(node) {
                let mut arms = env.clone();
                if node.op == "ifelse" && node.args.len() == 3 {
                    arms = self.arms(node, fr, env);
                }
                for (k, a) in node.args.iter().enumerate() {
                    self.region_value(a, fr, own, at, if k == 0 { env } else { &arms });
                }
                return;
            }
        }
        if self.rank(e, fr, env) == Some(own.len()) && own.iter().all(|r| r.0 == 1) {
            self.at(e, fr, at, env);
        } else {
            self.expr(e, fr, env);
        }
    }

    // ---- subscripts ----

    /// The values the subscript `e` takes.
    fn subscript(&mut self, e: &Expr, fr: &Frame, env: &Env) -> Values {
        let mut names = BTreeSet::new();
        if !self.names(e, fr, env, &mut names) {
            return Values::every();
        }
        let bound: Vec<(String, Values)> = names
            .into_iter()
            .map(|n| (n.clone(), env.symbols[&n].clone()))
            .collect();
        let choices: BTreeSet<u32> = bound
            .iter()
            .flat_map(|(_, v)| v.choices.iter().copied())
            .collect();
        if bound.iter().any(|(_, v)| v.at == AxisRead::Every) {
            return Values::every();
        }
        let mut at = HashMap::new();
        if bound.is_empty() {
            return match self.value(e, fr, &at) {
                Some(g) => Values {
                    at: AxisRead::Fixed(vec![(g, g)]),
                    choices,
                },
                None => Values::every(),
            };
        }
        // The one symbol whose values are walked: the one that follows an
        // output index, else the longest.
        let follow: Vec<usize> = (0..bound.len())
            .filter(|&k| matches!(bound[k].1.at, AxisRead::Runs { .. }))
            .collect();
        let main = match follow[..] {
            [k] => k,
            [] => (0..bound.len())
                .rev()
                .max_by_key(|&k| match &bound[k].1.at {
                    AxisRead::Fixed(s) => size(s),
                    _ => 0,
                })
                .expect("a subscript that names a symbol"),
            _ => return Values::every(),
        };
        let others: Vec<(&str, Vec<i64>)> = bound
            .iter()
            .enumerate()
            .filter(|(k, _)| *k != main)
            .map(|(_, (n, v))| match &v.at {
                AxisRead::Fixed(s) => (n.as_str(), points(s).take(65).collect()),
                _ => unreachable!("one symbol follows an output index"),
            })
            .collect();
        let count = others
            .iter()
            .fold(1i64, |c, (_, v)| c.saturating_mul(v.len() as i64));
        if count > MAX_COMBINATIONS {
            return Values::every();
        }
        let (name, values) = &bound[main];
        let over = match &values.at {
            AxisRead::Fixed(s) => s.clone(),
            AxisRead::Runs { runs, .. } => image(runs),
            AxisRead::Every => unreachable!("returned above"),
        };
        let mut runs: Vec<ReadRun> = Vec::new();
        for c in 0..count {
            let mut rest = c;
            for (n, v) in &others {
                at.insert(n.to_string(), v[(rest % v.len() as i64) as usize]);
                rest /= v.len() as i64;
            }
            for x in points(&over) {
                at.insert(name.clone(), x);
                let Some(g) = self.value(e, fr, &at) else {
                    return Values::every();
                };
                // One run per index here; joined below.
                match runs.last_mut() {
                    Some(r) if r.hi + 1 == x && r.at == ReadAt::Offset(g - x) => r.hi = x,
                    Some(r) if r.hi + 1 == x && r.at == ReadAt::Element(g) => r.hi = x,
                    Some(r) if r.lo == r.hi && r.hi + 1 == x && run_image(r).0 == g => {
                        *r = ReadRun {
                            lo: r.lo,
                            hi: x,
                            at: ReadAt::Element(g),
                        }
                    }
                    _ => runs.push(ReadRun {
                        lo: x,
                        hi: x,
                        at: ReadAt::Offset(g - x),
                    }),
                }
            }
        }
        let runs = tidy(runs);
        let at = match &values.at {
            AxisRead::Runs { axis, runs: o } => AxisRead::Runs {
                axis: *axis,
                runs: through(o, &runs),
            },
            _ => AxisRead::Fixed(image(&runs)),
        };
        Values { at, choices }
    }

    /// The loop symbols the subscript `e` names; `false` when it also reads
    /// something that is not known when the program is built.
    fn names(&mut self, e: &Expr, fr: &Frame, env: &Env, out: &mut BTreeSet<String>) -> bool {
        match e {
            Expr::Number(_) | Expr::Integer(_) => true,
            Expr::Variable(v) => match fr.leaf(v) {
                (Expr::Variable(n), _) => {
                    let known = env.symbols.contains_key(&n);
                    if known {
                        out.insert(n);
                    }
                    known
                }
                (x, f) => self.names(&x, &f, env, out),
            },
            Expr::Operator(node) => match node.op.as_str() {
                "const" => true,
                "index" if self.table(node, fr).is_some() => {
                    node.args[1..].iter().all(|a| self.names(a, fr, env, out))
                }
                "+" | "-" | "*" | "/" | "neg" | "floor" | "ceil" | "mod" | "min" | "max"
                | "ifelse" | "<" | "<=" | ">" | ">=" | "==" | "!=" | "and" | "or" | "not" => {
                    node.args.iter().all(|a| self.names(a, fr, env, out))
                }
                _ => false,
            },
        }
    }

    /// The table `node`, an `index`, reads, when it is a `const` array.
    fn table(&self, node: &ExpressionNode, fr: &Frame) -> Option<Arc<ArrayD<f64>>> {
        let base = match node.args.first()? {
            Expr::Variable(v) => fr.leaf(v).0,
            e => e.clone(),
        };
        let table = match &base {
            Expr::Variable(n) => Arc::clone(self.tables.get(n)?),
            e => self
                .ops
                .registry()
                .const_operand(e)?
                .value
                .as_ref()?
                .array()?,
        };
        (table.ndim() + 1 == node.args.len()).then_some(table)
    }

    /// The value of the subscript `e` with its symbols at `at`: the integer
    /// arithmetic every subscript evaluator shares (`None` where it has
    /// none).
    fn value(&mut self, e: &Expr, fr: &Frame, at: &HashMap<String, i64>) -> Option<i64> {
        self.evaluations += 1;
        self.integer(e, fr, at)
    }

    fn integer(&self, e: &Expr, fr: &Frame, at: &HashMap<String, i64>) -> Option<i64> {
        let whole = |x: f64| (x.fract() == 0.0 && x.abs() < 9e15).then_some(x as i64);
        let node = match e {
            Expr::Integer(n) => return Some(*n),
            Expr::Number(x) => return whole(*x),
            Expr::Variable(v) => {
                return match fr.leaf(v) {
                    (Expr::Variable(n), _) => at.get(&n).copied(),
                    (x, f) => self.integer(&x, &f, at),
                };
            }
            Expr::Operator(node) => node,
        };
        let a = &node.args;
        let arg = |k: usize| self.integer(a.get(k)?, fr, at);
        let fold = |f: fn(i64, i64) -> Option<i64>| {
            let mut acc = arg(0)?;
            for k in 1..a.len() {
                acc = f(acc, arg(k)?)?;
            }
            Some(acc)
        };
        match node.op.as_str() {
            "const" => whole(node.value.as_ref()?.as_f64()?),
            "index" => {
                let table = self.table(node, fr)?;
                let mut at_ = Vec::with_capacity(table.ndim());
                for d in 0..table.ndim() {
                    let k = arg(d + 1)?;
                    if k < 1 || k > table.shape()[d] as i64 {
                        return None;
                    }
                    at_.push(k as usize - 1);
                }
                whole(*table.get(ndarray::IxDyn(&at_))?)
            }
            "+" => fold(i64::checked_add),
            "*" => fold(i64::checked_mul),
            "neg" => arg(0)?.checked_neg(),
            "-" if a.len() == 1 => arg(0)?.checked_neg(),
            "-" => fold(i64::checked_sub),
            "min" => fold(|x, y| Some(x.min(y))),
            "max" => fold(|x, y| Some(x.max(y))),
            "/" => {
                let (x, y) = (arg(0)?, arg(1)?);
                (y != 0 && x % y == 0).then(|| x / y)
            }
            "mod" => {
                let (x, y) = (arg(0)?, arg(1)?);
                // The sign of the divisor, as the evaluators' `mod`.
                (y != 0).then(|| x - y * floor_div(x, y))
            }
            op @ ("floor" | "ceil") => {
                let (q, negated) = self.quotient(a.first()?, fr);
                let Some((x, y, f)) = q else { return arg(0) };
                let (x, y) = (self.integer(&x, &f, at)?, self.integer(&y, &f, at)?);
                if y == 0 {
                    return None;
                }
                let x = if negated { x.checked_neg()? } else { x };
                Some(if op == "floor" {
                    floor_div(x, y)
                } else {
                    -floor_div(-x, y)
                })
            }
            "ifelse" => arg(if arg(0)? != 0 { 1 } else { 2 }),
            "not" => Some(i64::from(arg(0)? == 0)),
            "and" => {
                for k in 0..a.len() {
                    if arg(k)? == 0 {
                        return Some(0);
                    }
                }
                Some(1)
            }
            "or" => {
                for k in 0..a.len() {
                    if arg(k)? != 0 {
                        return Some(1);
                    }
                }
                Some(0)
            }
            op => {
                let (x, y) = (arg(0)?, arg(1)?);
                Some(i64::from(match op {
                    "<" => x < y,
                    "<=" => x <= y,
                    ">" => x > y,
                    ">=" => x >= y,
                    "==" => x == y,
                    "!=" => x != y,
                    _ => return None,
                }))
            }
        }
    }

    /// The operands of the quotient `e` is, through minus signs, with the
    /// frame they are read in, and whether their number was odd.
    #[allow(clippy::type_complexity)]
    fn quotient(&self, e: &Expr, fr: &Frame) -> (Option<(Expr, Expr, Frame)>, bool) {
        match e {
            Expr::Variable(v) => match fr.leaf(v) {
                (x @ Expr::Operator(_), f) => self.quotient(&x, &f),
                _ => (None, false),
            },
            Expr::Operator(n) if n.op == "/" && n.args.len() == 2 => (
                Some((n.args[0].clone(), n.args[1].clone(), fr.clone())),
                false,
            ),
            Expr::Operator(n) if (n.op == "-" || n.op == "neg") && n.args.len() == 1 => {
                let (q, s) = self.quotient(&n.args[0], fr);
                (q, !s)
            }
            _ => (None, false),
        }
    }
}

fn floor_div(x: i64, y: i64) -> i64 {
    let q = x / y;
    if x % y != 0 && (x < 0) != (y < 0) {
        q - 1
    } else {
        q
    }
}

/// `v` with `k` added to every value.
fn shifted(v: &Values, k: i64) -> Values {
    let at = match &v.at {
        AxisRead::Every => AxisRead::Every,
        AxisRead::Fixed(s) => AxisRead::Fixed(s.iter().map(|&(a, b)| (a + k, b + k)).collect()),
        AxisRead::Runs { axis, runs } => AxisRead::Runs {
            axis: *axis,
            runs: runs
                .iter()
                .map(|r| ReadRun {
                    at: match r.at {
                        ReadAt::Offset(m) => ReadAt::Offset(m + k),
                        ReadAt::Element(g) => ReadAt::Element(g + k),
                    },
                    ..*r
                })
                .collect(),
        },
    };
    Values {
        at,
        choices: v.choices.clone(),
    }
}

/// Whether every value of `a` lies in `whole`.
fn within(a: &AxisRead, whole: Span) -> bool {
    let s = match a {
        AxisRead::Every => return true,
        AxisRead::Fixed(s) => s.clone(),
        AxisRead::Runs { runs, .. } => image(runs),
    };
    s.iter().all(|r| whole.0 <= r.0 && r.1 <= whole.1)
}

/// The parts of the box `own` no box of `later` covers, and whether they are
/// exactly those (past [`MAX_BOXES`] parts, `own` itself).
fn seen_boxes(own: &[Span], later: &[Vec<Span>]) -> (Vec<Vec<Span>>, bool) {
    let mut parts = vec![own.to_vec()];
    for cut in later {
        let mut next = Vec::new();
        for b in parts {
            let both: Vec<Span> = b
                .iter()
                .zip(cut)
                .map(|(x, y)| (x.0.max(y.0), x.1.min(y.1)))
                .collect();
            if both.iter().any(|(lo, hi)| lo > hi) {
                next.push(b);
                continue;
            }
            let mut rest = b;
            for d in 0..rest.len() {
                let (lo, hi) = rest[d];
                for side in [(lo, both[d].0 - 1), (both[d].1 + 1, hi)] {
                    if side.0 <= side.1 {
                        let mut p = rest.clone();
                        p[d] = side;
                        next.push(p);
                    }
                }
                rest[d] = both[d];
            }
        }
        if next.len() > MAX_BOXES {
            return (vec![own.to_vec()], false);
        }
        parts = next;
    }
    (parts, true)
}

// ---- the program ----

/// The definitions of a program's observeds and their reads of states and
/// parameters, worked out where an output first reads them.
struct Observeds<'a> {
    rules: HashMap<&'a str, &'a AlgebraicRule>,
    done: HashMap<String, Rc<Vec<Read>>>,
    open: HashSet<String>,
}

struct Report<'a> {
    ops: &'a Instances,
    arrays: HashMap<String, Array>,
    tables: HashMap<String, Arc<ArrayD<f64>>>,
    evaluations: u64,
}

impl Report<'_> {
    fn walk<'w>(&'w self, defines: Option<&'w str>) -> Walk<'w> {
        Walk {
            ops: self.ops,
            arrays: &self.arrays,
            tables: &self.tables,
            defines,
            reads: ReadList::default(),
            choices: 0,
            depth: 0,
            evaluations: 0,
        }
    }

    /// `raw` with each read of an observed replaced by its definition's.
    fn resolve(&mut self, raw: ReadList, obs: &mut Observeds<'_>) -> Vec<Read> {
        let mut out = ReadList::default();
        for r in raw.into_reads() {
            if self.arrays[&r.variable].source != Source::Observed {
                out.add(r);
                continue;
            }
            for inner in self.observed(&r.variable, obs).iter() {
                if let Some(c) = compose(&r, inner) {
                    out.add(c);
                }
            }
        }
        out.into_reads()
    }

    /// The reads of the observed `name`, per element of it.
    fn observed(&mut self, name: &str, obs: &mut Observeds<'_>) -> Rc<Vec<Read>> {
        if let Some(r) = obs.done.get(name) {
            return Rc::clone(r);
        }
        let extent = self.arrays[name].extent.clone();
        let rule = obs.rules.get(name).copied();
        let Some(rule) = rule.filter(|_| obs.open.insert(name.to_string())) else {
            // A definition that reads itself other than as a recurrence, or
            // none the program holds: anything may be read.
            return Rc::new(self.anything(&extent));
        };
        let mut w = self.walk(Some(name));
        let mut env = Env {
            symbols: HashMap::new(),
            dom: extent.iter().map(|&s| vec![s]).collect(),
            exact: true,
        };
        let root = Frame::root();
        match rule {
            AlgebraicRule::ArrayLoop {
                output_idx_names,
                output_ranges,
                body,
                ..
            } => {
                bind_output(&mut env, output_idx_names, output_ranges);
                w.expr(body, &root, &env);
            }
            AlgebraicRule::Recurrence {
                output_idx_names,
                output_ranges,
                body,
                axis,
                ..
            } => {
                bind_output(&mut env, output_idx_names, output_ranges);
                // An element is computed from the elements before it, so it
                // depends on what they read: along the axis it runs, on
                // every index; along another, on every index too unless each
                // of its reads of itself stays at its own index there.
                for (d, n) in output_idx_names.iter().enumerate() {
                    if d == *axis || !stays(body, name, d, n, self.ops) {
                        env.symbols.insert(n.clone(), Values::every());
                    }
                }
                env.exact = false;
                w.expr(body, &root, &env);
            }
            AlgebraicRule::Scalar { body, .. } => {
                let rank = w.rank(body, &root, &env);
                if !extent.is_empty() && rank == Some(extent.len()) {
                    let subs: Vec<Values> = extent
                        .iter()
                        .enumerate()
                        .map(|(axis, &(lo, hi))| Values {
                            at: AxisRead::Runs {
                                axis,
                                runs: tidy(vec![ReadRun {
                                    lo,
                                    hi,
                                    at: ReadAt::Offset(0),
                                }]),
                            },
                            choices: BTreeSet::new(),
                        })
                        .collect();
                    w.at(body, &root, &subs, &env);
                } else {
                    w.expr(body, &root, &env);
                }
            }
        }
        let (raw, n) = (std::mem::take(&mut w.reads), w.evaluations);
        self.evaluations += n;
        let r = Rc::new(self.resolve(raw, obs));
        obs.open.remove(name);
        obs.done.insert(name.to_string(), Rc::clone(&r));
        r
    }

    /// A read of the whole of every state and array parameter.
    fn anything(&self, extent: &[Span]) -> Vec<Read> {
        let mut names: Vec<&String> = self
            .arrays
            .iter()
            .filter(|(_, a)| a.source != Source::Observed)
            .map(|(n, _)| n)
            .collect();
        names.sort();
        names
            .into_iter()
            .map(|n| Read {
                variable: n.clone(),
                dom: extent.iter().map(|&s| vec![s]).collect(),
                axes: vec![AxisRead::Every; self.arrays[n].extent.len()],
                exact: false,
            })
            .collect()
    }
}

/// Bind output symbol `names[d]` to output axis `d`, over `ranges[d]`.
fn bind_output(env: &mut Env, names: &[String], ranges: &[Span]) {
    for (axis, (n, &(lo, hi))) in names.iter().zip(ranges).enumerate() {
        env.dom[axis] = union(vec![(lo, hi)]);
        env.symbols.insert(
            n.clone(),
            Values {
                at: AxisRead::Runs {
                    axis,
                    runs: tidy(vec![ReadRun {
                        lo,
                        hi,
                        at: ReadAt::Offset(0),
                    }]),
                },
                choices: BTreeSet::new(),
            },
        );
    }
}

/// Whether every read `body` makes of `name` has the bare symbol `sym` as
/// its subscript `d`.
fn stays(body: &Expr, name: &str, d: usize, sym: &str, ops: &Instances) -> bool {
    let mut all = true;
    if crate::operator_refs::has_reference(body) {
        // A body may be handed the array under another name.
        let _ = ops;
        return false;
    }
    fn visit(e: &Expr, name: &str, d: usize, sym: &str, all: &mut bool) {
        match e {
            Expr::Variable(v) if v == name => *all = false,
            Expr::Operator(n) => {
                if n.op == "index" && matches!(n.args.first(), Some(Expr::Variable(v)) if v == name)
                {
                    *all &= matches!(n.args.get(d + 1), Some(Expr::Variable(v)) if v == sym);
                    for a in &n.args[1..] {
                        visit(a, name, d, sym, all);
                    }
                    return;
                }
                n.for_each_child(&mut |c| visit(c, name, d, sym, all));
            }
            _ => {}
        }
    }
    visit(body, name, d, sym, &mut all);
    all
}

/// The box of the array the producer `body` makes, where its form gives it.
fn produced_extent(body: &Expr) -> Option<Vec<Span>> {
    let Expr::Operator(node) = body else {
        return None;
    };
    let sizes: Vec<i64> = match node.op.as_str() {
        "faq" => faq_ranges(node, node.output_idx.as_ref()?)?
            .iter()
            .map(|(lo, hi)| hi - lo + 1)
            .collect(),
        "makearray" => crate::types::makearray_extent(node.regions.as_deref()?).ok()?,
        _ => return None,
    };
    Some(sizes.into_iter().map(|n| (1, n)).collect())
}

/// The multi-index of element `at` (0-based, column-major) of a box.
fn unflatten(mut at: usize, extent: &[Span]) -> Vec<i64> {
    extent
        .iter()
        .map(|&(lo, hi)| {
            let n = (hi - lo + 1).max(1) as usize;
            let x = lo + (at % n) as i64;
            at /= n;
            x
        })
        .collect()
}

pub(super) fn element_reads(prog: &RhsProgram) -> ElementReads {
    let inner = &*prog.inner;
    let model = &*inner.model;
    let flat = inner.flat();
    let sizes = index_set_sizes(flat);
    let mut arrays: HashMap<String, Array> = var_infos(prog, &Decomposition::default())
        .into_iter()
        .map(|(n, v)| {
            let source = if model.var_shapes.contains_key(&n) {
                Source::State
            } else {
                Source::Observed
            };
            (
                n,
                Array {
                    source,
                    extent: v.extent,
                },
            )
        })
        .collect();
    let mut parameter = |name: &str, shape: Vec<i64>| {
        if !shape.is_empty() {
            arrays.entry(name.to_string()).or_insert(Array {
                source: Source::Parameter,
                extent: shape.into_iter().map(|n| (1, n)).collect(),
            });
        }
    };
    for s in inner.slots.iter() {
        parameter(&s.name, s.shape.iter().map(|&n| n as i64).collect());
    }
    for (name, v) in &flat.parameters {
        let shape: Option<Vec<i64>> = v
            .shape
            .iter()
            .flatten()
            .map(|s| sizes.get(s).copied())
            .collect();
        parameter(name, shape.unwrap_or_default());
    }
    let mut tables = HashMap::new();
    let mut rules = HashMap::new();
    for rule in &model.observed_rules {
        let (var, body) = match rule {
            AlgebraicRule::Scalar { var, body, .. }
            | AlgebraicRule::ArrayLoop { var, body, .. }
            | AlgebraicRule::Recurrence { var, body, .. } => (var, body),
        };
        rules.insert(var.as_str(), rule);
        // An observed that declares no shape has its definition's.
        if let Some(array) = arrays.get_mut(var)
            && array.extent.is_empty()
            && let Some(extent) = produced_extent(body)
        {
            array.extent = extent;
        }
        if let (AlgebraicRule::Scalar { .. }, Expr::Operator(n)) = (rule, &**body)
            && n.op == "const"
            && let Some(a) = n.value.as_ref().and_then(crate::ConstValue::array)
        {
            tables.insert(var.clone(), a);
        }
    }
    let mut report = Report {
        ops: &model.operators,
        arrays,
        tables,
        evaluations: 0,
    };
    let mut obs = Observeds {
        rules,
        done: HashMap::new(),
        open: HashSet::new(),
    };
    let root = Frame::root();
    let mut lists: Vec<(String, ReadList)> = Vec::new();
    for rule in &model.rhs_rules {
        let Some(output) = rule.state(&model.var_shapes).map(str::to_string) else {
            continue;
        };
        if !inner.writes.contains(&output) {
            continue;
        }
        let extent = report.arrays[&output].extent.clone();
        let mut w = report.walk(None);
        let mut env = Env {
            symbols: HashMap::new(),
            dom: extent.iter().map(|&s| vec![s]).collect(),
            exact: true,
        };
        match rule {
            RhsRule::Scalar { slot, body } | RhsRule::IndexedScalar { slot, body } => {
                let at = unflatten(slot - model.var_shapes[&output].flat_offset, &extent);
                env.dom = at.iter().map(|&g| vec![(g, g)]).collect();
                w.expr(body, &root, &env);
            }
            RhsRule::ArrayLoop {
                output_idx_names,
                output_ranges,
                lhs_idx_exprs,
                body,
                contract_names,
                contract_dims,
                filter,
                overlap,
                ..
            } => {
                let empty = output_ranges.iter().any(|(lo, hi)| lo > hi);
                for (n, &r) in output_idx_names.iter().zip(output_ranges) {
                    let v = w.choice(vec![r]);
                    env.symbols.insert(n.clone(), v);
                }
                for (axis, e) in lhs_idx_exprs.iter().enumerate() {
                    let v = w.subscript(e, &root, &env);
                    let AxisRead::Fixed(cells) = &v.at else {
                        continue;
                    };
                    env.dom[axis] = meet(&env.dom[axis], cells);
                    let (Expr::Variable(sym), [only]) = (e, &cells[..]) else {
                        continue;
                    };
                    env.symbols.insert(
                        sym.clone(),
                        Values {
                            at: AxisRead::Runs {
                                axis,
                                runs: tidy(vec![ReadRun {
                                    lo: only.0,
                                    hi: only.1,
                                    at: ReadAt::Offset(0),
                                }]),
                            },
                            choices: BTreeSet::new(),
                        },
                    );
                }
                // A symbol that is no bare subscript of the left-hand side
                // stands for all its values.
                env.exact = output_idx_names.iter().all(|n| {
                    lhs_idx_exprs
                        .iter()
                        .any(|e| matches!(e, Expr::Variable(v) if v == n))
                });
                for (n, d) in contract_names.iter().zip(contract_dims) {
                    let v = match d {
                        ContractDim::Static(lo, hi) => w.choice(union(vec![(*lo, *hi)])),
                        ContractDim::Ragged { offsets, of } => {
                            w.ragged(offsets, of, &env);
                            Values::every()
                        }
                        ContractDim::Derived { .. } => Values::every(),
                    };
                    env.symbols.insert(n.clone(), v);
                }
                if !overlap.is_empty() {
                    w.join(overlap, &env);
                    env.exact = false;
                }
                if !empty {
                    if let Some(f) = filter {
                        w.expr(f, &root, &env);
                        env.exact = false;
                    }
                    w.expr(body, &root, &env);
                }
            }
        }
        let (raw, n) = (std::mem::take(&mut w.reads), w.evaluations);
        report.evaluations += n;
        let reads = report.resolve(raw, &mut obs);
        let k = match lists.iter().position(|(o, _)| *o == output) {
            Some(k) => k,
            None => {
                lists.push((output, ReadList::default()));
                lists.len() - 1
            }
        };
        for r in reads {
            lists[k].1.add(r);
        }
    }
    let mut out = ElementReads {
        reads: Vec::new(),
        output_sets: HashMap::new(),
        output_extent: HashMap::new(),
        extent: HashMap::new(),
        evaluations: report.evaluations,
    };
    for (output, list) in lists {
        let block = inner.layout.block(&output);
        let extent = report.arrays[&output].extent.clone();
        out.output_sets.insert(
            output.clone(),
            block.map(|b| b.sets.clone()).unwrap_or_default(),
        );
        out.output_extent.insert(output.clone(), extent);
        for r in list.into_reads() {
            let array = &report.arrays[&r.variable];
            out.extent
                .entry(r.variable.clone())
                .or_insert_with(|| array.extent.clone());
            out.reads.push(ElementRead {
                output: output.clone(),
                cells: r.dom,
                variable: r.variable,
                kind: match array.source {
                    Source::Parameter => ReadKind::Parameter,
                    _ => ReadKind::State,
                },
                indexes: run_indexes(&r.axes),
                axes: r.axes,
                exact: r.exact,
            });
        }
    }
    out
}

#[cfg(test)]
mod element_reads_cost {
    use super::*;

    fn read(cells: Vec<Span>, a: AxisRead) -> ElementRead {
        let axes = vec![a];
        ElementRead {
            output: "v".into(),
            cells: vec![cells],
            variable: "u".into(),
            kind: ReadKind::State,
            exact: true,
            indexes: run_indexes(&axes),
            axes,
        }
    }

    fn report(n: i64, r: ElementRead) -> ElementReads {
        ElementReads {
            reads: vec![r],
            output_sets: HashMap::from([("v".into(), vec!["x".into()])]),
            output_extent: HashMap::from([("v".into(), vec![(1, n)])]),
            extent: HashMap::from([("u".into(), vec![(1, n)])]),
            evaluations: 0,
        }
    }

    /// A permutation without a pattern, one run per index.
    fn permutation(n: i64) -> Vec<ReadRun> {
        (1..=n)
            .map(|x| ReadRun {
                lo: x,
                hi: x,
                at: ReadAt::Element(1 + (x * 37) % n),
            })
            .collect()
    }

    /// The work of each operation on an axis of `n`, by kind.
    fn costs(n: i64) -> Vec<(&'static str, usize, [usize; 6])> {
        let sets = ["x".to_string()];
        let cells: Vec<i32> = (1..=n as i32).collect();
        let odd: Vec<Span> = (1..=n).step_by(2).map(|x| (x, x)).collect();
        let mut out = Vec::new();

        work::take();
        assert_eq!(through(&permutation(n), &permutation(n)).len(), n as usize);
        out.push(("composition", work::LOOKUP, work::take()));

        let runs = AxisRead::Runs {
            axis: 0,
            runs: permutation(n),
        };
        let r = report(n, read(vec![(1, n)], runs.clone()));
        let all = r.at_cells(&sets, &cells)["u"].at.clone().unwrap();
        assert_eq!(all, (0..n as usize).collect::<Vec<_>>());
        out.push(("one request of every cell", work::LOOKUP, work::take()));

        // One request per cell of one report, as a runtime makes them for its
        // groups. The read covers the odd cells only.
        let r = report(n, read(odd.clone(), runs));
        out.push(("the report's index", work::BUILD, work::take()));
        for &x in &cells {
            let got = r.at_cells(&sets, &[x]);
            if x % 2 == 1 {
                assert_eq!(got["u"].at, Some(vec![(x * 37 % n as i32) as usize]));
            } else {
                assert!(got.is_empty());
            }
        }
        let c = work::take();
        assert_eq!(c[work::BUILD], 0, "a request builds no index");
        out.push(("a request per cell", work::LOOKUP, c));
        out.push(("a request per cell, its domain", work::DOMAIN, c));

        // Leave the gather axis unpinned. Each request scans n runs even
        // though the alternating gather names only two elements.
        let alternating = AxisRead::Runs {
            axis: 0,
            runs: (1..=n)
                .map(|x| ReadRun {
                    lo: x,
                    hi: x,
                    at: ReadAt::Element(1 + x % 2),
                })
                .collect(),
        };
        let r = report(n, read(vec![(1, n)], alternating));
        work::take();
        assert_eq!(r.at_cells(&[], &[])["u"].at, Some(vec![0, 1]));
        out.push(("an unpinned gather", work::LOOKUP, work::take()));

        // The same half of `u` at every cell but the first is listed once.
        let half = AxisRead::Fixed(vec![(1, n / 2)]);
        let got = report(n, read(vec![(2, n)], half)).at_cells(&sets, &cells);
        assert_eq!(got["u"].at, Some((0..n as usize / 2).collect()));
        out.push(("a partial sum", work::OFFSETS, work::take()));

        assert_eq!(meet(&odd, &odd), odd);
        out.push(("two fragmented domains", work::MEET, work::take()));

        assert_eq!(runs_at(&permutation(n), &odd).len(), odd.len());
        out.push(("runs at a fragmented domain", work::DOMAIN, work::take()));

        // Pairs and lone indices of one offset: no lone index touches a pair.
        let mixed: Vec<ReadRun> = (0..n / 8)
            .flat_map(|k| [(8 * k + 1, 8 * k + 2), (8 * k + 5, 8 * k + 5)])
            .map(|(lo, hi)| ReadRun {
                lo,
                hi,
                at: ReadAt::Offset(3),
            })
            .collect();
        assert_eq!(tidy(mixed.clone()).len(), mixed.len());
        out.push(("lone indices beside runs", work::TIDY, work::take()));
        out
    }

    #[test]
    fn work_grows_with_the_axis_and_not_with_its_square() {
        for ((name, kind, small), (_, _, large)) in costs(256).into_iter().zip(costs(1024)) {
            // Four times the axis: 4x, and up to 6x with a tree's depth. The
            // square would be 16x. No work at all means that the operation no
            // longer goes through what is counted.
            assert!(
                small[kind] > 0 && large[kind] <= 6 * small[kind],
                "{name}: {} -> {}",
                small[kind],
                large[kind]
            );
        }
    }

    /// The operations on runs and ranges against their definition, index by
    /// index, on small lists that overlap, touch and leave gaps.
    #[test]
    fn runs_and_ranges_against_their_definition() {
        let mut state = 7u64;
        let mut next = |n: i64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as i64 % n
        };
        let pairs = |runs: &[ReadRun]| -> BTreeSet<(i64, i64)> {
            runs.iter()
                .flat_map(|r| {
                    (r.lo..=r.hi).map(|x| match r.at {
                        ReadAt::Offset(k) => (x, x + k),
                        ReadAt::Element(g) => (x, g),
                    })
                })
                .collect()
        };
        for _ in 0..2000 {
            let mut spans = |m: i64| {
                union(
                    (0..next(m))
                        .map(|_| {
                            let lo = 1 + next(20);
                            (lo, lo + next(4))
                        })
                        .collect(),
                )
            };
            let (a, b) = (spans(8), spans(8));
            let both: Vec<i64> = points(&a).filter(|x| points(&b).any(|y| y == *x)).collect();
            assert_eq!(points(&meet(&a, &b)).collect::<Vec<_>>(), both);
            for x in 0..26 {
                assert_eq!(holds(&a, x), points(&a).any(|y| y == x));
            }
            let mut runs = |m: i64| -> Vec<ReadRun> {
                (0..next(m))
                    .map(|_| {
                        let lo = 1 + next(20);
                        let hi = lo + next(3);
                        let at = if next(2) == 0 {
                            ReadAt::Offset(next(3) - 1)
                        } else {
                            ReadAt::Element(1 + next(20))
                        };
                        ReadRun { lo, hi, at }
                    })
                    .collect()
            };
            let (o, i) = (runs(12), runs(12));
            let t = tidy(o.clone());
            assert_eq!(pairs(&t), pairs(&o));
            let at: BTreeSet<_> = pairs(&o)
                .into_iter()
                .filter(|(x, _)| holds(&a, *x))
                .collect();
            assert_eq!(pairs(&runs_at(&o, &a)), at);
            let i = tidy(i);
            let composed: BTreeSet<_> = pairs(&o)
                .into_iter()
                .flat_map(|(x, m)| {
                    pairs(&i)
                        .into_iter()
                        .filter(move |(y, _)| *y == m)
                        .map(move |(_, g)| (x, g))
                })
                .collect();
            assert_eq!(pairs(&through(&t, &i)), composed);
        }
    }
}
