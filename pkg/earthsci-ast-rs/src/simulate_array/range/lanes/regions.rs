//! A `makearray` read whose region depends on the lane's cell (a region that
//! covers only part of a lane set, esm-spec §4.3.2): the value of the last
//! region that holds the cell, and 0 where none does.
//!
//! Which region that is, is worked out here for every cell and kept in a
//! table, so a lane looks its region up and its work does not grow with the
//! number of regions, however they overlap. The Julia binding reads a
//! `makearray` the same way (`_lane_membership_read`).
//!
//! * **The table** ([`region_owners`]). Along each axis the region bounds cut
//!   the subscript's range into intervals. The table has an entry per box of
//!   intervals, and each axis a table from the subscript to its interval, so
//!   the tables hold no more entries than the domain has cells, and far fewer
//!   when a few regions cut a large domain.
//! * **The branches** ([`Form`]). Regions whose values are one expression up to
//!   its literals share one branch, which reads its literals from a table by
//!   region. The table numbers the regions so that those of a branch are
//!   consecutive, and a lane finds its branch among the `F` different ones by
//!   `log2(F)` comparisons of that number.
//! * **Many branches.** The tape evaluates both arms of a select for every
//!   lane, so a tree of `F` branches costs a lane all `F`. When a call has far
//!   more branches than lanes ([`BRANCHES_PER_LANE`]), each side of the tree
//!   therefore runs only when some lane of the call takes it (a scalar
//!   condition, which the tape jumps on), and a branch reads its arrays where
//!   it stands rather than in the gather program, which reads every hoisted
//!   input for every lane. With more lanes than that the branches would run
//!   anyway, and the conditions would cost more than they save.
//!
//! With at most [`BRANCHES_PER_LANE`] times as many branches as lanes, then, a
//! lane's work does grow with the branches: `N` regions that read `N` different
//! arrays cost each of `N` lanes all `N` reads.
//!
//! The whole domain evaluates each region's value at every cell of the region,
//! so a read there that leaves its array raises even where a later region gives
//! the cell its value. A lane checks for that apart from its value:
//!
//! * A read that depends on the cell alone, under no condition, is a read of the
//!   gather program ([`Rewriter::read_ahead`]).
//! * Any other stays in the lane program. The regions that hold one, not proven
//!   in range, and lose a cell to a later region ([`Rewriter::lost_faults`]) are
//!   split into layers whose regions do not overlap ([`disjoint_layers`]), and a
//!   lane looks up and evaluates one value a layer, which it does not use. That
//!   work grows with how deep such regions overlap, as the whole domain's does,
//!   and not with their number.
//!
//! A few regions are tested for membership one by one instead
//! ([`Rewriter::region_chain`]): the comparisons run many lanes at a time and a
//! table read does not, so a chain of them costs less than a lookup.

use super::*;
use crate::types::{ConstValue, RangeSpec};

/// The most regions a lane tests one by one, when a call has `capacity` lanes.
/// Measured, 16 tests cost what a lookup does with 4 lanes; with 64 or more the
/// tests of several lanes run at once, and 32 to 50 do.
fn tested_regions(capacity: i64) -> usize {
    if capacity < 64 { 16 } else { 32 }
}

/// The most hoisted reads a chain of more than two regions may take: about as
/// many as a lookup, where regions of one expression share theirs.
const TESTED_READS: usize = 4;

/// The branches of a lookup per lane of a call past which a branch runs only
/// when a lane takes it.
const BRANCHES_PER_LANE: usize = 4;

/// The most literals taken out of a region's value. The walk visits a value as
/// a tree, and one that shares its parts can be far larger as a tree than as
/// written; past this it is a branch of its own.
const LITERALS_MAX: usize = 1024;

/// The most region boxes a nested region scope is narrowed by.
const NESTED_BOXES_MAX: usize = 4096;

/// The most cells a subscript is evaluated at to prove a read in range.
const SUBSCRIPT_CELLS_MAX: usize = 1 << 16;

/// The most cells the subscripts of a makearray's values are evaluated at, all
/// together: regions that overlap share no evaluation, so without a limit
/// they would take the sum of the regions' sizes. A read past it is not proven.
/// The values that are rewritten again to check them have as many of their own.
pub(super) const REGION_CELLS_MAX: usize = 16 * SUBSCRIPT_CELLS_MAX;

/// One region at whose cells a scope is evaluated.
#[derive(Clone, Default, Debug)]
pub(super) struct RegionBox {
    /// The cells it holds along a lane set (the whole set along any other).
    cells: Vec<(String, (i64, i64))>,
    /// What tests a lane's cell for the region.
    member: Vec<Expr>,
    /// The integer each literal name of its branch stands for.
    literals: HashMap<String, i64>,
    /// Some lane at one of its cells may not evaluate the value in the lane
    /// program (a later region overwrites it there), where the whole domain
    /// does.
    covered: bool,
}

/// How a read by the lane's cell may be evaluated ahead of the lane program,
/// in the gather program, which has no condition: it reads every hoisted
/// input at every lane's cell.
pub(super) enum Ahead {
    /// As it is: in range at every cell, or evaluated at every cell the lane
    /// takes, where the whole domain raises too.
    AsIs,
    /// With each marked subscript held inside its axis (its extent): it stays
    /// in range at every cell that can take the value, and only there.
    Clamped(Vec<Option<i64>>),
    /// Not at all: not proven in range at every cell that can take it, or
    /// under a condition of the document. It runs where it stands, and raises
    /// only where it is taken.
    Never,
}

/// A region with its bounds known.
type Bounded<'a> = (Vec<[i64; 2]>, &'a Expr);

/// The regions of a `makearray` that hold a cell, with their bounds; an empty
/// one is dropped, its value never read.
fn known_regions<'a>(
    regions: &[Vec<[RegionBound; 2]>],
    values: &'a [Expr],
    rank: usize,
) -> Result<Vec<Bounded<'a>>, String> {
    let mut out = Vec::with_capacity(regions.len());
    for (region, value) in regions.iter().zip(values) {
        if region.len() != rank {
            return Err("reads a makearray at the wrong rank".into());
        }
        let mut bounds = Vec::with_capacity(region.len());
        for b in region {
            let Some(lh) = crate::types::region_bounds(b) else {
                return Err("holds a makearray with a symbolic region bound".into());
            };
            bounds.push(lh);
        }
        if !crate::types::region_is_empty(bounds.iter().copied()) {
            out.push((bounds, value));
        }
    }
    Ok(out)
}

/// The tests that `subs` is a cell of the region `bounds`.
fn member_tests(subs: &[Expr], bounds: &[[i64; 2]]) -> Vec<Expr> {
    let mut tests = Vec::new();
    for (s, &[lo, hi]) in subs.iter().zip(bounds) {
        if lo == hi {
            tests.push(op_node("==", vec![s.clone(), Expr::Integer(lo)]));
        } else {
            tests.push(op_node(">=", vec![s.clone(), Expr::Integer(lo)]));
            tests.push(op_node("<=", vec![s.clone(), Expr::Integer(hi)]));
        }
    }
    tests
}

fn all_of(mut tests: Vec<Expr>) -> Expr {
    if tests.len() == 1 {
        tests.pop().expect("one")
    } else {
        op_node("and", tests)
    }
}

/// `value` once each of `checks` is evaluated, for the reads in it that raise.
/// Whatever a check gives, NaN included, it passes.
fn checked_value(checks: Vec<Expr>, value: Expr) -> Expr {
    if checks.is_empty() {
        return value;
    }
    let one = || Expr::Integer(1);
    let passed = (checks.into_iter())
        .map(|c| op_node("ifelse", vec![c, one(), one()]))
        .collect();
    op_node("ifelse", vec![all_of(passed), value, Expr::Integer(0)])
}

/// Whether two regions hold a cell in common.
fn overlap(a: &[[i64; 2]], b: &[[i64; 2]]) -> bool {
    (a.iter().zip(b)).all(|(a, b)| a[0] <= b[1] && b[0] <= a[1])
}

/// The regions `which` split into layers, no two of a layer with a cell in
/// common.
///
/// Each owner box keeps its first free layer and the highest layer it
/// needs. Only occupied layers above the first gap need individual entries.
/// In start order on a line this uses exactly the maximum overlap.
fn disjoint_layers(
    regions: &[Bounded],
    which: &[usize],
    cuts: &[Vec<i64>],
) -> (Vec<Vec<usize>>, Vec<usize>) {
    let mut order = which.to_vec();
    order.sort_by_key(|&r| regions[r].0.first().map(|b| b[0]));
    let mut layers: Vec<Vec<usize>> = Vec::new();
    let mut depth = vec![0; cuts.iter().map(Vec::len).product()];
    let mut free = depth.clone();
    let mut occupied = HashSet::new();
    let mut boxes = Vec::new();
    for r in order {
        boxes.clear();
        boxes.push(0);
        for (cut, &[lo, hi]) in cuts.iter().zip(&regions[r].0) {
            let start = interval(cut, lo.max(cut[0]));
            let end = cut.partition_point(|&x| x <= hi);
            boxes = boxes
                .iter()
                .flat_map(|&i| (start..end).map(move |j| i * cut.len() + j))
                .collect();
        }
        let mut layer = boxes.iter().map(|&i| free[i]).max().unwrap_or(0);
        while boxes.iter().any(|&i| {
            count_steps(1);
            occupied.contains(&(i, layer))
        }) {
            layer += 1;
        }
        if layer == layers.len() {
            layers.push(Vec::new());
        }
        layers[layer].push(r);
        for &i in &boxes {
            depth[i] = depth[i].max(layer + 1);
            if free[i] == layer {
                free[i] += 1;
                while occupied.remove(&(i, free[i])) {
                    free[i] += 1;
                }
            } else {
                occupied.insert((i, layer));
            }
        }
    }
    (layers, depth)
}

/// The names the subscripts mention: a binder of one of them in a region value
/// would capture the subscript once it is substituted in.
fn subscript_names(subs: &[Expr]) -> HashSet<String> {
    subs.iter()
        .flat_map(|e| free_names(e, Binders::BODY))
        .collect()
}

/// What the value of a region is read against.
struct ValueRead<'a> {
    subs: &'a [Expr],
    sub_names: &'a HashSet<String>,
    lane_of: &'a [Option<String>],
    axes: &'a HashMap<String, Vec<Option<String>>>,
    sizes: &'a HashMap<String, i64>,
}

impl ValueRead<'_> {
    /// The value of the region `bounds` at the subscripts. A region value is a
    /// scalar expression (the same at every element) or an array `faq` whose
    /// output indices span either every dimension of its region or only its
    /// non-singleton ones, each over a unit stride range exactly as long as
    /// its region dimension; it is read at `sub − lo + start` on each
    /// dimension it spans. A `faq` value whose fields fail
    /// [`lane_faq_fields_ok`], one whose contraction runs over a set of an
    /// output index, and one whose contraction (or any nested binder) would
    /// capture a subscript are refused too. Anything else is an error, which
    /// the caller refuses.
    ///
    /// Inside a region one cell thick along a lane set (`lo == hi`), the
    /// lane's coordinate there is `lo`, so a read of a state or array observed
    /// at the literal `lo` on that axis is the read at the lane's own
    /// subscript, and is written so (the lane rewrite reads a state only at its
    /// lane's cell).
    fn value(&self, &(ref bounds, value): &Bounded) -> Result<Expr, String> {
        let int = |k: i64| Expr::Integer(k);
        let (subs, sub_names) = (self.subs, self.sub_names);
        let range_bounds = |r: &RangeSpec| match r {
            RangeSpec::Interval([lo, hi]) => Some((*lo, *hi)),
            RangeSpec::IndexSetRef { from, of: None } => self.sizes.get(from).map(|&n| (1, n)),
            _ => None,
        };
        let read = match value {
            Expr::Operator(f)
                if f.op == "faq" && f.output_idx.as_ref().is_some_and(|o| !o.is_empty()) =>
            {
                if !lane_faq_fields_ok(f) {
                    return Err(format!(
                        "holds a faq region value that {LANE_FAQ_FIELDS_REFUSAL}"
                    ));
                }
                if faq_reverse_window_axis(f).is_some() {
                    return Err("scalarizes a reverse-window filter".into());
                }
                let outs = f.output_idx.as_deref().unwrap_or_default();
                let dims: Vec<usize> = if outs.len() == bounds.len() {
                    (0..bounds.len()).collect()
                } else {
                    (0..bounds.len())
                        .filter(|&d| bounds[d][0] != bounds[d][1])
                        .collect()
                };
                if dims.len() != outs.len() {
                    return Err("holds a faq region value that does not fit its region".into());
                }
                // The value's element at the read: its body with each output
                // index renamed to the subscript, shifted onto the value's
                // own range (`sub - lo + start`). Each output range must be
                // exactly as long as its region dimension, so the shifted
                // subscript stays inside it.
                let ranges = f.ranges.clone().unwrap_or_default();
                let mut renames: HashMap<String, Expr> = HashMap::new();
                for (o, &d) in outs.iter().zip(&dims) {
                    let [lo, hi] = bounds[d];
                    let Some((start, end)) = ranges.get(o).and_then(range_bounds) else {
                        return Err(format!(
                            "holds a faq region value whose axis `{o}` does not run over a unit \
                             stride range"
                        ));
                    };
                    if end - start != hi - lo {
                        return Err(format!(
                            "holds a faq region value whose axis `{o}` does not run over its \
                             region {lo}..{hi}"
                        ));
                    }
                    let shift = start - lo;
                    renames.insert(
                        o.clone(),
                        if shift == 0 {
                            subs[d].clone()
                        } else {
                            op_node("+", vec![subs[d].clone(), int(shift)])
                        },
                    );
                }
                let contracted: HashMap<String, RangeSpec> = ranges
                    .iter()
                    .filter(|(k, _)| !outs.contains(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if contracted.keys().any(|k| sub_names.contains(k)) {
                    return Err("holds a faq region value whose contraction rebinds a \
                                subscript"
                        .into());
                }
                for r in contracted.values() {
                    let parents = match r {
                        RangeSpec::IndexSetRef { of: Some(of), .. }
                        | RangeSpec::RaggedDyn { of, .. } => of.as_slice(),
                        _ => &[],
                    };
                    if parents.iter().any(|p| outs.contains(p)) {
                        return Err("holds a faq region value whose contraction runs over a \
                                    set of one of its output indices"
                            .into());
                    }
                }
                let Some(body) = f.expr.as_deref() else {
                    return Err("holds a faq region value with no body".into());
                };
                let body = rename_free(body, &renames, sub_names)?;
                if contracted.is_empty() && f.filter.is_none() {
                    body
                } else {
                    let mut g = (**f).clone();
                    g.output_idx = None;
                    g.ranges = Some(contracted);
                    g.expr = Some(Box::new(body));
                    if let Some(fl) = f.filter.as_deref() {
                        g.filter = Some(Box::new(rename_free(fl, &renames, sub_names)?));
                    }
                    Expr::operator(g)
                }
            }
            Expr::Operator(f) if f.op == "faq" || f.op == "makearray" => {
                return Err("holds an array region value a lane cannot read".into());
            }
            _ => value.clone(),
        };
        // The lane sets this region is one cell thick along: (set, lo, sub).
        // Retargeted after the rename, so a subscript it writes in is not
        // renamed again.
        let thin: Vec<(&str, i64, &Expr)> = (0..subs.len())
            .filter_map(|d| {
                let set = self.lane_of[d].as_deref()?;
                (bounds[d][0] == bounds[d][1]).then_some((set, bounds[d][0], &subs[d]))
            })
            .collect();
        retarget_thin(&read, &thin, self.axes, &HashSet::new())
    }
}

/// One axis of a region lookup: the expression its table is read at (already
/// rewritten; `None` for one fixed coordinate), and the coordinates the table
/// covers, the first at position 1.
struct Axis {
    at: Option<Expr>,
    coords: (i64, i64),
}

impl Axis {
    fn len(&self) -> usize {
        (self.coords.1 - self.coords.0 + 1) as usize
    }
}

/// The region that gives each box of cells its value.
struct Owners {
    /// The first coordinate of each interval of each axis.
    cuts: Vec<Vec<i64>>,
    /// The 1-based position of the last region that holds each box, 0 for
    /// none; row-major over the intervals.
    owner: Vec<u32>,
    /// Whether a later region holds one of a region's boxes too.
    covered: Vec<bool>,
}

impl Owners {
    /// Whether the region at each position (from 1; 0 for none) owns a box.
    fn taken(&self) -> Vec<bool> {
        let mut taken = vec![false; self.covered.len() + 1];
        for &r in &self.owner {
            taken[r as usize] = true;
        }
        taken
    }
}

/// The regions of a makearray read, each with its value at the subscripts and
/// the cells it holds.
struct Regions<'a> {
    bounds: Vec<Bounded<'a>>,
    reads: Vec<Expr>,
    boxes: Vec<RegionBox>,
}

impl Regions<'_> {
    /// The regions `which`, evaluated at every cell they hold.
    fn layer(&self, which: &[usize]) -> Self {
        Regions {
            bounds: which.iter().map(|&r| self.bounds[r].clone()).collect(),
            reads: which.iter().map(|&r| self.reads[r].clone()).collect(),
            boxes: (which.iter())
                .map(|&r| RegionBox {
                    covered: true,
                    ..self.boxes[r].clone()
                })
                .collect(),
        }
    }
}

/// The owners of the boxes that `regions` cut the cells `coords` into.
///
/// Each axis of `K` intervals has a binary tree over them: node `i` holds the
/// nodes `2i` and `2i + 1`, and interval `k` (from 0) is node `K + k`. A region
/// is written, in order, to the boxes of nodes that make it up, at most
/// `2 log2(K)` nodes an axis (one where `K` is 1) and no more than it has
/// intervals. The latest
/// region of a node is then handed down to the nodes it holds, one axis at a
/// time. So, however `R` regions overlap, a table of `N` entries over `D` axes
/// takes at most `R (2 log2(K))^D` writes and `2^(D + 1) N` visits, and
/// [`covered`](Owners::covered) one more look at each entry. `N` is at most the
/// number of cells the lookup stands for.
fn region_owners(regions: &[Bounded], coords: &[(i64, i64)]) -> Owners {
    let cuts: Vec<Vec<i64>> = coords
        .iter()
        .enumerate()
        .map(|(d, &(first, last))| {
            let mut at = vec![first];
            for (b, _) in regions {
                for x in [b[d][0], b[d][1] + 1] {
                    if first <= x && x <= last {
                        at.push(x);
                    }
                }
            }
            at.sort_unstable();
            at.dedup();
            at
        })
        .collect();
    // The intervals of axis `d` a region holds.
    let held = |b: &[[i64; 2]], d: usize| {
        let (lo, hi) = (b[d][0].max(coords[d].0), b[d][1].min(coords[d].1));
        if lo > hi {
            return 0..0;
        }
        interval(&cuts[d], lo)..interval(&cuts[d], hi) + 1
    };
    let mut owner = vec![0u32; cuts.iter().map(|c| 2 * c.len() - 1).product()];
    let mut boxes: Vec<usize> = Vec::new();
    for (r, (b, _)) in regions.iter().enumerate() {
        // The boxes of nodes that make the region up, one axis at a time.
        boxes.clear();
        boxes.push(0);
        for (d, cut) in cuts.iter().enumerate() {
            let nodes = tree_nodes(held(b, d), cut.len());
            boxes = boxes
                .iter()
                .flat_map(|&i| nodes.iter().map(move |k| i * (2 * cut.len() - 1) + k - 1))
                .collect();
        }
        count_steps(boxes.len());
        for &i in &boxes {
            owner[i] = r as u32 + 1;
        }
    }
    // Along axis `d`, the ones before it hold their intervals alone, and
    // `inner` entries a node lie along the ones after it.
    let mut outer = 1;
    for (d, cut) in cuts.iter().enumerate() {
        let k = cut.len();
        let inner: usize = cuts[d + 1..].iter().map(|c| 2 * c.len() - 1).product();
        count_steps(owner.len());
        let mut intervals = Vec::with_capacity(outer * k * inner);
        for tree in owner.chunks_exact_mut((2 * k - 1) * inner) {
            for node in 2..2 * k {
                let (above, below) = tree.split_at_mut((node - 1) * inner);
                let above = &above[(node / 2 - 1) * inner..][..inner];
                for (x, &up) in below[..inner].iter_mut().zip(above) {
                    *x = (*x).max(up);
                }
            }
            intervals.extend_from_slice(&tree[(k - 1) * inner..]);
        }
        owner = intervals;
        outer *= k;
    }
    // A region owned all its boxes when it was written, and has lost one if it
    // now owns fewer.
    count_steps(owner.len());
    let mut owned = vec![0usize; regions.len() + 1];
    for &r in &owner {
        owned[r as usize] += 1;
    }
    let covered = (regions.iter().zip(&owned[1..]))
        .map(|((b, _), &owned)| owned < (0..cuts.len()).map(|d| held(b, d).len()).product())
        .collect();
    Owners {
        cuts,
        owner,
        covered,
    }
}

/// The fewest nodes (from 1) of the tree over `k` intervals that make up the
/// intervals `held`.
fn tree_nodes(held: std::ops::Range<usize>, k: usize) -> Vec<usize> {
    let (mut a, mut b) = (held.start + k, held.end + k);
    let mut nodes = Vec::new();
    while a < b {
        if a % 2 == 1 {
            nodes.push(a);
            a += 1;
        }
        if b % 2 == 1 {
            b -= 1;
            nodes.push(b);
        }
        (a, b) = (a / 2, b / 2);
    }
    nodes
}

/// The interval of `cut` that holds the coordinate `x`, from 0.
fn interval(cut: &[i64], x: i64) -> usize {
    cut.partition_point(|&c| c <= x) - 1
}

/// `values` (row-major over `shape`) as an array literal.
fn table(shape: &[usize], values: Vec<f64>) -> Expr {
    Expr::operator(ExpressionNode {
        op: "const".to_string(),
        value: Some(ConstValue::from_dense(shape, values)),
        ..Default::default()
    })
}

fn read_at(base: Expr, subs: Vec<Expr>) -> Expr {
    op_node("index", std::iter::once(base).chain(subs).collect())
}

/// The read of `numbers` (over the boxes of intervals `cuts`) at the lane's
/// cell. An axis of one interval is left out, one whose intervals are its
/// coordinates is read at the subscript itself, and a table with one axis left
/// is written out per coordinate, so it is read once.
fn lookup(numbers: &[f64], cuts: &[Vec<i64>], axes: &[Axis]) -> Expr {
    let kept: Vec<usize> = (0..cuts.len()).filter(|&d| cuts[d].len() > 1).collect();
    let at = |d: usize| axes[d].at.clone().expect("a cut axis has a subscript");
    let intervals = |d: usize| {
        let mut k = 0;
        (axes[d].coords.0..=axes[d].coords.1).map(move |x| {
            if cuts[d].get(k + 1) == Some(&x) {
                k += 1;
            }
            k
        })
    };
    if let [d] = kept[..] {
        let values = intervals(d).map(|k| numbers[k]).collect();
        return read_at(table(&[axes[d].len()], values), vec![at(d)]);
    }
    let subs = kept
        .iter()
        .map(|&d| {
            if cuts[d].len() == axes[d].len() {
                return at(d);
            }
            let values = intervals(d).map(|k| (k + 1) as f64).collect();
            read_at(table(&[axes[d].len()], values), vec![at(d)])
        })
        .collect();
    let shape: Vec<usize> = kept.iter().map(|&d| cuts[d].len()).collect();
    read_at(table(&shape, numbers.to_vec()), subs)
}

/// One branch of a region lookup: the regions that take it and their values,
/// which are `shape` with literal `k` of region `regions[i]`, `literals[i][k]`,
/// in place of the name `Literals::name(k)`.
struct Form {
    shape: Expr,
    regions: Vec<usize>,
    literals: Vec<Vec<Expr>>,
}

/// The number a table holds for a literal.
fn literal_value(e: &Expr) -> f64 {
    match e {
        Expr::Integer(i) => *i as f64,
        Expr::Number(x) => *x,
        _ => unreachable!("only a number is taken out"),
    }
}

/// The walk that takes the literals out of a region's value. A table gives the
/// same number, so a literal may go wherever an operand is a computed value: an
/// operand of a scalar operator, a binding of an operator that only computes
/// with it, and a subscript of an array whose element there exists. These stay,
/// and regions that differ in one are different branches: an exponent; a range;
/// anything whose meaning is more than its value (a subscript of a state, a
/// nested array).
struct Literals<'r, 'a> {
    rw: &'r Rewriter<'a>,
    sc: &'r LScope,
    /// The loop symbols the lookup reads: under a binder of one of them its
    /// table could not be read.
    names: &'r HashSet<String>,
    prefix: &'r str,
    out: Vec<Expr>,
}

impl Literals<'_, '_> {
    fn name(prefix: &str, k: usize) -> String {
        format!("{prefix}{k}")
    }

    fn take(&mut self, e: Expr) -> Expr {
        self.out.push(e);
        Expr::Variable(Self::name(self.prefix, self.out.len() - 1))
    }

    fn walk(&mut self, e: &Expr) -> Expr {
        if self.out.len() > LITERALS_MAX {
            return e.clone();
        }
        let n = match e {
            // Exact as the binary64 a table holds.
            Expr::Integer(i) if i.unsigned_abs() < 1 << 53 => return self.take(e.clone()),
            Expr::Number(x) if x.is_finite() => return self.take(e.clone()),
            Expr::Operator(n) => n,
            _ => return e.clone(),
        };
        if n.op == "const" {
            return match n.value.as_ref().and_then(ConstValue::as_f64) {
                Some(x) if x.is_finite() => self.take(Expr::Number(x)),
                _ => e.clone(),
            };
        }
        if n.op == APPLY_OP {
            return self.reference(e, n);
        }
        if n.op == "index" {
            return self.index(e, n);
        }
        if n.op == "faq" {
            // A sum over its own indices.
            if n.output_idx.as_ref().is_some_and(|o| !o.is_empty())
                || !lane_faq_fields_ok(n)
                || n.ranges
                    .as_ref()
                    .is_some_and(|r| r.keys().any(|k| self.names.contains(k)))
            {
                return e.clone();
            }
            let mut out = ExpressionNode::clone(n);
            out.expr = n.expr.as_deref().map(|b| Box::new(self.walk(b)));
            out.filter = n.filter.as_deref().map(|f| Box::new(self.walk(f)));
            return Expr::operator(out);
        }
        if !crate::op_registry::is_scalar_operator(&n.op) {
            return e.clone();
        }
        let mut out = ExpressionNode::clone(n);
        out.args = (n.args.iter().enumerate())
            .map(|(k, a)| match exponent(&n.op, k) {
                true => a.clone(),
                false => self.walk(a),
            })
            .collect();
        Expr::operator(out)
    }

    fn reference(&mut self, e: &Expr, n: &Arc<ExpressionNode>) -> Expr {
        let (Some(bindings), Ok(inst)) = (&n.bindings, self.rw.ops.instance_of_node(n)) else {
            return e.clone();
        };
        let mut names: Vec<&String> = bindings.keys().collect();
        names.sort();
        let mut out = ExpressionNode::clone(n);
        let bound = out.bindings.as_mut().expect("checked");
        for p in names {
            if !inst.instance_params.contains(p) && only_computes_with(&inst.body, p) {
                bound.insert(p.clone(), self.walk(&bindings[p]));
            }
        }
        Expr::operator(out)
    }

    fn index(&mut self, e: &Expr, n: &ExpressionNode) -> Expr {
        let Some(dims) = self.rw.data_extents(&n.args[0], self.sc) else {
            return e.clone();
        };
        if dims.len() != n.args.len() - 1 {
            return e.clone();
        }
        let mut out = ExpressionNode::clone(n);
        for (s, &dim) in out.args[1..].iter_mut().zip(&dims) {
            *s = match s {
                Expr::Integer(i) if (1..=dim).contains(i) => self.take(s.clone()),
                _ => self.offset(s),
            };
        }
        Expr::operator(out)
    }

    /// An integer of a subscript that is a sum: it moves the read, which the
    /// array then resolves at run time as it does at build.
    fn offset(&mut self, s: &Expr) -> Expr {
        let Expr::Operator(n) = s else {
            return s.clone();
        };
        if !matches!(n.op.as_str(), "+" | "-") {
            return s.clone();
        }
        let mut out = ExpressionNode::clone(n);
        for a in &mut out.args {
            *a = match a {
                Expr::Integer(i) if i.unsigned_abs() < 1 << 24 => self.take(a.clone()),
                _ => self.offset(a),
            };
        }
        Expr::operator(out)
    }
}

/// Whether argument `k` of `op` is an exponent, which the evaluators may read
/// as a literal.
fn exponent(op: &str, k: usize) -> bool {
    matches!(op, "^" | "pow") && k == 1
}

/// Whether every use the operator body `e` makes of its parameter `p` is as an
/// operand it computes with: not an exponent, a subscript, an operand of
/// another reference, or anything a scalar operator or a sum does not hold.
fn only_computes_with(e: &Expr, p: &str) -> bool {
    let Expr::Operator(n) = e else {
        return true;
    };
    if n.op == "faq" && n.output_idx.as_ref().is_none_or(Vec::is_empty) {
        return !n.args.iter().any(|a| mentions(a, &mut |x| x == p))
            && [&n.expr, &n.filter]
                .into_iter()
                .flatten()
                .all(|c| only_computes_with(c, p));
    }
    if !crate::op_registry::is_scalar_operator(&n.op) {
        return !mentions(e, &mut |x| x == p);
    }
    n.args.iter().enumerate().all(|(k, a)| {
        if exponent(&n.op, k) {
            !mentions(a, &mut |x| x == p)
        } else {
            only_computes_with(a, p)
        }
    })
}

/// The names a lookup along `axes` at `subs` reads.
fn lookup_names(axes: &[Axis], subs: &[Expr]) -> HashSet<String> {
    let mut names = subscript_names(subs);
    for a in axes.iter().filter_map(|a| a.at.as_ref()) {
        names.extend(free_names(a, Binders::SCOPE));
    }
    names
}

impl Rewriter<'_> {
    /// `index(makearray(regions, values), subs…)` where a region covers part of
    /// a lane set (see the module). Positions are absolute, so a subscript is
    /// the element's coordinate.
    pub(super) fn region_read(
        &mut self,
        regions: &[Vec<[RegionBound; 2]>],
        values: &[Expr],
        subs: &[Expr],
        lane_of: &[Option<String>],
        sc: &LScope,
    ) -> RResult<Expr> {
        let refused_here = |rule: &str, why: String| refused(format!("lane: rule `{rule}` {why}"));
        if sc.within.is_empty() {
            self.region_cells.set(REGION_CELLS_MAX);
        }
        let sub_names = subscript_names(subs);
        let reader = ValueRead {
            subs,
            sub_names: &sub_names,
            lane_of,
            axes: self.axes,
            sizes: self.sizes,
        };
        let regions = known_regions(regions, values, subs.len())
            .map_err(|why| refused_here(&self.rule, why))?;
        let mut reads = Vec::with_capacity(regions.len());
        for r in &regions {
            reads.push(
                reader
                    .value(r)
                    .map_err(|why| refused_here(&self.rule, why))?,
            );
        }
        let mut boxes = Vec::with_capacity(regions.len());
        for (bounds, _) in &regions {
            let mut b = RegionBox::default();
            for ((set, s), &[lo, hi]) in lane_of.iter().zip(subs).zip(bounds) {
                if let Some(set) = set {
                    b.cells.push((set.clone(), (lo, hi)));
                    if self.sizes.get(set).is_some_and(|&n| lo <= 1 && hi >= n) {
                        continue;
                    }
                    b.member.extend(member_tests(
                        &[lane_index(&cell_var(set), self.lane)],
                        &[[lo, hi]],
                    ));
                } else if sc.literal_index(s).is_some_and(|c| c < lo || c > hi) {
                    // No lane is in it.
                    b.cells.clear();
                    b.member = vec![Expr::Integer(0)];
                    break;
                }
            }
            boxes.push(b);
        }
        let regions = Regions {
            bounds: regions,
            reads,
            boxes,
        };
        let n = regions.bounds.len();
        if n <= tested_regions(self.capacity) {
            let (gathers, checks) = (self.gathers.len(), self.checks.len());
            let (ranges, may_raise) = (self.input_ranges.len(), self.may_raise);
            let chain = self.region_chain(&regions, subs, sc);
            let taken = self.gathers.len() - gathers + self.checks.len() - checks;
            if n <= 2 || (chain.is_ok() && taken <= TESTED_READS) {
                return chain;
            }
            self.gathers.truncate(gathers);
            self.checks.truncate(checks);
            self.input_ranges.truncate(ranges);
            self.may_raise = may_raise;
        }
        self.region_lookup(&regions, subs, sc)
    }

    /// The scope `sc` at the cells of the regions `inside`.
    fn in_regions(&self, sc: &LScope, inside: Vec<RegionBox>) -> LScope {
        let mut out = sc.clone();
        out.within = if sc.within.is_empty() {
            Arc::new(inside)
        } else if sc.within.len() * inside.len() <= NESTED_BOXES_MAX {
            let mut both = Vec::with_capacity(sc.within.len() * inside.len());
            for a in sc.within.iter() {
                for b in &inside {
                    let mut x = b.clone();
                    x.cells.extend(a.cells.iter().cloned());
                    x.member.extend(a.member.iter().cloned());
                    x.covered |= a.covered;
                    x.literals
                        .extend(a.literals.iter().map(|(k, v)| (k.clone(), *v)));
                    both.push(x);
                }
            }
            Arc::new(both)
        } else {
            // More cells than take the value, so no check may raise at them.
            let mut inside = inside;
            for b in &mut inside {
                b.covered = false;
            }
            Arc::new(inside)
        };
        out
    }

    /// `ifelse(in_k, value_k, …ifelse(in_1, value_1, 0))`: each region tested.
    fn region_chain(&mut self, regions: &Regions, subs: &[Expr], sc: &LScope) -> RResult<Expr> {
        let mut out = Expr::Number(0.0);
        let mut checks = Vec::new();
        for (r, (bounds, _)) in regions.bounds.iter().enumerate() {
            let cond = self.expr(&all_of(member_tests(subs, bounds)), sc)?;
            // A few reads that raise ahead of the lane program cost less than
            // one that stays in it.
            let b = RegionBox {
                covered: true,
                ..regions.boxes[r].clone()
            };
            let inside = self.in_regions(sc, vec![b]);
            let before = self.may_raise;
            let value = self.expr(&regions.reads[r], &inside)?;
            // So few regions are checked one by one too.
            let later = &regions.bounds[r + 1..];
            if self.may_raise != before && later.iter().any(|(b, _)| overlap(bounds, b)) {
                let check = vec![cond.clone(), value.clone(), Expr::Integer(0)];
                checks.push(op_node("ifelse", check));
            }
            out = op_node("ifelse", vec![cond, value, out]);
        }
        Ok(checked_value(checks, out))
    }

    fn region_lookup(&mut self, regions: &Regions, subs: &[Expr], sc: &LScope) -> RResult<Expr> {
        let axes = self.lookup_axes(&regions.bounds, subs, sc)?;
        let coords: Vec<(i64, i64)> = axes.iter().map(|a| a.coords).collect();
        let owners = region_owners(&regions.bounds, &coords);
        // Each rewrite of the values may evaluate as many cells as the first.
        let cells = self.region_cells.get();
        let (value, suspects) = self.looked_up(regions, &owners, &axes, subs, sc)?;
        self.region_cells.set(cells);
        let lost = self.lost_faults(regions, &owners, suspects, &axes, subs, sc);
        if lost.is_empty() {
            return Ok(value);
        }
        let (layers, depth) = disjoint_layers(&regions.bounds, &lost, &owners.cuts);
        // Gate successively larger groups of checks with scalar jumps. A
        // call reaching layer k runs fewer than 2k checks. Keep their reads
        // inside the jumps instead of gathering them for every cell.
        let mut scope = sc.clone();
        let any = if layers.len() > 1 && depth.iter().any(|&d| d < layers.len()) {
            let numbers: Vec<_> = depth.iter().map(|&d| (d + 1) as f64).collect();
            let at = self.hoist(lookup(&numbers, &owners.cuts, &axes), sc);
            self.any_lane(&at, sc)
        } else {
            None
        };
        scope.in_place |= any.is_some();
        let mut checks = Vec::new();
        for layer in layers {
            let sc = &scope;
            self.region_cells.set(cells);
            let layer = regions.layer(&layer);
            checks.push(if layer.bounds.len() <= 2 {
                self.region_chain(&layer, subs, sc)?
            } else {
                let owners = region_owners(&layer.bounds, &coords);
                self.looked_up(&layer, &owners, &axes, subs, sc)?.0
            });
        }
        if let Some(any) = any {
            // Layer counts 0..=n are numbered 1..=n+1 for AnyLane.
            let end = checks.len() + 2;
            let mut tail = Expr::Integer(1);
            while !checks.is_empty() {
                let start = checks.len().next_power_of_two() / 2;
                let check = checked_value(checks.split_off(start), tail);
                let cond = any.within(start + 2, end, end);
                tail = op_node("ifelse", vec![cond, check, Expr::Integer(1)]);
            }
            checks.push(tail);
        }
        Ok(checked_value(checks, value))
    }

    /// The regions that lose a cell to a later one and whose value holds a read
    /// that may raise and stays in the lane program, which does not evaluate
    /// it at that cell: some of `suspects`, the regions of the branches that
    /// hold one, and of those no cell takes its value from. What these read
    /// that raises ahead of the lane program is added to `checks`.
    fn lost_faults(
        &mut self,
        regions: &Regions,
        owners: &Owners,
        mut suspects: Vec<Vec<usize>>,
        axes: &[Axis],
        subs: &[Expr],
        sc: &LScope,
    ) -> Vec<usize> {
        let n = regions.bounds.len();
        let taken = owners.taken();
        let boxes = regions.layer(&(0..n).collect::<Vec<_>>()).boxes;
        let unread: Vec<usize> = (1..=n)
            .filter(|&r| owners.covered[r - 1] && !taken[r])
            .collect();
        if !unread.is_empty() {
            let names = lookup_names(axes, subs);
            let prefix = self.lookup_prefix();
            for f in self.region_forms(&unread, &regions.reads, &names, &prefix, sc) {
                let before = self.may_raise;
                let (numbers, at) = ((1, f.regions.len() + 1), Expr::Integer(1));
                let all = self.region_branch(&f, numbers, 1, &at, true, &prefix, &boxes, sc);
                if all.is_err() || self.may_raise != before {
                    suspects.push(f.regions.iter().map(|r| r - 1).collect());
                }
            }
        }
        let mut lost = Vec::new();
        for r in suspects.into_iter().flatten() {
            if !owners.covered[r] {
                continue;
            }
            let mut inside = self.in_regions(sc, vec![boxes[r].clone()]);
            inside.in_place = true;
            let (before, checks) = (self.may_raise, self.checks.len());
            // A value no cell takes may be one a lane cannot read.
            if self.expr(&regions.reads[r], &inside).is_ok() && self.may_raise != before {
                lost.push(r);
            }
            if taken[r + 1] {
                // The value the cells take has them already.
                self.checks.truncate(checks);
            }
        }
        lost.sort_unstable();
        lost
    }

    /// The start of the names of the literals of one more lookup.
    fn lookup_prefix(&mut self) -> String {
        self.lookups += 1;
        format!("\0region{}_", self.lookups)
    }

    /// The value of the region that owns the cell, looked up, and the regions
    /// (from 0) of each branch that holds a read that may raise and stays in the
    /// lane program.
    fn looked_up(
        &mut self,
        regions: &Regions,
        owners: &Owners,
        axes: &[Axis],
        subs: &[Expr],
        sc: &LScope,
    ) -> RResult<(Expr, Vec<Vec<usize>>)> {
        let Regions { reads, .. } = regions;
        let mut boxes = regions.boxes.clone();
        for (b, &covered) in boxes.iter_mut().zip(&owners.covered) {
            b.covered |= covered;
        }
        let taken = owners.taken();
        let mut used: Vec<usize> = (0..=reads.len()).filter(|&r| taken[r]).collect();
        if let [r] = used[..] {
            if r == 0 {
                return Ok((Expr::Number(0.0), Vec::new()));
            }
            let inside = self.in_regions(sc, vec![boxes[r - 1].clone()]);
            let before = self.may_raise;
            let value = self.expr(&reads[r - 1], &inside)?;
            let suspects = (self.may_raise != before).then(|| vec![r - 1]);
            return Ok((value, suspects.into_iter().collect()));
        }
        // The value where no region holds the cell comes last, so a literal 0
        // does not split the regions of one form.
        if used[0] == 0 {
            used.rotate_left(1);
        }
        let names = lookup_names(axes, subs);
        let prefix = self.lookup_prefix();
        let forms = self.region_forms(&used, reads, &names, &prefix, sc);
        // The regions numbered from 1, those of one form in a row.
        let mut number = vec![0.0; reads.len() + 1];
        let mut firsts = Vec::with_capacity(forms.len() + 1);
        let mut next = 1;
        for f in &forms {
            firsts.push(next);
            for &r in &f.regions {
                number[r] = next as f64;
                next += 1;
            }
        }
        firsts.push(next);
        let numbers: Vec<f64> = owners.owner.iter().map(|&r| number[r as usize]).collect();
        let raw = lookup(&numbers, &owners.cuts, axes);
        let region = self.hoist(raw.clone(), sc);
        if let Some(k) = self.gathers.position(&raw) {
            self.input_ranges.push((k, (1.0, (next - 1) as f64)));
        }
        let many = forms.len() > BRANCHES_PER_LANE * self.capacity as usize;
        let mut branches = Vec::with_capacity(forms.len());
        let mut suspects = Vec::new();
        for (f, w) in forms.iter().zip(firsts.windows(2)) {
            let before = self.may_raise;
            let place = if many { &region } else { &raw };
            branches.push(self.region_branch(
                f,
                (w[0], w[1]),
                forms.len(),
                place,
                many,
                &prefix,
                &boxes,
                sc,
            )?);
            if self.may_raise != before {
                suspects.push(
                    f.regions
                        .iter()
                        .filter(|&&r| r > 0)
                        .map(|r| r - 1)
                        .collect(),
                );
            }
        }
        let any = if many {
            self.any_lane(&region, sc)
        } else {
            None
        };
        let value = select_branch(
            &region,
            &firsts,
            &mut branches,
            0,
            forms.len(),
            any.as_ref(),
        );
        Ok((value, suspects))
    }

    /// The axes of a lookup of `regions` at `subs`. A literal is one
    /// coordinate; a lane set's own index, and a loop symbol of known range,
    /// its range. Anything else is one coordinate past the regions on either
    /// side wherever it is outside them.
    fn lookup_axes(
        &mut self,
        regions: &[Bounded],
        subs: &[Expr],
        sc: &LScope,
    ) -> RResult<Vec<Axis>> {
        let mut out = Vec::with_capacity(subs.len());
        for (d, s) in subs.iter().enumerate() {
            if let Some(c) = sc.literal_index(s) {
                out.push(Axis {
                    at: None,
                    coords: (c, c),
                });
                continue;
            }
            let known = match s {
                Expr::Variable(x) => match sc.lane_set(x) {
                    Some(set) => self.sizes.get(set).map(|&n| (1, n)),
                    None => sc.inner_extent(x).map(|(_, extent)| extent),
                },
                _ => None,
            };
            let mut at = self.expr(s, sc)?;
            let coords = match known {
                Some((lo, hi)) if lo <= hi => (lo, hi),
                _ => {
                    let lo = regions.iter().map(|(b, _)| b[d][0]).min().unwrap_or(1) - 1;
                    let hi = regions.iter().map(|(b, _)| b[d][1]).max().unwrap_or(0) + 1;
                    // A subscript that is no number is outside them too.
                    let near = op_node(
                        "and",
                        vec![
                            op_node(">", vec![at.clone(), Expr::Integer(lo)]),
                            op_node("<", vec![at.clone(), Expr::Integer(hi)]),
                        ],
                    );
                    at = op_node("ifelse", vec![near, at, Expr::Integer(lo)]);
                    (lo, hi)
                }
            };
            if coords.0 != 1 {
                at = op_node("+", vec![at, Expr::Integer(1 - coords.0)]);
            }
            out.push(Axis {
                at: Some(at),
                coords,
            });
        }
        Ok(out)
    }

    /// The values of the regions `used` (1-based, 0 for none) grouped by their
    /// shape, in the order given.
    fn region_forms(
        &self,
        used: &[usize],
        reads: &[Expr],
        names: &HashSet<String>,
        prefix: &str,
        sc: &LScope,
    ) -> Vec<Form> {
        let mut forms: Vec<Form> = Vec::new();
        let mut by_text: HashMap<u128, Vec<usize>> = HashMap::new();
        for &r in used {
            let zero = Expr::Number(0.0);
            let value = if r == 0 { &zero } else { &reads[r - 1] };
            let mut walk = Literals {
                rw: self,
                sc,
                names,
                prefix,
                out: Vec::new(),
            };
            let mut shape = walk.walk(value);
            let mut literals = walk.out;
            if literals.len() > LITERALS_MAX {
                shape = value.clone();
                literals.clear();
            }
            let text = text_hash(&serde_json::to_string(&shape).unwrap_or_default());
            let same = by_text.entry(text).or_default();
            match same.iter().find(|&&k| forms[k].shape == shape) {
                Some(&k) => {
                    forms[k].regions.push(r);
                    forms[k].literals.push(literals);
                }
                None => {
                    same.push(forms.len());
                    forms.push(Form {
                        shape,
                        regions: vec![r],
                        literals: vec![literals],
                    });
                }
            }
        }
        forms
    }

    /// The value of the regions of `f`, numbered `first..end` of the lookup
    /// `number`. A literal that is the same in all of them stays a literal.
    #[allow(clippy::too_many_arguments)]
    fn region_branch(
        &mut self,
        f: &Form,
        (first, end): (usize, usize),
        forms: usize,
        number: &Expr,
        many: bool,
        prefix: &str,
        boxes: &[RegionBox],
        sc: &LScope,
    ) -> RResult<Expr> {
        let n = end - first;
        // The region's place among those of the branch. A lane of another
        // branch reads the table too, so its place is held inside it.
        let mut place = number.clone();
        if first > 1 {
            place = op_node("-", vec![place, Expr::Integer(first as i64 - 1)]);
        }
        if first > 1 {
            place = op_node("max", vec![place, Expr::Integer(1)]);
        }
        if forms > 1 {
            place = op_node("min", vec![place, Expr::Integer(n as i64)]);
        }
        let mut inside: Vec<RegionBox> = (f.regions.iter())
            .map(|&r| match r {
                0 => RegionBox::default(),
                r => boxes[r - 1].clone(),
            })
            .collect();
        let mut fixed = HashMap::new();
        let mut held = Vec::new();
        for (k, l) in f.literals[0].iter().enumerate() {
            let name = Literals::name(prefix, k);
            // By spelling, so 1 and 1.0, or 0.0 and -0.0, are told apart.
            if f.literals.iter().all(|x| same_literal(&x[k], l)) {
                fixed.insert(name, l.clone());
                continue;
            }
            for (b, x) in inside.iter_mut().zip(&f.literals) {
                if let Expr::Integer(i) = x[k] {
                    b.literals.insert(name.clone(), i);
                }
            }
            let values = f.literals.iter().map(|x| literal_value(&x[k])).collect();
            held.push((name, read_at(table(&[n], values), vec![place.clone()])));
        }
        let mut inner = self.in_regions(sc, inside);
        inner.in_place |= many;
        inner.literals.extend(held);
        if fixed.is_empty() {
            return self.expr(&f.shape, &inner);
        }
        let shape = crate::substitute::substitute(&f.shape, &fixed);
        self.expr(&shape, &inner)
    }

    /// The condition that some lane's region number is in a range, as a
    /// function of the range: `None` when the number also runs over a loop
    /// symbol of no known range.
    fn any_lane(&self, region: &Expr, sc: &LScope) -> Option<AnyLane> {
        let mut ranges = HashMap::new();
        let mut renames = HashMap::new();
        let mut used = HashSet::new();
        collect_binders(region, Binders::SCOPE, &mut used);
        for x in free_names(region, Binders::SCOPE) {
            let extent = if x == self.lane {
                (1, self.capacity)
            } else if sc.is_loop(&x) {
                sc.inner_extent(&x)?.1
            } else {
                continue;
            };
            let any = format!("{x}__any");
            if used.contains(&any) {
                return None;
            }
            ranges.insert(any.clone(), RangeSpec::Interval([extent.0, extent.1]));
            renames.insert(x, Expr::Variable(any));
        }
        Some(AnyLane {
            region: rename_free(region, &renames, &HashSet::new()).ok()?,
            ranges,
        })
    }

    /// The extents of the array `base` where a lane may read it at a computed
    /// position. `None` for a lane array, which is read at the lane's own
    /// cell, for anything that is no named or literal array, and in an
    /// operator's body.
    fn data_extents(&self, base: &Expr, sc: &LScope) -> Option<Vec<i64>> {
        match base {
            Expr::Variable(v) => {
                if self.frame.is_some()
                    || self.lane_vars.contains(v)
                    || self.lane_scalars.contains(v)
                    || sc.is_loop(v)
                {
                    return None;
                }
                let sized = |s: &str| self.sizes.get(s).copied();
                if let Some(a) = self.axes.get(v).filter(|a| !a.is_empty()) {
                    return a.iter().map(|s| s.as_deref().and_then(sized)).collect();
                }
                let a = self.shapes.axes(v).filter(|a| !a.is_empty())?;
                a.iter().map(|s| sized(s)).collect()
            }
            Expr::Operator(n) if n.op == "const" => {
                let a = n.value.as_ref()?.array()?;
                Some(a.shape().iter().map(|&n| n as i64).collect())
            }
            _ => None,
        }
    }

    /// Whether the read `node` of the array `v`, one value per lane's cell in
    /// the scope `sc`, may be evaluated ahead of the lane program. Only a const
    /// array has reads that raise; any other gives 0 out of range.
    pub(super) fn read_ahead(&mut self, v: &str, subs: &[Expr], sc: &LScope) -> RResult<Ahead> {
        if !self.const_scope.is_const(v) || (!sc.guarded && sc.within.is_empty()) {
            return Ok(Ahead::AsIs);
        }
        let Some(dims) = self
            .data_extents(&Expr::Variable(v.to_string()), sc)
            .filter(|d| d.len() == subs.len())
        else {
            self.may_raise += usize::from(!sc.within.is_empty());
            return Ok(Ahead::Never);
        };
        let raises = |d: usize| self.raises_past(v, d, dims[d]);
        let everywhere = [RegionBox::default()];
        let clamps: Vec<Option<i64>> = (subs.iter().enumerate())
            .map(|(d, s)| {
                (raises(d) && !self.stays_inside(s, dims[d], &everywhere, sc)).then_some(dims[d])
            })
            .collect();
        if clamps.iter().all(Option::is_none) {
            return Ok(Ahead::AsIs);
        }
        if sc.within.is_empty() {
            return Ok(Ahead::Never);
        }
        let within = Arc::clone(&sc.within);
        if let [b] = &within[..]
            && !sc.guarded
            && !sc.in_place
            && b.literals.is_empty()
            && b.member.is_empty()
        {
            // The whole domain evaluates it at every cell.
            return Ok(Ahead::AsIs);
        }
        let mut stays = false;
        for b in within.iter() {
            let one = std::slice::from_ref(b);
            let inside = (subs.iter().enumerate())
                .all(|(d, s)| clamps[d].is_none() || self.stays_inside(s, dims[d], one, sc));
            if inside {
                continue;
            }
            if sc.guarded {
                self.may_raise += 1;
                return Ok(Ahead::Never);
            }
            if !b.covered {
                stays = true;
                continue;
            }
            // The whole domain evaluates the region's value at each of its
            // cells, so it raises there: a read ahead of its own does.
            let names: HashMap<String, Expr> = (b.literals.iter())
                .map(|(k, &i)| (k.clone(), Expr::Integer(i)))
                .collect();
            let mut args = vec![Expr::Variable(v.to_string())];
            for s in subs {
                let s = crate::substitute::substitute(s, &names);
                args.push(self.expr(&s, sc)?);
            }
            let mut check = op_node("index", args);
            if !b.member.is_empty() {
                let member = all_of(b.member.clone());
                check = op_node("ifelse", vec![member, check, Expr::Number(0.0)]);
            }
            self.checks.add(check);
        }
        Ok(if stays {
            self.may_raise += 1;
            Ahead::Never
        } else {
            Ahead::Clamped(clamps)
        })
    }

    /// Whether a subscript of the const array `v` past its `n` elements on axis
    /// `d` raises.
    fn raises_past(&self, v: &str, d: usize, n: i64) -> bool {
        n < 1 || self.const_scope.boundary(v, d) == crate::simulate_array::BoundaryKind::Error
    }

    /// Count in `may_raise` the read of `base` at `subs`, which stays in the
    /// lane program and is no value per lane's cell, unless it is proven in
    /// range at the cells of the regions it is evaluated at. In an operator's
    /// body the read of a parameter is one of what the call passes
    /// ([`passed_read`](Rewriter::passed_read)).
    pub(super) fn stays_in_lane(&mut self, base: &Expr, subs: &[Expr], sc: &LScope) {
        if self.frame.is_some() {
            return self.passed_read(base, sc);
        }
        let name = match base {
            Expr::Variable(v) => Some(v.as_str()),
            _ => None,
        };
        if sc.within.is_empty() || name.is_some_and(|v| !self.const_scope.is_const(v)) {
            return;
        }
        let inside = self
            .data_extents(base, sc)
            .filter(|dims| dims.len() == subs.len())
            .is_some_and(|dims| {
                (subs.iter().zip(dims).enumerate()).all(|(d, (s, n))| {
                    name.is_some_and(|v| !self.raises_past(v, d, n))
                        || self.stays_inside(s, n, &sc.within, sc)
                })
            });
        self.may_raise += usize::from(!inside);
    }

    /// A read, in an operator's body, of the array passed as `array`: of a
    /// parameter of the enclosing body, for its own call to count; else it may
    /// raise if the array is const, since no bound of its subscripts is known.
    pub(super) fn passed_read(&mut self, array: &Expr, sc: &LScope) {
        match array {
            Expr::Variable(v) if self.frame.is_some() => {
                self.body_reads.insert(v.clone());
                self.may_raise += usize::from(!sc.within.is_empty());
            }
            Expr::Variable(v) if !self.const_scope.is_const(v) => {}
            _ => self.may_raise += 1,
        }
    }

    /// Whether the subscript `s` is proven inside `1..=n` at every cell of the
    /// regions `within`: by the bounds of its form, or by its value at each
    /// cell.
    fn stays_inside(&self, s: &Expr, n: i64, within: &[RegionBox], sc: &LScope) -> bool {
        within.iter().all(|b| {
            let env = Cells { rw: self, sc, b };
            if env
                .bounds(s)
                .is_some_and(|(lo, hi)| (lo > hi) || (lo >= 1 && hi <= n))
            {
                return true;
            }
            env.each_inside(s, n)
        })
    }
}

/// [`Rewriter::any_lane`].
struct AnyLane {
    region: Expr,
    ranges: HashMap<String, RangeSpec>,
}

impl AnyLane {
    /// Whether some lane's region number is in `first..end`, of `1..last`.
    fn within(&self, first: usize, end: usize, last: usize) -> Expr {
        let mut tests = Vec::new();
        if first > 1 {
            tests.push(op_node(
                ">=",
                vec![self.region.clone(), Expr::Integer(first as i64)],
            ));
        }
        if end < last {
            tests.push(op_node(
                "<",
                vec![self.region.clone(), Expr::Integer(end as i64)],
            ));
        }
        Expr::operator(ExpressionNode {
            op: "faq".to_string(),
            output_idx: Some(Vec::new()),
            reduce: Some("max".to_string()),
            ranges: Some(self.ranges.clone()),
            expr: Some(Box::new(all_of(tests))),
            ..Default::default()
        })
    }
}

/// The value of the branch that holds `region`, among those `a..b`, the
/// numbers of branch `k` starting at `firsts[k]`. With `any`, a side of the
/// tree is evaluated only when some lane takes it.
fn select_branch(
    region: &Expr,
    firsts: &[usize],
    branches: &mut [Expr],
    a: usize,
    b: usize,
    any: Option<&AnyLane>,
) -> Expr {
    if b - a == 1 {
        return std::mem::replace(&mut branches[a], Expr::Integer(0));
    }
    let m = a + (b - a) / 2;
    let mut side = |a: usize, b: usize| {
        let e = select_branch(region, firsts, branches, a, b, any);
        match any {
            Some(any) => op_node(
                "ifelse",
                vec![
                    any.within(firsts[a], firsts[b], firsts[firsts.len() - 1]),
                    e,
                    Expr::Number(0.0),
                ],
            ),
            None => e,
        }
    };
    let (left, right) = (side(a, m), side(m, b));
    let cond = op_node("<", vec![region.clone(), Expr::Integer(firsts[m] as i64)]);
    op_node("ifelse", vec![cond, left, right])
}

/// The arguments of the array read `read`, each marked subscript held inside its
/// axis.
pub(super) fn clamped(read: &Expr, dims: &[Option<i64>]) -> Vec<Expr> {
    let Expr::Operator(n) = read else {
        unreachable!("an array read is an operator");
    };
    let mut args = n.args.clone();
    for (s, dim) in args[1..].iter_mut().zip(dims) {
        if let Some(dim) = dim {
            let at = std::mem::replace(s, Expr::Integer(0));
            let low = op_node("max", vec![at, Expr::Integer(1)]);
            *s = op_node("min", vec![low, Expr::Integer(*dim)]);
        }
    }
    args
}

/// Whether two literals are spelled alike: same kind, same bits.
fn same_literal(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Integer(a), Expr::Integer(b)) => a == b,
        (Expr::Number(a), Expr::Number(b)) => a.to_bits() == b.to_bits(),
        _ => false,
    }
}

/// The cells of one region, for the values a subscript takes there.
struct Cells<'r, 'a> {
    rw: &'r Rewriter<'a>,
    sc: &'r LScope,
    b: &'r RegionBox,
}

impl Cells<'_, '_> {
    /// The lane set whose cell `e` is.
    fn set_of(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Variable(x) => match self.sc.alias(x) {
                Some(a) => self.set_of(a),
                None => self.sc.lane_set(x).map(str::to_string),
            },
            // An alias's value is rewritten already.
            Expr::Operator(n) if n.op == "index" => match &n.args[0] {
                Expr::Variable(x) => x.strip_prefix("__cell_").map(str::to_string),
                _ => None,
            },
            _ => None,
        }
    }

    fn cells(&self, set: &str) -> Option<(i64, i64)> {
        let mut out = (1, *self.rw.sizes.get(set)?);
        for (s, (lo, hi)) in &self.b.cells {
            if s == set {
                out = (out.0.max(*lo), out.1.min(*hi));
            }
        }
        Some(out)
    }

    /// The values the literal name `x` stands for: its region's own, or, for no
    /// region in particular, all its table holds.
    fn literal(&self, x: &str) -> Option<(i64, i64)> {
        if let Some(&i) = self.b.literals.get(x) {
            return Some((i, i));
        }
        let table = self.sc.literal(x)?;
        let Expr::Operator(n) = table else {
            return None;
        };
        let Expr::Operator(c) = &n.args[0] else {
            return None;
        };
        let a = c.value.as_ref()?.array()?;
        let mut out: Option<(f64, f64)> = None;
        for &v in a.iter() {
            if v.fract() != 0.0 || v.abs() >= 16_777_216.0 {
                return None;
            }
            out = Some(out.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))));
        }
        out.map(|(lo, hi)| (lo as i64, hi as i64))
    }

    /// Integers that bound the subscript `e`, when its form gives them.
    fn bounds(&self, e: &Expr) -> Option<(i64, i64)> {
        if let Some(set) = self.set_of(e) {
            return self.cells(&set);
        }
        let n = match e {
            Expr::Integer(i) if i.unsigned_abs() < 1 << 40 => return Some((*i, *i)),
            Expr::Variable(x) => {
                return match self.sc.alias(x) {
                    Some(a) => self.bounds(a),
                    None => (self.literal(x))
                        .or_else(|| self.sc.inner_extent(x).map(|(_, extent)| extent)),
                };
            }
            Expr::Operator(n) if !n.args.is_empty() => n,
            _ => return None,
        };
        if !matches!(n.op.as_str(), "+" | "-" | "min" | "max") {
            return None;
        }
        let mut parts = n.args.iter().map(|a| self.bounds(a));
        let first = parts.next()??;
        if n.op == "-" && n.args.len() == 1 {
            return Some((-first.1, -first.0));
        }
        parts.try_fold(first, |(lo, hi), p| {
            let (a, b) = p?;
            Some(match n.op.as_str() {
                "+" => (lo.checked_add(a)?, hi.checked_add(b)?),
                "-" => (lo.checked_sub(b)?, hi.checked_sub(a)?),
                "min" => (lo.min(a), hi.min(b)),
                _ => (lo.max(a), hi.max(b)),
            })
        })
    }

    /// Whether `e` is computed inside `1..=n` at each of the cells. The
    /// literals of a branch are the region's own, so a name with no single
    /// value here proves nothing.
    fn each_inside(&self, e: &Expr, n: i64) -> bool {
        let mut sets = Vec::new();
        if !self.reads_only_cells(e, &mut sets) {
            return false;
        }
        let mut count = 1usize;
        let mut ranges = Vec::with_capacity(sets.len());
        for s in &sets {
            let Some((lo, hi)) = self.cells(s) else {
                return false;
            };
            if lo > hi {
                return true;
            }
            count = count.saturating_mul((hi - lo + 1) as usize);
            ranges.push((lo, hi));
        }
        if count > SUBSCRIPT_CELLS_MAX {
            return false;
        }
        if !self.sc.within.is_empty() {
            let Some(left) = self.rw.region_cells.get().checked_sub(count) else {
                return false;
            };
            self.rw.region_cells.set(left);
        }
        count_steps(count);
        let mut at: Vec<i64> = ranges.iter().map(|r| r.0).collect();
        loop {
            let inside = self
                .value(e, &sets, &at)
                .is_some_and(|x| (1.0..=n as f64).contains(&x) && x.fract() == 0.0);
            if !inside {
                return false;
            }
            let Some(d) = (0..at.len()).find(|&d| at[d] < ranges[d].1) else {
                return true;
            };
            at[d] += 1;
            for (x, r) in at.iter_mut().zip(&ranges).take(d) {
                *x = r.0;
            }
        }
    }

    /// Whether `e` is arithmetic over the lane's cell and numbers alone; the
    /// lane sets it reads go to `sets`.
    fn reads_only_cells(&self, e: &Expr, sets: &mut Vec<String>) -> bool {
        if let Some(set) = self.set_of(e) {
            if !sets.contains(&set) {
                sets.push(set);
            }
            return true;
        }
        match e {
            Expr::Integer(_) | Expr::Number(_) => true,
            Expr::Variable(x) => match self.sc.alias(x) {
                Some(a) => self.reads_only_cells(a, sets),
                None => self.b.literals.contains_key(x),
            },
            Expr::Operator(n) => {
                n.op != "index" && !n.args.is_empty() && {
                    n.args.iter().all(|a| self.reads_only_cells(a, sets))
                }
            }
        }
    }

    /// The value of `e` with the cell along `sets[d]` at `at[d]`.
    fn value(&self, e: &Expr, sets: &[String], at: &[i64]) -> Option<f64> {
        if let Some(set) = self.set_of(e) {
            let d = sets.iter().position(|s| *s == set)?;
            return Some(at[d] as f64);
        }
        let n = match e {
            Expr::Integer(i) => return Some(*i as f64),
            Expr::Number(x) => return Some(*x),
            Expr::Variable(x) => {
                return match self.sc.alias(x) {
                    Some(a) => self.value(a, sets, at),
                    None => self.b.literals.get(x).map(|&i| i as f64),
                };
            }
            Expr::Operator(n) => n,
        };
        let arg = |k: usize| self.value(&n.args[k], sets, at);
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        match (n.op.as_str(), n.args.len()) {
            ("ifelse", 3) => return arg(if arg(0)? != 0.0 { 1 } else { 2 }),
            ("-", 1) => return Some(-arg(0)?),
            ("floor", 1) => return Some(arg(0)?.floor()),
            ("ceil", 1) => return Some(arg(0)?.ceil()),
            ("abs", 1) => return Some(arg(0)?.abs()),
            ("not", 1) => return Some(flag(arg(0)? == 0.0)),
            ("+" | "*" | "min" | "max" | "and" | "or", _) => {}
            (_, 2) => {}
            _ => return None,
        }
        let mut acc = arg(0)?;
        if matches!(n.op.as_str(), "and" | "or") {
            acc = flag(acc != 0.0);
        }
        for k in 1..n.args.len() {
            let x = arg(k)?;
            acc = match n.op.as_str() {
                "+" => acc + x,
                "-" => acc - x,
                "*" => acc * x,
                "/" => acc / x,
                "min" => acc.min(x),
                "max" => acc.max(x),
                "and" => flag(acc != 0.0 && x != 0.0),
                "or" => flag(acc != 0.0 || x != 0.0),
                "==" => flag(acc == x),
                "!=" => flag(acc != x),
                "<" => flag(acc < x),
                "<=" => flag(acc <= x),
                ">" => flag(acc > x),
                ">=" => flag(acc >= x),
                _ => return None,
            };
        }
        Some(acc)
    }
}

/// `e` with every `index(v, …)` whose subscript on an axis of lane set `set`
/// is the literal `lo` of a `thin` entry read at that entry's subscript
/// instead ([`ValueRead::value`]). `bound` holds the names the binders
/// enclosing `e` bind; writing a subscript in under a binder of one of its
/// names would capture it, which is an error.
fn retarget_thin(
    e: &Expr,
    thin: &[(&str, i64, &Expr)],
    axes: &HashMap<String, Vec<Option<String>>>,
    bound: &HashSet<String>,
) -> Result<Expr, String> {
    if thin.is_empty() {
        return Ok(e.clone());
    }
    let Expr::Operator(n) = e else {
        return Ok(e.clone());
    };
    let mut inner = bound.clone();
    if let Some(r) = n.ranges.as_ref() {
        inner.extend(r.keys().cloned());
    }
    let mut err = None;
    let mut out = ExpressionNode::clone(n).map_children(&mut |c: &Expr| match retarget_thin(
        c, thin, axes, &inner,
    ) {
        Ok(x) => x,
        Err(m) => {
            err.get_or_insert(m);
            c.clone()
        }
    });
    if let Some(m) = err {
        return Err(m);
    }
    if out.op == "index"
        && let Some(Expr::Variable(v)) = out.args.first()
        && let Some(ax) = axes.get(v)
    {
        for (p, a) in ax.iter().enumerate() {
            let Some(set) = a.as_deref() else { continue };
            let Some(arg) = out.args.get_mut(p + 1) else {
                continue;
            };
            let Some((_, _, sub)) = thin
                .iter()
                .find(|(s, lo, _)| *s == set && matches!(arg, Expr::Integer(k) if k == lo))
            else {
                continue;
            };
            if crate::binders::free_names(sub, crate::binders::Binders::BODY)
                .iter()
                .any(|x| bound.contains(x))
            {
                return Err(
                    "holds a region value whose binder would capture a lane subscript".into(),
                );
            }
            *arg = (*sub).clone();
        }
    }
    Ok(Expr::operator(out))
}

/// `e` with each free variable of `renames` replaced, capture-avoiding: a
/// nested binder of a renamed name shadows it below, and one that binds a
/// name `free` (the replacements' own names) where a renamed name is free
/// would capture it, which is an error.
fn rename_free(
    e: &Expr,
    renames: &HashMap<String, Expr>,
    free: &HashSet<String>,
) -> Result<Expr, String> {
    match e {
        Expr::Variable(v) => Ok(renames.get(v).cloned().unwrap_or_else(|| e.clone())),
        Expr::Operator(n) => {
            let bound: Vec<String> = n
                .ranges
                .as_ref()
                .map(|r| r.keys().cloned().collect())
                .unwrap_or_default();
            let active: HashMap<String, Expr> = renames
                .iter()
                .filter(|(k, _)| !bound.contains(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if active.is_empty() {
                return Ok(e.clone());
            }
            if !bound.is_empty() && bound.iter().any(|b| free.contains(b)) {
                let names = crate::binders::free_names(e, crate::binders::Binders::BODY);
                if active.keys().any(|k| names.contains(k)) {
                    return Err(
                        "holds a region value whose nested binder would capture a subscript".into(),
                    );
                }
            }
            let mut err = None;
            let out = n.map_children(&mut |c: &Expr| match rename_free(c, &active, free) {
                Ok(x) => x,
                Err(m) => {
                    err.get_or_insert(m);
                    c.clone()
                }
            });
            match err {
                Some(m) => Err(m),
                None => Ok(Expr::operator(out)),
            }
        }
        _ => Ok(e.clone()),
    }
}

/// The chain of region tests and values [`Rewriter::region_chain`] rewrites.
#[cfg(test)]
pub(super) fn membership(
    regions: &[Vec<[RegionBound; 2]>],
    values: &[Expr],
    subs: &[Expr],
    lane_of: &[Option<String>],
    axes: &HashMap<String, Vec<Option<String>>>,
    sizes: &HashMap<String, i64>,
) -> Result<Expr, String> {
    let sub_names = subscript_names(subs);
    let reader = ValueRead {
        subs,
        sub_names: &sub_names,
        lane_of,
        axes,
        sizes,
    };
    let mut out = Expr::Number(0.0);
    for r in &known_regions(regions, values, subs.len())? {
        let read = reader.value(r)?;
        out = op_node("ifelse", vec![all_of(member_tests(subs, &r.0)), read, out]);
    }
    Ok(out)
}

#[cfg(test)]
thread_local! {
    /// Table entries [`region_owners`] wrote or looked at, and cells
    /// [`Cells::each_inside`] evaluated.
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_steps(_n: usize) {
    #[cfg(test)]
    STEPS.with(|s| s.set(s.get() + _n));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulate_array::tape::Instr;
    use serde_json::json;

    /// The table that gives a cell its region has an entry per box the region
    /// bounds cut, not per cell, and the last region that holds a cell owns it.
    #[test]
    fn the_owner_table_has_an_entry_per_box() {
        let value = Expr::Integer(0);
        let regions: Vec<Bounded> = [
            vec![[1, 1000], [1, 1000]],
            vec![[1, 1], [1, 1000]],
            vec![[300, 400], [500, 1000]],
        ]
        .into_iter()
        .map(|b| (b, &value))
        .collect();
        let coords = [(1, 1000), (1, 1000)];
        let o = region_owners(&regions, &coords);
        assert_eq!(o.cuts, [vec![1, 2, 300, 401], vec![1, 500]]);
        assert_eq!(o.owner, [2, 2, 1, 1, 1, 3, 1, 1]);
        assert_eq!(o.covered, [true, false, false]);
        let last = |x: i64, y: i64| {
            regions
                .iter()
                .rposition(|(b, _)| b[0][0] <= x && x <= b[0][1] && b[1][0] <= y && y <= b[1][1])
                .map_or(0, |r| r as u32 + 1)
        };
        for x in [1, 2, 299, 300, 400, 401, 1000] {
            for y in [1, 499, 500, 1000] {
                let (i, j) = (interval(&o.cuts[0], x), interval(&o.cuts[1], y));
                assert_eq!(o.owner[2 * i + j], last(x, y), "({x}, {y})");
            }
        }
    }

    type Bounds = Vec<[i64; 2]>;

    /// The table of [`region_owners`], filled by writing every region over
    /// all of its boxes, and the entries that writes.
    fn painted(regions: &[Bounded], coords: &[(i64, i64)], cuts: &[Vec<i64>]) -> (Owners, usize) {
        let shape: Vec<usize> = cuts.iter().map(Vec::len).collect();
        let mut owner = vec![0u32; shape.iter().product()];
        let mut covered = vec![false; regions.len()];
        let mut steps = 0;
        for (r, (b, _)) in regions.iter().enumerate() {
            let mut boxes = vec![0];
            for (d, cut) in cuts.iter().enumerate() {
                let held: Vec<usize> = (0..cut.len())
                    .filter(|&k| {
                        let last = cut.get(k + 1).map_or(coords[d].1, |next| next - 1);
                        b[d][0] <= cut[k] && last <= b[d][1]
                    })
                    .collect();
                boxes = (boxes.iter())
                    .flat_map(|i| held.iter().map(move |k| i * cut.len() + k))
                    .collect();
            }
            steps += boxes.len();
            for i in boxes {
                if owner[i] > 0 {
                    covered[owner[i] as usize - 1] = true;
                }
                owner[i] = r as u32 + 1;
            }
        }
        let cuts = cuts.to_vec();
        (
            Owners {
                cuts,
                owner,
                covered,
            },
            steps,
        )
    }

    /// The owners of `regions`, the same as those of [`painted`], with the
    /// steps of each.
    fn owners_and_steps(regions: &[Bounds], coords: &[(i64, i64)]) -> (Owners, usize, usize) {
        let value = Expr::Integer(0);
        let regions: Vec<Bounded> = regions.iter().map(|b| (b.clone(), &value)).collect();
        STEPS.set(0);
        let got = region_owners(&regions, coords);
        let steps = STEPS.take();
        let (want, painting) = painted(&regions, coords, &got.cuts);
        assert!(got.owner == want.owner, "{coords:?}: other owners");
        assert!(got.covered == want.covered, "{coords:?}: other covered");
        (got, steps, painting)
    }

    /// Finding each cell's region takes a constant number of steps per table
    /// entry and region, however the regions overlap in 1, 2 or 3 dimensions.
    /// Writing each region over its boxes takes the sum of their sizes.
    #[test]
    fn finding_each_cells_region_is_linear_work() {
        for (dims, m) in [(1usize, 512i64), (2, 64), (3, 16)] {
            let cube = |lo: i64, hi: i64| vec![[lo, hi]; dims];
            let corners: Vec<Vec<i64>> = (0..m.pow(dims as u32))
                .map(|i| (0..dims as u32).map(|d| i / m.pow(d) % m + 1).collect())
                .collect();
            let nested = (1..=m).map(|i| cube(1, m - i + 1)).collect();
            let staggered = (1..=m).map(|i| cube(i, m.min(i + m / 2))).collect();
            let overrides = std::iter::once(cube(1, m))
                .chain((corners.iter()).map(|c| c.iter().map(|&x| [x, x]).collect()))
                .collect();
            // Region (i, j) is [1, i] x [1, j], the largest first: each gives
            // one cell its value.
            let prefixes = (corners.iter().rev())
                .map(|c| c.iter().map(|&x| [1, x]).collect())
                .collect();
            let layouts: [(&str, Vec<Bounds>, bool); 4] = [
                ("nested", nested, true),
                ("staggered", staggered, true),
                ("default and overrides", overrides, false),
                ("prefixes", prefixes, true),
            ];
            for (name, regions, overlap) in layouts {
                let (o, steps, painting) = owners_and_steps(&regions, &vec![(1, m); dims]);
                let limit = 16 * (o.owner.len() + regions.len());
                let at = format!("{name}, {dims}-D: {steps} steps, {painting} painting, {limit}");
                println!("{at}");
                assert!(steps <= limit, "{at}");
                // The layouts whose regions overlap more than that, at these
                // sizes.
                if overlap && (dims == 1 || name == "prefixes") {
                    assert!(painting > limit, "{at}");
                }
            }
        }
    }

    /// Every region is in one layer, no two of a layer overlap, there are as
    /// many layers on a line as regions that hold one cell, and disjoint
    /// singleton regions cost one layer probe each.
    #[test]
    fn layers_are_as_many_as_the_regions_overlap() {
        let value = Expr::Integer(0);
        let layers = |regions: &[Bounds]| {
            let regions: Vec<Bounded> = regions.iter().map(|b| (b.clone(), &value)).collect();
            let coords: Vec<_> = (0..regions[0].0.len())
                .map(|d| {
                    (
                        regions.iter().map(|r| r.0[d][0]).min().unwrap(),
                        regions.iter().map(|r| r.0[d][1]).max().unwrap(),
                    )
                })
                .collect();
            let cuts = region_owners(&regions, &coords).cuts;
            STEPS.set(0);
            let (layers, _) =
                disjoint_layers(&regions, &(0..regions.len()).collect::<Vec<_>>(), &cuts);
            let steps = STEPS.take();
            let mut all: Vec<usize> = layers.concat();
            all.sort_unstable();
            assert_eq!(all, (0..regions.len()).collect::<Vec<_>>());
            for l in &layers {
                for (i, &a) in l.iter().enumerate() {
                    assert!(
                        l[..i]
                            .iter()
                            .all(|&b| !overlap(&regions[a].0, &regions[b].0))
                    );
                }
            }
            (layers.len(), steps)
        };
        let n = 1000i64;
        let r = n as usize;
        let cells: Vec<Bounds> = (1..=n).map(|k| vec![[k, k]]).collect();
        let (count, steps) = layers(&cells);
        assert!(
            count == 1 && steps <= 2 * r,
            "{count} layers, {steps} steps"
        );
        for width in [2, 8] {
            let wide: Vec<Bounds> = (1..=n).rev().map(|k| vec![[k, k + width - 1]]).collect();
            let (count, steps) = layers(&wide);
            assert_eq!(count, width as usize);
            assert!(steps <= (width as usize + 1) * r, "{steps} steps");
        }
        // Disjoint rows and grids of disjoint cells.
        let rows: Vec<Bounds> = (1..=n).map(|k| vec![[1, 9], [k, k]]).collect();
        let (count, steps) = layers(&rows);
        assert!(
            count == 1 && steps <= 2 * r,
            "{count} layers, {steps} steps"
        );
        for side in [8, 16, 32, 64] {
            let grid: Vec<Bounds> = (0..side * side)
                .map(|k| vec![[k / side; 2], [k % side; 2]])
                .collect();
            let (count, steps) = layers(&grid);
            assert_eq!(count, 1);
            assert!(steps <= 2 * grid.len(), "{side}: {steps} steps");
        }
    }

    #[test]
    fn random_regions_have_the_owners_of_painting() {
        // A fixed sequence (a linear congruential generator).
        let mut seed = 1u64;
        let mut below = |n: i64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as i64 % n
        };
        let mut covered = [0; 2];
        for layout in 0..600 {
            let dims = 1 + layout % 3;
            let coords: Vec<(i64, i64)> = (0..dims)
                .map(|_| {
                    let first = below(5) - 2;
                    (first, first + below(12))
                })
                .collect();
            let regions: Vec<Bounds> = (0..below(20))
                .map(|_| {
                    // Some reach past the cells, or miss them.
                    (coords.iter())
                        .map(|&(first, last)| {
                            let lo = first - 3 + below(last - first + 6);
                            [lo, lo + below(last - first + 4)]
                        })
                        .collect()
                })
                .collect();
            let (o, ..) = owners_and_steps(&regions, &coords);
            for c in o.covered {
                covered[usize::from(c)] += 1;
            }
        }
        assert!(covered.iter().all(|&n| n > 1000), "{covered:?}");
    }

    /// Proving the reads of overlapping regions in range takes a limited number
    /// of evaluations, not the sum of the regions' sizes.
    #[test]
    fn proving_overlapping_reads_in_range_is_limited() {
        let n = 3000;
        let regions: Vec<_> = (1..n).map(|k| json!([[1, n - k]])).collect();
        // Element 2 floor(p / 2) + 1 of `q`: past its end at cell n alone, and
        // no bound of its form says so.
        let half = json!({"op": "floor", "args": [{"op": "/", "args": ["p", 2]}]});
        let at = json!({"op": "+", "args": [{"op": "+", "args": [half, half]}, 1]});
        let values: Vec<_> = (1..n)
            .map(|k| {
                json!({"op": "faq", "args": [], "output_idx": ["p"], "ranges": {"p": [1, n - k]},
                    "expr": {"op": "*", "args": [k, {"op": "index", "args": ["q", at]}]}})
            })
            .collect();
        STEPS.set(0);
        let doc = line_doc(
            n as usize,
            json!({"q": {"type": "parameter", "shape": ["x"], "default": vec![1.5; n as usize]}}),
            json!(regions),
            json!(values),
        );
        line_lanes(&doc);
        let steps = STEPS.take();
        let sizes = (n * (n - 1) / 2) as usize;
        assert!(sizes > 4 * REGION_CELLS_MAX);
        assert!(
            steps > n as usize && steps <= 2 * REGION_CELLS_MAX + 32 * 2 * n as usize,
            "{steps} steps, {sizes} cells in all regions"
        );
    }

    /// Equal reads are one read, and finding that out compares a read with its
    /// equals alone.
    #[test]
    fn a_read_is_found_without_comparing_it_with_the_others() {
        let numbers = table(&[1000], (0..1000).map(f64::from).collect());
        let read = |k: i64, x: f64| {
            let place = op_node("+", vec![Expr::Variable("i".into()), Expr::Integer(k)]);
            let at = read_at(numbers.clone(), vec![place]);
            read_at(table(&[2], vec![x, k as f64]), vec![at])
        };
        let mut reads = Reads::default();
        for k in 0..1000 {
            assert_eq!(reads.add(read(k, 0.0)), k as usize);
        }
        assert_eq!(reads.compared, 0);
        for k in 0..1000 {
            // Of a table of its own; -0.0 equals 0.0.
            assert_eq!(reads.add(read(k, -0.0)), k as usize);
        }
        assert_eq!((reads.len(), reads.compared), (1000, 1000));
        // Positions given up are used again.
        reads.truncate(500);
        assert_eq!(reads.position(&read(700, 0.0)), None);
        assert_eq!(reads.add(read(700, 0.0)), 500);
        assert_eq!(reads.position(&read(500, 0.0)), None);
        assert_eq!(reads.position(&read(700, 0.0)), Some(500));
        assert_eq!(reads.len(), 501);
    }

    /// `D(u) = makearray(regions, values)[i]` over `n` cells.
    fn line_doc(
        n: usize,
        mut variables: serde_json::Value,
        regions: serde_json::Value,
        values: serde_json::Value,
    ) -> serde_json::Value {
        variables["u"] = json!({"type": "unknown", "shape": ["x"], "default": 1.0});
        json!({
            "esm": "2.0.0",
            "metadata": {"name": "line", "authors": ["test"]},
            "index_sets": {"x": {"kind": "interval", "size": n}},
            "models": {"M": {"variables": variables, "equations": [{
                "lhs": {"op": "D", "args": ["u"], "wrt": "t"},
                "rhs": {"op": "faq", "args": [], "output_idx": ["i"],
                    "ranges": {"i": {"from": "x"}},
                    "expr": {"op": "index", "args": [
                        {"op": "makearray", "args": [], "regions": regions, "values": values},
                        "i"]}}
            }]}}
        })
    }

    fn line_lanes(doc: &serde_json::Value) -> crate::LaneProgram {
        line_capacity(doc, 4)
    }

    fn line_capacity(doc: &serde_json::Value, capacity: usize) -> crate::LaneProgram {
        let prob = crate::esm_problem(
            crate::ProblemInput::Json(doc),
            (0.0, 1.0),
            crate::ProblemOptions {
                compiler: Some(crate::Compiler::Native),
                ..Default::default()
            },
        )
        .expect("builds");
        let sets = vec!["x".to_string()];
        (crate::rhs_program(&prob).expect("program"))
            .lanes(crate::LaneKind::Cells { sets }, capacity)
            .expect("lanes")
    }

    #[test]
    fn a_symbolic_region_bound_is_refused_by_name() {
        let bound = |v: serde_json::Value| serde_json::from_value::<RegionBound>(v).expect("bound");
        let regions: Vec<Vec<[RegionBound; 2]>> = (1..=4)
            .map(|k| {
                vec![[
                    bound(json!(k)),
                    bound(if k == 3 { json!("n") } else { json!(k) }),
                ]]
            })
            .collect();
        let err = known_regions(&regions, &vec![Expr::Integer(0); 4], 1).unwrap_err();
        assert_eq!(err, "holds a makearray with a symbolic region bound");
    }

    /// The instructions of `instrs[from..to]` a call runs when all its lanes
    /// are in one region: those behind no jump, and the longest side of a jump
    /// (the other sides only write a 0).
    fn longest_run(instrs: &[Instr], from: usize, to: usize) -> usize {
        let (mut own, mut side, mut i) = (0, 0, from);
        while i < to {
            own += 1;
            i += 1;
            if let Instr::JmpIfZero {
                n_true, n_false, ..
            } = &instrs[i - 1]
            {
                let split = i + *n_true as usize;
                let end = split + *n_false as usize;
                side = side
                    .max(longest_run(instrs, i, split))
                    .max(longest_run(instrs, split, end));
                i = end;
            }
        }
        own + side
    }

    #[test]
    fn localized_checks_scale_with_the_whole_line() {
        use crate::simulate_array::tape::DISPATCHES;
        let run = |n: usize| {
            let mut regions = vec![json!([[1, 1]]); n];
            let mut values: Vec<_> = (1..=n)
                .map(|k| {
                    json!({
                        "op":"faq","args":[],"output_idx":["p"],"ranges":{"p":[1,1]},
                        "expr":{"op":"ifelse","args":[
                            {"op":">","args":[{"op":"index","args":["u","p"]}, n + 1 - k]},
                            {"op":"index","args":["q",{"op":"+","args":["p",n]}]},0]}
                    })
                })
                .collect();
            regions.push(json!([[1, n]]));
            values.push(json!(7));
            let vars = json!({"q":{"type":"parameter","shape":["x"],"default":vec![1.0;n]}});
            let lanes = line_capacity(&line_doc(n, vars, json!(regions), json!(values)), 1);
            let forcing = lanes.forcing_set(vec![]).unwrap();
            let mut ws = lanes.new_workspace();
            let mut du = [0.0];
            let mut eval = |cell: i32, u: f64| {
                lanes.eval_into(&[u], &[], &[], 0.0, &forcing, &[cell], 1, &mut du, &mut ws)?;
                Ok::<_, crate::RhsError>(du[0])
            };
            DISPATCHES.set(0);
            for cell in 1..=n {
                assert_eq!(eval(cell as i32, 0.0).unwrap(), 7.0);
            }
            let work = DISPATCHES.take();
            // Only the final guard is true.
            assert!(eval(1, 2.0).is_err());
            assert_eq!(eval(2, 2.0).unwrap(), 7.0);
            work
        };
        let (small, large) = (run(32), run(128));
        assert!(small > 0 && large <= 6 * small, "{small} -> {large}");
    }

    /// Regions that read arrays of their own are different branches. A call
    /// whose lanes are all in one of them runs that branch and the comparisons
    /// that lead to it: with 16 times the branches, 4 levels more.
    #[test]
    fn a_call_runs_the_branches_its_lanes_take() {
        let run = |n: usize| {
            let mut variables = json!({});
            for k in 1..=n {
                variables[format!("a{k}")] =
                    json!({"type": "parameter", "shape": ["x"], "default": vec![k as f64; n]});
            }
            let regions: Vec<_> = (1..=n).map(|k| json!([[k, k]])).collect();
            let values: Vec<_> = (1..=n)
                .map(|k| {
                    json!({"op": "*", "args": [
                        {"op": "index", "args": [format!("a{k}"), k]}, "t"]})
                })
                .collect();
            let lanes = line_lanes(&line_doc(n, variables, json!(regions), json!(values)));
            // Past the sections run once per parameter vector and forcing.
            let tape = &lanes.inner.prog;
            let instrs = &tape.instrs[(tape.n_const + tape.n_segment) as usize..];
            longest_run(instrs, 0, instrs.len())
        };
        let (small, large) = (run(32), run(512));
        assert!(
            large <= small + 4 * 16,
            "{small} instructions with 32 branches, {large} with 512"
        );
    }
}
