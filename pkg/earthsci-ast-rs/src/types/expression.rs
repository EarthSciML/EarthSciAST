use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Mathematical expression: a number literal, variable reference, or operator node.
///
/// Per discretization RFC §5.4.1, integer and float literals are distinct AST
/// node kinds. On the wire (§5.4.6 round-trip parse rule), a JSON-number
/// token containing `.`, `e`, or `E` deserializes to [`Expr::Number`]; a token
/// matching the integer grammar `-?(0|[1-9][0-9]*)` deserializes to
/// [`Expr::Integer`]. The hand-written [`Deserialize`] impl below dispatches on
/// the incoming JSON token type directly, which is what an
/// `#[serde(untagged)]` derive would decide by trying `Integer` before
/// `Number`: strict integer JSON tokens bind to `Integer`, float tokens to
/// `Number`.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Integer literal (JSON integer token, no `.`, no `e`/`E`).
    Integer(i64),

    /// Float literal (JSON number token with `.`, `e`, or `E`).
    Number(f64),

    /// Variable or parameter reference string
    Variable(String),

    /// Operator node with children.
    ///
    /// The payload is an `Arc<ExpressionNode>`, not an inline `ExpressionNode`:
    /// a §9.7-expanded discretization repeats the same subtree tens of thousands
    /// of times — on a real model, millions of occurrences over a few thousand
    /// distinct subtrees — and with an unboxed several-hundred-byte node every
    /// occurrence was a full copy. Sharing the payload lets the load-time interner
    /// ([`crate::intern`]) collapse structurally identical subtrees to one
    /// allocation, and makes `Expr::clone` O(1) for operator trees. `Arc`
    /// rather than `Rc` so `Expr` stays `Send + Sync`; the
    /// atomic refcount is off every evaluation hot path.
    ///
    /// Mutation goes through [`std::sync::Arc::make_mut`] (see
    /// [`Expr::node_mut`]), i.e. copy-on-write: a mutated node is split from
    /// its sharers first, so sharing is invisible to single-tree semantics.
    Operator(std::sync::Arc<ExpressionNode>),
}

impl Expr {
    /// Wrap `node` as an [`Expr::Operator`], interning it when a load-scoped
    /// interner is active on this thread (see [`crate::intern`]); otherwise a
    /// plain fresh allocation.
    pub fn operator(node: ExpressionNode) -> Expr {
        Expr::Operator(crate::intern::intern_node(node))
    }

    /// Mutable access to an operator payload, copy-on-write. Returns `None`
    /// for a leaf. Splits the node from any sharers first (`Arc::make_mut`),
    /// so mutating through this never affects another tree.
    pub fn node_mut(&mut self) -> Option<&mut ExpressionNode> {
        match self {
            Expr::Operator(rc) => Some(std::sync::Arc::make_mut(rc)),
            _ => None,
        }
    }
}

impl From<ExpressionNode> for Expr {
    fn from(node: ExpressionNode) -> Expr {
        Expr::operator(node)
    }
}

// `Expr` used to derive `Deserialize` with `#[serde(untagged)]`. That derive
// works by buffering the ENTIRE incoming subtree into serde's `Content` tree
// and then replaying it against each variant in turn until one sticks. `Expr`
// is the crate's most common node type and it nests (an operator node's `args`
// are themselves `Expr`s), so every level of an expression re-buffered its own
// subtree. On a real model that made serde the overwhelming majority of load
// time, nearly all of it in `Content` cloning/dropping and the allocator traffic
// they drive. The failed-variant attempts also each construct a discarded
// `serde_json::Error`.
//
// The hand-written impl below dispatches on the token type the deserializer
// reports, which is exactly the decision the untagged derive reached by trial:
//
//   * a signed integer token        -> `Integer`
//   * an unsigned token that fits `i64` -> `Integer`; one that does not -> `Number`
//     (untagged: `i64`'s visitor rejects it, so the `Number(f64)` variant, whose
//     `deserialize_float` accepts `Content::U64` via `visit_u64`, wins)
//   * a float token                 -> `Number` (`deserialize_integer` rejects
//     `Content::F64`, so the untagged derive fell through to `Number` too)
//   * a string token                -> `Variable`
//   * a map                         -> `Operator` (`ExpressionNode`)
//   * a seq                         -> `Operator`, positionally. Obscure, but
//     serde's `ContentDeserializer::deserialize_struct` visits `Content::Seq`
//     as a seq, so the untagged derive accepted a full-length positional array
//     as an `ExpressionNode`; `SeqAccessDeserializer` reproduces that.
//   * anything else (null, bool, …) -> error, as before. Only the message text
//     changes: the untagged derive said "data did not match any variant of
//     untagged enum Expr", this says which type was found instead.
//
// Everything streams: no `Content`, no subtree clone, no speculative errors.
impl<'de> Deserialize<'de> for Expr {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(ExprVisitor)
    }
}

/// Visitor backing [`Expr`]'s hand-written [`Deserialize`]. The unimplemented
/// `visit_*` hooks fall through to serde's defaults, which widen the narrow
/// integer/float types onto `visit_i64` / `visit_u64` / `visit_f64` and route
/// borrowed strings onto `visit_str` — the same widening `Content` performed.
struct ExprVisitor;

impl<'de> serde::de::Visitor<'de> for ExprVisitor {
    type Value = Expr;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an expression: a number, a variable name, or an operator node")
    }

    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Expr::Integer(v))
    }

    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        // Above `i64::MAX` the untagged derive's `Integer` variant failed and
        // `Number` took it as a float; keep that.
        Ok(match i64::try_from(v) {
            Ok(i) => Expr::Integer(i),
            Err(_) => Expr::Number(v as f64),
        })
    }

    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(Expr::Number(v))
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Expr::Variable(v.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(Expr::Variable(v))
    }

    fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        ExpressionNode::deserialize(serde::de::value::MapAccessDeserializer::new(map))
            .map(Expr::operator)
    }

    fn visit_seq<A>(self, seq: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::SeqAccess<'de>,
    {
        ExpressionNode::deserialize(serde::de::value::SeqAccessDeserializer::new(seq))
            .map(Expr::operator)
    }
}

// `Expr` deserializes by hand (above) and serializes by hand so that the
// `Number` variant obeys the ESM canonical-number rule (§5.5.3.1): an integral
// float value re-serializes as an INTEGER literal (`0.0` → `0`, `9.0` → `9`),
// exactly as the JS / Julia / Python bindings do. A derived untagged
// `Serialize` would instead emit `0.0`, diverging on every integral-valued
// float operand.
impl Serialize for Expr {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Expr::Integer(i) => serializer.serialize_i64(*i),
            Expr::Number(n) => serialize_canonical_f64(*n, serializer),
            Expr::Variable(v) => serializer.serialize_str(v),
            Expr::Operator(node) => node.serialize(serializer),
        }
    }
}

/// Serialize an `f64` in ESM canonical form (§5.5.3.1): a finite value whose
/// magnitude is integral and fits `i64` is emitted as an INTEGER literal (no
/// trailing `.0`), matching the JS / Julia / Python bindings; every other
/// finite value keeps serde_json's shortest round-trip float form. Non-finite
/// values fall through to `serialize_f64` (serde_json emits `null`), preserving
/// the pre-existing behavior for a rule the canonical writer otherwise rejects.
pub(crate) fn serialize_canonical_f64<S: serde::Serializer>(
    n: f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match canonical_i64(n) {
        Some(i) => serializer.serialize_i64(i),
        None => serializer.serialize_f64(n),
    }
}

/// The integer a float is written as under §5.5.3.1 rule 1: `Some` when `x`
/// is finite, integral and representable in `i64` (`[-2^63, 2^63)`, both
/// bounds exact in `f64`), `None` otherwise. The one statement of that test;
/// every writer and reader of the rule goes through it.
#[must_use]
pub(crate) fn canonical_i64(x: f64) -> Option<i64> {
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    (x.is_finite() && x.fract() == 0.0 && (-TWO_63..TWO_63).contains(&x)).then_some(x as i64)
}

/// `serialize_with` adapter for [`OverlapClause::eps`]: canonical-number form
/// for a present value (the field is skipped when absent).
fn serialize_canonical_eps<S: serde::Serializer>(
    eps: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match eps {
        Some(n) => serialize_canonical_f64(*n, serializer),
        None => serializer.serialize_none(),
    }
}

/// A JSON value that serializes its numbers in canonical-number form.
pub(super) struct CanonicalJson<'a>(pub(super) &'a serde_json::Value);

impl Serialize for CanonicalJson<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        use serde_json::Value as V;
        match self.0 {
            V::Number(n) if n.is_f64() => {
                serialize_canonical_f64(n.as_f64().unwrap_or(f64::NAN), serializer)
            }
            V::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for x in items {
                    seq.serialize_element(&CanonicalJson(x))?;
                }
                seq.end()
            }
            V::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (k, x) in entries {
                    map.serialize_entry(k, &CanonicalJson(x))?;
                }
                map.end()
            }
            other => other.serialize(serializer),
        }
    }
}

/// One bound of a `makearray` region box (esm-spec §4.3.2).
///
/// Almost always a concrete integer: esm-spec §9.7.6 folds metaparameter bound
/// expressions to integers at LOAD time, so every `regions` entry that reaches
/// an evaluator is an [`RegionBound::Int`], and every consumer here treats a
/// still-symbolic bound the way it treats a malformed region — it refuses the
/// node rather than guessing an extent.
///
/// The [`RegionBound::Expr`] variant exists for the PRE-load form the schema
/// admits (`"regions": [[[2, {"op": "-", "args": ["NLON", 1]}]]]`, whose bound
/// pairs are `MetaparameterExpression`s). Without it the Rust AST could not
/// hold a document the other bindings load unchanged.
///
/// [`RegionBound::Int`] is listed FIRST in this untagged enum so a JSON integer
/// still binds to it (and round-trips as an integer), exactly as before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RegionBound {
    /// A concrete inclusive bound.
    Int(i64),
    /// An unfolded bound expression (a metaparameter reference or arithmetic
    /// over one). Never reaches an evaluator: §9.7.6 folding replaces it with
    /// [`RegionBound::Int`] at load.
    Expr(Expr),
}

impl RegionBound {
    /// The concrete integer value of this bound, or `None` when it is still a
    /// symbolic (unfolded) expression.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            RegionBound::Int(i) => Some(*i),
            RegionBound::Expr(Expr::Integer(i)) => Some(*i),
            RegionBound::Expr(Expr::Number(n)) => canonical_i64(*n),
            RegionBound::Expr(_) => None,
        }
    }
}

impl From<i64> for RegionBound {
    fn from(i: i64) -> Self {
        RegionBound::Int(i)
    }
}

/// The concrete `[lo, hi]` pair of a region dimension, or `None` when either
/// bound is still a symbolic expression. Every extent / bounding-box computation
/// goes through this, so an unfolded bound can never be silently read as `0`.
#[must_use]
pub fn region_bounds(pair: &[RegionBound; 2]) -> Option<[i64; 2]> {
    Some([pair[0].as_i64()?, pair[1].as_i64()?])
}

/// Whether a `makearray` region of integer `[start, stop]` pairs is EMPTY
/// (esm-spec §4.3.2): some axis is the empty spelling `stop == start - 1`.
/// An empty region contributes nothing — no cell, no extent — and its value
/// is never evaluated.
#[must_use]
pub fn region_is_empty(pairs: impl IntoIterator<Item = [i64; 2]>) -> bool {
    pairs.into_iter().any(|[start, stop]| stop < start)
}

/// Which axes of a `makearray` region an array-valued region value covers,
/// from the value's rank and which of the region's axes are singletons
/// (one element) — esm-spec §4.3.2: "an array-valued expression must match
/// the region's shape (excluding singleton dimensions)". A value of the
/// region's rank covers every axis in order; a literal output index of a
/// `faq` counts toward its rank. A value of lower rank covers the region's
/// non-singleton axes in order, and must have one dimension per such axis.
/// The evaluators place a value by this rule (checking extents too), and the
/// lift over horizontal axes (§4.7) reads it at the cell by the same rule.
pub(crate) fn region_value_cover(
    value_rank: usize,
    singleton: &[bool],
) -> Result<smallvec::SmallVec<[bool; 4]>, String> {
    let rank = singleton.len();
    if value_rank == rank {
        return Ok(smallvec::SmallVec::from_elem(true, rank));
    }
    let free = singleton.iter().filter(|&&s| !s).count();
    if value_rank > rank {
        return Err(format!(
            "an array region value of rank {value_rank} fills a region of rank {rank} \
             (§4.3.2: it must match the region's shape, singleton axes excluded)"
        ));
    }
    if value_rank != free {
        return Err(format!(
            "an array region value of rank {value_rank} fills a region of rank {rank} with \
             {free} non-singleton axes (§4.3.2: a value of lower rank covers exactly the \
             region's non-singleton axes)"
        ));
    }
    Ok(singleton.iter().map(|&s| !s).collect())
}

/// [`region_is_empty`] of a region as written: a bound still symbolic is
/// not known empty.
#[must_use]
pub fn makearray_region_is_empty(region: &[[RegionBound; 2]]) -> bool {
    region_is_empty(region.iter().filter_map(region_bounds))
}

/// A `makearray` region that loading refuses (esm-spec §4.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MakearrayRegionDefect {
    /// Axis `axis` has `stop < start - 1`: `makearray_region_inverted`.
    Inverted {
        /// The offending axis.
        axis: usize,
        /// Its start bound.
        start: i64,
        /// Its stop bound.
        stop: i64,
    },
    /// The region is non-empty and starts below position 1 on axis `axis`:
    /// `makearray_region_out_of_range`.
    OutOfRange {
        /// The offending axis.
        axis: usize,
        /// Its start bound.
        start: i64,
    },
}

/// The load-time defect of one `makearray` region, given its `[start, stop]`
/// pairs with `None` for a bound not yet folded (esm-spec §4.3.2). An
/// inverted pair is reported first. Otherwise a region whose pairs are all
/// folded, none empty, with some `start < 1`, is out of range; a region that
/// still has an unfolded pair may yet fold empty, so it is not judged.
#[must_use]
pub fn makearray_region_defect(pairs: &[Option<[i64; 2]>]) -> Option<MakearrayRegionDefect> {
    for (axis, pair) in pairs.iter().enumerate() {
        if let Some([start, stop]) = *pair
            && stop < start - 1
        {
            return Some(MakearrayRegionDefect::Inverted { axis, start, stop });
        }
    }
    let folded = pairs.iter().copied().collect::<Option<Vec<_>>>()?;
    if region_is_empty(folded.iter().copied()) {
        return None;
    }
    folded
        .iter()
        .position(|&[start, _]| start < 1)
        .map(|axis| MakearrayRegionDefect::OutOfRange {
            axis,
            start: folded[axis][0],
        })
}

/// Why [`makearray_extent`] gives a `makearray` no extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MakearrayExtentError {
    /// No regions at all, so no rank.
    NoRegions,
    /// Regions of different ranks.
    RaggedRank,
    /// A bound not yet folded to an integer (§9.7.6).
    Unfolded,
    /// A non-empty region reaching below position 1, where no element is.
    /// Loading refuses this (`makearray_region_out_of_range`); it is
    /// re-checked here for trees that skipped the load-time check.
    BelowOne,
}

impl MakearrayExtentError {
    /// A short phrase naming the defect.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::NoRegions => "no regions",
            Self::RaggedRank => "ragged region rank",
            Self::Unfolded => "unfolded (symbolic) region bound",
            Self::BelowOne => "a non-empty region starts below position 1",
        }
    }
}

/// The extent of an assembled `makearray` along each axis (esm-spec §4.3.2):
/// the array runs over positions `1 ..= extent[d]`, where `extent[d]` is the
/// largest `stop` among the NON-EMPTY regions ([`region_is_empty`]). Positions
/// are absolute, so element `k` along an axis is coordinate `k`; a cell no
/// region covers is 0. When every region is empty the extent is 0 on every
/// axis.
pub fn makearray_extent(
    regions: &[Vec<[RegionBound; 2]>],
) -> Result<Vec<i64>, MakearrayExtentError> {
    let Some(first) = regions.first() else {
        return Err(MakearrayExtentError::NoRegions);
    };
    let ndim = first.len();
    let mut extent = vec![0i64; ndim];
    for region in regions {
        if region.len() != ndim {
            return Err(MakearrayExtentError::RaggedRank);
        }
        let pairs = region
            .iter()
            .map(region_bounds)
            .collect::<Option<Vec<_>>>()
            .ok_or(MakearrayExtentError::Unfolded)?;
        if region_is_empty(pairs.iter().copied()) {
            continue;
        }
        for (d, [start, stop]) in pairs.into_iter().enumerate() {
            if start < 1 {
                return Err(MakearrayExtentError::BelowOne);
            }
            extent[d] = extent[d].max(stop);
        }
    }
    Ok(extent)
}

/// A single `faq` index range (RFC semiring-faq-unified-ir
/// §5.2). A dense inclusive integer interval `[lo, hi]` (the original, and
/// still the most common form), a stepped range `[start, step, stop]`, or a
/// reference to a declared index set.
///
/// Index-set references are resolved to concrete `[lo, hi]` intervals against
/// the document `index_sets` registry, and stepped ranges lowered to the
/// interval of their positions, by [`crate::faq::resolve_aggregate_ranges`]
/// before the evaluator runs, so every static range the evaluator actually
/// iterates is a [`RangeSpec::Interval`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RangeSpec {
    /// Dense inclusive integer interval `[lo, hi]`.
    Interval([i64; 2]),
    /// A stepped range as written, `[start, step, stop]`. The first two
    /// integers are NOT bounds: read it through [`RangeSpec::stepped`], which
    /// says what the symbol takes. Placed right after [`RangeSpec::Interval`]
    /// in this untagged enum: a 2-element array binds to `Interval`, a
    /// 3-element array to this, and neither collides with the object-shaped
    /// variants below. `crate::faq::lower_stepped_ranges` turns one into the
    /// interval of its positions before evaluation.
    Strided([i64; 3]),
    /// Reference to a declared index set by name, optionally ragged/dependent
    /// (`of` names the parent index variables, e.g. the edges *of* cell `i`).
    IndexSetRef {
        /// Key into the model `index_sets` registry.
        from: String,
        /// Parent index variables for a ragged/dependent inner set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<Vec<String>>,
    },
    /// A resolved **ragged** inner range (RFC `semiring-faq-unified-ir` §5.2):
    /// the lower bound is implicitly `1` and the upper bound is the per-parent
    /// length `offsets[of…]`, gathered dynamically per output tuple at eval
    /// time. Produced only by [`crate::faq::resolve_aggregate_ranges`] on
    /// the simulation clone (it bakes the index set's `offsets` backing-factor
    /// name into the range so the evaluator needs no registry); it is never
    /// authored in or serialized back to a file, so it appears **last** in this
    /// untagged enum and existing `[lo,hi]` / `{from}` inputs still parse to
    /// `Interval` / `IndexSetRef` exactly as before.
    RaggedDyn {
        /// Name of the keyed factor giving `|set(of…)|` for each parent tuple.
        offsets: String,
        /// Parent index variables whose bound values address `offsets`.
        of: Vec<String>,
    },
    /// A resolved **derived** (FAQ-materialized) inner range (RFC
    /// `semiring-faq-unified-ir` §5.5): the lower bound is implicitly `1`
    /// and the upper bound is the data-dependent member count its producing FAQ
    /// node materialized, looked up by that node's id (`from_faq`) in the
    /// extents the evaluation is handed. Produced only by [`crate::faq::resolve_aggregate_ranges`]
    /// on the simulation clone (it bakes the producer's id into the range so the
    /// evaluator needs no registry); like [`RangeSpec::RaggedDyn`] it is never
    /// authored in or serialized back to a file, so it appears **last** in this
    /// untagged enum (no authored range carries a `from_faq` field, so existing
    /// `[lo,hi]` / `{from}` inputs still parse to `Interval` / `IndexSetRef`).
    DerivedDyn {
        /// FAQ producer node id whose materialized member count sizes this
        /// contraction at eval time.
        from_faq: String,
    },
    /// A dense interval `[lo, hi]` a bound of which names an operator
    /// parameter: the form a definition's body spells a range whose bounds
    /// its references bind (esm-spec §9.6.4 rule 3: the literal bound at a
    /// reference is part of the instance). Read in a definition body only;
    /// no document position outside one parses to it, and an evaluator never
    /// meets it. Last in this untagged enum, so every other range parses as
    /// before.
    Symbolic([RangeBound; 2]),
}

/// A stepped `faq` range, written `[start, step, stop]` (esm-spec §4.3.1): its
/// symbol takes `start`, `start + step`, … as long as the value has not passed
/// `stop`, so a `stop` the steps do not land on is never taken. A negative
/// step descends. A step of 0 names no sequence.
///
/// The three integers are private so that a stepped range is never read as a
/// pair of bounds: [`Self::unit_interval`] is the only pair whose every
/// integer the symbol takes, and [`Self::hull`] is named for what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SteppedRange {
    start: i64,
    step: i64,
    stop: i64,
}

impl From<[i64; 3]> for SteppedRange {
    /// From the wire order `[start, step, stop]`.
    fn from([start, step, stop]: [i64; 3]) -> Self {
        SteppedRange { start, step, stop }
    }
}

impl From<SteppedRange> for [i64; 3] {
    fn from(r: SteppedRange) -> Self {
        [r.start, r.step, r.stop]
    }
}

impl SteppedRange {
    /// The first value.
    pub fn start(&self) -> i64 {
        self.start
    }

    /// The increment from one value to the next.
    pub fn step(&self) -> i64 {
        self.step
    }

    /// How many values the symbol takes; `None` for a step of 0, or for a
    /// count past `i64`.
    pub fn count(&self) -> Option<i64> {
        if self.step == 0 {
            return None;
        }
        let steps = (i128::from(self.stop) - i128::from(self.start)) / i128::from(self.step);
        let reaches = (self.stop >= self.start) == (self.step > 0) || self.stop == self.start;
        if reaches {
            i64::try_from(steps + 1).ok()
        } else {
            Some(0)
        }
    }

    /// The values the symbol takes, in order; `None` when [`Self::count`] is.
    pub fn values(&self) -> Option<impl Iterator<Item = i64>> {
        let (start, step) = (self.start, self.step);
        // A value never passes `stop`, so `start + k * step` cannot overflow
        // where `k * step` does not; the span is taken in `i128`.
        self.count().map(move |n| {
            (0..n).map(move |k| (i128::from(start) + i128::from(k) * i128::from(step)) as i64)
        })
    }

    /// The smallest and largest value the symbol takes, between which a step
    /// other than ±1 skips integers; `None` for an empty range or a step of 0.
    pub fn hull(&self) -> Option<[i64; 2]> {
        let n = self.count().filter(|&n| n > 0)?;
        let last = (i128::from(self.start) + i128::from(n - 1) * i128::from(self.step)) as i64;
        Some([self.start.min(last), self.start.max(last)])
    }

    /// The interval `[start, stop]` when the step is 1, the one step for which
    /// the two endpoints say what the symbol takes.
    pub fn unit_interval(&self) -> Option<[i64; 2]> {
        (self.step == 1).then_some([self.start, self.stop])
    }
}

/// One bound of a [`RangeSpec::Symbolic`] range: an integer, or the name of
/// a parameter of the enclosing definition.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RangeBound {
    /// An integer bound.
    Int(i64),
    /// A parameter name.
    Name(String),
}

impl RangeSpec {
    /// The concrete `[lo, hi]` bounds if this range is (or has been resolved
    /// to) a dense interval, every integer of which the symbol takes; `None`
    /// for a stepped range (whose endpoints do not say what it takes, see
    /// [`SteppedRange`]), an unresolved index-set reference, or a dynamic
    /// (ragged / derived) range whose upper bound is only known per output
    /// tuple / after the producing FAQ node runs.
    pub fn bounds(&self) -> Option<[i64; 2]> {
        match self {
            RangeSpec::Interval(iv) => Some(*iv),
            RangeSpec::Strided(r) => SteppedRange::from(*r).unit_interval(),
            RangeSpec::IndexSetRef { .. }
            | RangeSpec::RaggedDyn { .. }
            | RangeSpec::DerivedDyn { .. }
            | RangeSpec::Symbolic(_) => None,
        }
    }

    /// This range as a [`SteppedRange`], when it is written with a step other
    /// than 1. A step of 1 is the interval [`Self::bounds`] gives.
    pub fn stepped(&self) -> Option<SteppedRange> {
        match self {
            RangeSpec::Strided(r) => Some(SteppedRange::from(*r)).filter(|r| r.step != 1),
            _ => None,
        }
    }

    /// How many values the symbol of an interval or a stepped range takes, which
    /// is the extent of an output axis over it; `None` where the range does not
    /// say (an index-set reference, a dynamic range).
    pub fn count(&self) -> Option<i64> {
        match self {
            RangeSpec::Interval([lo, hi]) => hi.checked_sub(*lo)?.checked_add(1).map(|n| n.max(0)),
            RangeSpec::Strided(r) => SteppedRange::from(*r).count(),
            _ => None,
        }
    }

    /// The first index the range takes and the step to the next, where it says.
    pub(crate) fn first_and_step(&self) -> Option<(i64, i64)> {
        match self {
            RangeSpec::Interval([lo, _]) => Some((*lo, 1)),
            RangeSpec::Strided([first, step, _]) => Some((*first, *step)),
            RangeSpec::IndexSetRef { of: None, .. } => Some((1, 1)),
            _ => None,
        }
    }

    /// The `(offsets-factor-name, parent-index-names)` pair if this is a
    /// resolved ragged range; `None` otherwise. The evaluator uses this to
    /// compute the dynamic per-output-tuple upper bound `offsets[of…]`.
    pub fn ragged(&self) -> Option<(&str, &[String])> {
        match self {
            RangeSpec::RaggedDyn { offsets, of } => Some((offsets.as_str(), of.as_slice())),
            _ => None,
        }
    }

    /// The FAQ producer node id if this is a resolved derived range; `None`
    /// otherwise. The evaluator uses it to look up the materialized ring's
    /// vertex count (RFC §8.1) as the dynamic upper bound of the contraction.
    pub fn derived(&self) -> Option<&str> {
        match self {
            RangeSpec::DerivedDyn { from_faq } => Some(from_faq.as_str()),
            _ => None,
        }
    }
}

/// One value-equality join clause on a `faq` node (RFC
/// semiring-faq-unified-ir §5.3). `on` lists one or more `[left, right]`
/// key-column pairs; a combined ⊗-product term is contributed only for index
/// combinations whose key columns are equal on **every** listed pair (an inner
/// equi-join). At least one pair is required and each pair is exactly length-2
/// (enforced by the schema). Resolved at build time by
/// [`crate::join::resolve_aggregate_joins`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JoinClause {
    /// The `[left, right]` key-column pairs to equi-join on. Empty when this is
    /// a spatial `overlap` gate clause instead of a value-equality clause.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<[String; 2]>,
    /// A spatial OVERLAP broad-phase gate (CONFORMANCE_SPEC §5.5.6). Mutually
    /// exclusive with `on`. Resolved on the value-invention (raw-JSON) path via
    /// [`crate::value_invention`]; on the dense array evaluator it is a
    /// numerically-inert broad-phase superset (every real overlap survives the
    /// exact narrow-phase `filter`), so join lowering treats it as a no-op.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<OverlapClause>,
    /// The two range symbols this clause's `on` pairs are read at — `[left,
    /// right]` — naming what the pairs themselves cannot when one index set is
    /// drawn by more than one of the node's ranges (a SELF-join;
    /// CONFORMANCE_SPEC §5.5.8 "Two ranges over one index set"). Absent ⇒ the
    /// default side assignment, which resolves a key through its axis and, for
    /// exactly two candidates, reads the left key at the earlier one in
    /// canonical range order.
    ///
    /// These are symbols the node BINDS, not variable references, so — exactly
    /// like [`OverlapClause::sym_src`] / [`OverlapClause::sym_tgt`] —
    /// flattening's dot-namespacing and `variable_map` renaming leave them
    /// alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syms: Option<[String; 2]>,
    /// The build-time resolution of this clause's `on` pairs into the two loop
    /// symbols they gate and the key columns supplying each side's values
    /// (CONFORMANCE_SPEC §5.5.8), attached by
    /// [`crate::join::resolve_aggregate_joins`]. It is what lets the equality
    /// gate DRIVE enumeration — bind the two gated symbols from the match set
    /// instead of testing every tuple of the full product — exactly as
    /// [`OverlapClause::sym_src`] / [`OverlapClause::sym_tgt`] do for the
    /// spatial gate. `None` before resolution, and for a clause whose pairs are
    /// positional no-ops.
    ///
    /// NOT part of the wire form: `#[serde(skip)]` keeps every document's
    /// parse -> emit round trip byte-identical.
    #[serde(skip)]
    pub on_gate: Option<crate::join::OnGate>,
}

/// A spatial overlap join-gate clause (`{ "overlap": { … } }`), the broad-phase
/// alternative to an `on` value-equality clause on a `faq` (CONFORMANCE_SPEC
/// §5.5.6). `src_env`/`tgt_env` name const-array envelope factors (arity 1 rings /
/// 2 point / 4 rectangle); `eps` inflates both envelopes outward before the
/// closed-AABB intersection test. Resolved by [`crate::value_invention`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlapClause {
    /// QUERY-side envelope factor name(s).
    pub src_env: Vec<String>,
    /// INDEXED (cell) side envelope factor name(s).
    pub tgt_env: Vec<String>,
    /// Non-negative outward envelope inflation (default `0.0`). Serialized in
    /// canonical-number form (§5.5.3.1), so an authored `"eps": 0` re-emits as
    /// `0`, not `0.0`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_canonical_eps"
    )]
    pub eps: Option<f64>,
    /// The aggregate symbol for `src_env`'s position axis. The join resolver
    /// sets it while ranges still carry their named index-set references.
    ///
    /// NOT part of the wire form: `#[serde(skip)]` keeps every document's
    /// parse -> emit round trip byte-identical.
    #[serde(skip)]
    pub sym_src: Option<String>,
    /// The aggregate range symbol the `tgt_env` axis runs over. See [`Self::sym_src`].
    #[serde(skip)]
    pub sym_tgt: Option<String>,
}

/// (De)serialize [`ExpressionNode::output_idx`] as a heterogeneous list of
/// index names and integer literals while storing each entry as a `String`.
///
/// On the wire an entry is either a string (`"i"`) or an integer (`1`, a
/// singleton-dimension marker). On deserialize an integer entry is stored as
/// its canonical decimal string; on serialize a stored string that is exactly a
/// canonical `i64` literal is emitted as a JSON integer, everything else as a
/// JSON string. Because symbolic index names are identifiers (never bare
/// decimal integers), this preserves both `["i"] ↔ ["i"]` and `[1] ↔ [1]`
/// byte-for-byte.
mod output_idx_serde {
    use serde::de::Error as _;
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;

    pub(super) fn serialize<S: Serializer>(
        value: &Option<Vec<String>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        // `skip_serializing_if = "Option::is_none"` guarantees `Some` here.
        let items = value
            .as_ref()
            .expect("serialize_with is only reached when the field is Some");
        let mut seq = serializer.serialize_seq(Some(items.len()))?;
        for item in items {
            // A canonical `i64` literal round-trips as an integer; any other
            // string (every real index name) stays a string.
            match item.parse::<i64>() {
                Ok(n) if n.to_string() == *item => seq.serialize_element(&n)?,
                _ => seq.serialize_element(item)?,
            }
        }
        seq.end()
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<String>>, D::Error> {
        let Some(items) = Option::<Vec<Value>>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(items.len());
        for v in items {
            match v {
                Value::String(s) => out.push(s),
                Value::Number(n) if n.is_i64() || n.is_u64() => out.push(n.to_string()),
                other => {
                    return Err(D::Error::custom(format!(
                        "output_idx entries must be an index name (string) or an integer, got {other}"
                    )));
                }
            }
        }
        Ok(Some(out))
    }
}

/// Expression node representing an operator with operands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExpressionNode {
    /// Operator name (e.g., "+", "-", "*", "/", "sin", "cos", etc.)
    pub op: String,

    /// Operand expressions
    pub args: Vec<Expr>,

    /// Differentiation variable (for derivatives)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrt: Option<String>,

    /// Dimensional analysis hint; also names the spatial dimension an open-tier
    /// op (`integral`, a user op) or a `faq` op iterates over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dim: Option<String>,

    /// Integration variable name for the `integral` op (spatial dimension being integrated over).
    /// Serialized under JSON key `var`. Required when op is "integral".
    #[serde(default, rename = "var", skip_serializing_if = "Option::is_none")]
    pub int_var: Option<String>,

    /// Lower integration bound for the `integral` op (any `Expr`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<Box<Expr>>,

    /// Upper integration bound for the `integral` op (any `Expr`). May be the
    /// integration variable itself (a string) for a cumulative/partial integral.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<Box<Expr>>,

    /// Body expression for `faq` nodes (the scalar body evaluated for
    /// each tuple of loop-index values). Out-of-band from `args` because the
    /// serialized schema uses a sidecar `expr` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<Box<Expr>>,

    /// Output index names for `faq` (e.g. `["i", "j"]`).
    ///
    /// Each entry is normally a symbolic index name (string), but the schema
    /// (and the semiring IR) also admits a bare integer literal for a singleton
    /// dimension — property-corpus fixtures carry `output_idx: [1]`. Stored as
    /// `String` so the ~15 evaluator/scope call sites keep their `&[String]`
    /// ergonomics; the [`output_idx_serde`] adaptor round-trips an integer entry
    /// back to a JSON integer (never a stringified `"1"`), so byte identity with
    /// the JS/Julia/Python bindings holds. Symbolic index names are always
    /// identifiers, never bare decimal integers, so the "looks like an integer ⇒
    /// emit as integer" rule cannot misfire on a real name.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "output_idx_serde"
    )]
    pub output_idx: Option<Vec<String>>,

    /// Per-index ranges for `faq`. Each entry is either a dense
    /// inclusive integer interval `[lo, hi]` (the original form) or a reference
    /// to a declared index set, `{ "from": <name>, "of"?: [...] }` (RFC
    /// semiring-faq-unified-ir §5.2). Index-set references are resolved to
    /// concrete intervals against the model `index_sets` registry by
    /// [`crate::faq::resolve_aggregate_ranges`] before evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranges: Option<HashMap<String, RangeSpec>>,

    /// Reduction operator (`"+"`, `"*"`, `"max"`, `"min"`) for `faq`
    /// contractions over indices appearing in `expr` but not `output_idx`.
    /// Names the semiring's ⊕ only; see `semiring` for the full algebra.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce: Option<String>,

    /// Named semiring `(⊕, ⊗)` for `faq` reductions (RFC
    /// semiring-faq-unified-ir §5.1). One of `sum_product` (default),
    /// `max_product`, `min_sum`, `max_sum`, `bool_and_or`. When present it is
    /// authoritative: ⊕ (the `reduce`) and both identities come from the closed
    /// registry table, never the file. Absent ⇒ today's `reduce`-string
    /// behavior (strict superset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semiring: Option<String>,

    /// Value-equality `join` clauses for `faq` (RFC
    /// semiring-faq-unified-ir §5.3). An inner equi-join combining factors by
    /// the value equality of key columns, subsuming ESI `join`. Each clause's
    /// `on` lists `[left, right]` key-column pairs; absent ⇒ factors combine
    /// only by shared index name (positional einsum), exactly as today.
    /// Resolved at build time by [`crate::join::resolve_aggregate_joins`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<Vec<JoinClause>>,

    /// Boolean predicate restricting which index combinations contribute a
    /// ⊗-product term to a `faq` reduction (RFC
    /// semiring-faq-unified-ir §5.3 / §7.2). Combinations for which the
    /// predicate evaluates false contribute the additive identity `0̄` — the
    /// explicit way to express a guarded sum. May reference any index symbol in
    /// scope. Absent ⇒ every combination contributes (today's behavior).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Box<Expr>>,

    /// Per-region per-dimension inclusive range lists for `makearray`.
    ///
    /// A bound is normally a concrete integer; the schema also admits an
    /// unfolded metaparameter bound EXPRESSION, which is why the element type
    /// is [`RegionBound`] rather than `i64` — see that type's docs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regions: Option<Vec<Vec<[RegionBound; 2]>>>,

    /// Per-region value expressions for `makearray`. Later regions overwrite
    /// earlier regions at overlapping positions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<Expr>>,

    /// Target shape for `reshape`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<Vec<i64>>,

    /// Permutation for `transpose` (defaults to reverse-axis for 2-D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perm: Option<Vec<i64>>,

    /// Concatenation axis for `concat` (0-indexed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<i64>,

    /// Elementwise operator name for `broadcast` (serialized as `fn`).
    #[serde(default, rename = "fn", skip_serializing_if = "Option::is_none")]
    pub broadcast_fn: Option<String>,

    /// For the `apply_expression_template` op (esm-spec §9.6): the name of the
    /// template to apply. Also used by the `enum` op (§4.5) when authors prefer
    /// a named-form `name`/symbol pair, though the canonical encoding for
    /// `enum` is positional `args`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// For the `const` op: inline literal value (any JSON number, integer,
    /// or nested array thereof). `args` MUST be empty when this is set.
    /// A numeric array is held dense ([`ConstValue`]); every form is written
    /// in canonical-number form (§5.5.3.1): every integral number that fits
    /// `i64`, at any depth, is written as an integer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<super::ConstValue>,

    /// For the `const` op (esm 1.2.0): the declared unit `value` is in. A
    /// unit-bearing constant has that dimension and exact scale in dimensional
    /// analysis (esm-spec §4.8.5); legal on no other op.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<String>,

    /// Stable node id for value-invention (M3 / RFC semiring-faq-unified-ir
    /// §5.2). A node that produces a data-dependent index set — a `distinct`
    /// aggregate — carries an `id`, and an `index_sets` entry with
    /// `kind:"derived"` references it via `from_faq`. Preserved through
    /// canonicalization so the producer↔derived-set linkage survives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    /// For the `apply_expression_template` op (esm-spec §9.7): template
    /// parameter → argument-expression map. Keys are the template's formal
    /// parameter names; values are the bound expressions substituted at
    /// instantiation. Rendered in sorted-key order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bindings: Option<HashMap<String, Expr>>,

    /// For the `faq` op: when `true`, contract over distinct key values
    /// only (RFC semiring-faq-unified-ir §5.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distinct: Option<bool>,

    /// For the `faq` op: grouping-key expression (RFC
    /// semiring-faq-unified-ir §5.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Box<Expr>>,

    /// Optional AUTHOR assertion on this node's cadence class — one of
    /// `"const"`, `"discrete"`, `"continuous"` (RFC semiring-faq-unified-ir
    /// §6.1; CONFORMANCE_SPEC.md §5.7.6 rule 3).
    ///
    /// A diagnostic/test hook only: it changes no semantics. The
    /// dependency-partition pass DERIVES every node's class from the
    /// data-dependency DAG and, where this is present, errors if the derived
    /// class disagrees. The pass only READS it — nothing consumes or rewrites
    /// it — so it is authored content that must survive parse → emit, exactly
    /// as it already does in the Go and TypeScript bindings. Dropping it
    /// silently disarmed the assertion guarding the whole §5.7 contract on any
    /// document this binding re-emitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_cadence: Option<String>,

    /// Named scalar attributes for an OPEN rewrite-target op (esm-spec §4.2).
    ///
    /// Mirrors the role of the fixed `dim`/`side`/`wrt`/`var` slots core ops
    /// use, but is open: a custom op (e.g. `godunov_hamiltonian`) carries its
    /// scheme parameters here, and in a rewrite rule's `match` an
    /// `attrs.<key>` whose value is a bare param name binds that param to the
    /// matched literal (esm-spec §9.6.1). Evaluable-core ops MUST NOT use
    /// `attrs`, so it never appears on a lowered tree — but it is authored
    /// content on the pre-lowering tree and must round-trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attrs: Option<serde_json::Value>,

    /// Load provenance, never on the wire: the name of the template whose
    /// `apply_expression_template` expansion this node is the root of, set
    /// when the load expands a component's references. The elementwise lift
    /// (esm-spec §9.6.11, [`crate::elementwise_lift`]) applies only to such a
    /// node, so a shaped read an author wrote by hand is never lifted. Read
    /// from a private key the schema refuses in an authored document
    /// ([`crate::lower_expression_templates::TEMPLATE_ORIGIN_KEY`]).
    #[serde(default, rename = "__esm_template_origin", skip_serializing)]
    pub template_origin: Option<String>,

    /// Flatten provenance, never on the wire: how many of the calls around
    /// this node that flattening wrote out as their expansions
    /// ([`Self::template_origin`]) it is the root of an argument of, the
    /// innermost first; more than one where a definition passes its own
    /// argument on. The elementwise lift reads an array a call was given and
    /// one its definition computes differently, and the expansion alone does
    /// not tell them apart. Some(0) marks an argument supplied by a
    /// definition to another call in the same root expansion.
    #[serde(skip)]
    pub template_argument: Option<usize>,
}

// ───────────────────────────────────────────────────────────────────────────
// ExpressionNode child-`Expr` field spec — SINGLE SOURCE OF TRUTH.
//
// Every child-`Expr`-bearing field of `ExpressionNode` is declared exactly once,
// in traversal order, by the `expr_children! { … }` invocation below. From that
// one ordered spec we generate the typed walkers (`for_each_child` /
// `for_each_child_mut` / `any_child` / `map_children`). Adding a child field is
// a one-line spec edit that updates every walker at once.
//
// Traversal order is CONTRACT (other crates depend on it): args, lower, upper,
// expr, filter, values, key, bindings (sorted key).

/// Per-walker, per-shape code fragments. Each `expr_children!`-generated method
/// body is a repetition of one of these over the ordered spec, so the four
/// walkers cannot disagree about which fields carry children or in what order.
///
/// The node receiver is threaded through as a `:tt` (matches the `self`
/// keyword), and the visitor / rebuild target as `:ident`, so both keep the
/// generated method's hygiene context.
macro_rules! expr_child_visit {
    // for_each_child: immutable; maps visited in sorted-key order.
    (@each array, $node:tt, $f:ident, $field:ident) => {
        for a in &$node.$field {
            $f(a);
        }
    };
    (@each opt_array, $node:tt, $f:ident, $field:ident) => {
        if let Some(vs) = &$node.$field {
            for v in vs {
                $f(v);
            }
        }
    };
    (@each scalar, $node:tt, $f:ident, $field:ident) => {
        if let Some(e) = $node.$field.as_deref() {
            $f(e);
        }
    };
    (@each map, $node:tt, $f:ident, $field:ident) => {
        if let Some(m) = &$node.$field {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                $f(&m[k]);
            }
        }
    };

    // for_each_child_keyed: as for_each_child, with each child's JSON-pointer
    // suffix relative to the node (`args/0`, `expr`, `bindings/<key>`).
    (@keyed array, $node:tt, $f:ident, $field:ident) => {
        for (i, a) in $node.$field.iter().enumerate() {
            $f(format!(concat!(stringify!($field), "/{}"), i), a);
        }
    };
    (@keyed opt_array, $node:tt, $f:ident, $field:ident) => {
        if let Some(vs) = &$node.$field {
            for (i, v) in vs.iter().enumerate() {
                $f(format!(concat!(stringify!($field), "/{}"), i), v);
            }
        }
    };
    (@keyed scalar, $node:tt, $f:ident, $field:ident) => {
        if let Some(e) = $node.$field.as_deref() {
            $f(stringify!($field).to_string(), e);
        }
    };
    (@keyed map, $node:tt, $f:ident, $field:ident) => {
        if let Some(m) = &$node.$field {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                let token = $crate::json_visit::pointer_token(k);
                $f(format!(concat!(stringify!($field), "/{}"), token), &m[k]);
            }
        }
    };

    // for_each_child_mut: mutable; maps visited in sorted-key order.
    (@each_mut array, $node:tt, $f:ident, $field:ident) => {
        for a in &mut $node.$field {
            $f(a);
        }
    };
    (@each_mut opt_array, $node:tt, $f:ident, $field:ident) => {
        if let Some(vs) = &mut $node.$field {
            for v in vs {
                $f(v);
            }
        }
    };
    (@each_mut scalar, $node:tt, $f:ident, $field:ident) => {
        if let Some(e) = $node.$field.as_deref_mut() {
            $f(e);
        }
    };
    (@each_mut map, $node:tt, $f:ident, $field:ident) => {
        if let Some(m) = &mut $node.$field {
            let mut keys: Vec<String> = m.keys().cloned().collect();
            keys.sort();
            for k in keys {
                if let Some(v) = m.get_mut(&k) {
                    $f(v);
                }
            }
        }
    };

    // The raw JSON walker preserves authored wire fields while visiting the
    // same expression children before the node is deserialized.
    (@json array, $node:ident, $f:ident, $field:ident) => {
        if let Some(items) = $node.get_mut(stringify!($field)).and_then(serde_json::Value::as_array_mut) {
            items.iter_mut().for_each(&mut *$f);
        }
    };
    (@json opt_array, $node:ident, $f:ident, $field:ident) => {
        expr_child_visit!(@json array, $node, $f, $field);
    };
    (@json scalar, $node:ident, $f:ident, $field:ident) => {
        if let Some(child) = $node.get_mut(stringify!($field)) {
            $f(child);
        }
    };
    (@json map, $node:ident, $f:ident, $field:ident) => {
        if let Some(children) = $node.get_mut(stringify!($field)).and_then(serde_json::Value::as_object_mut) {
            children.values_mut().for_each(&mut *$f);
        }
    };

    // any_child: a short-circuiting bool per field (the OR result is
    // order-independent, so maps need not be sorted here).
    (@any array, $node:tt, $f:ident, $field:ident) => {
        $node.$field.iter().any(&mut *$f)
    };
    (@any opt_array, $node:tt, $f:ident, $field:ident) => {
        $node
            .$field
            .as_ref()
            .is_some_and(|vs| vs.iter().any(&mut *$f))
    };
    (@any scalar, $node:tt, $f:ident, $field:ident) => {
        $node.$field.as_deref().is_some_and(|e| $f(e))
    };
    (@any map, $node:tt, $f:ident, $field:ident) => {
        $node
            .$field
            .as_ref()
            .is_some_and(|m| m.values().any(&mut *$f))
    };

    // map_children: rebuild each child field onto `$out` (maps not reordered —
    // a rebuilt `HashMap`'s iteration order is irrelevant).
    (@map array, $node:tt, $out:ident, $f:ident, $field:ident) => {
        $out.$field = $node.$field.iter().map(&mut *$f).collect();
    };
    (@map opt_array, $node:tt, $out:ident, $f:ident, $field:ident) => {
        $out.$field = $node
            .$field
            .as_ref()
            .map(|vs| vs.iter().map(&mut *$f).collect());
    };
    (@map scalar, $node:tt, $out:ident, $f:ident, $field:ident) => {
        $out.$field = $node.$field.as_deref().map(|e| Box::new($f(e)));
    };
    (@map map, $node:tt, $out:ident, $f:ident, $field:ident) => {
        $out.$field = $node
            .$field
            .as_ref()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), $f(v))).collect());
    };
}

/// Declare the ordered child-field spec once; expand it into the four
/// `ExpressionNode` walkers.
macro_rules! expr_children {
    ($( $field:ident : $shape:ident ),* $(,)?) => {
        impl ExpressionNode {
            /// Visit every expression-bearing child of this node, in the
            /// contractual order: `args` first, then the scalar sidecars `lower`,
            /// `upper`, `expr`, `filter`, then `values`, then `key`, then
            /// `bindings` entries sorted by key.
            ///
            /// This is the ONE canonical definition of which fields carry child
            /// `Expr`s. Every AST traversal in this crate must go through this
            /// family (or [`Self::map_children`] / [`Self::any_child`] /
            /// [`Self::try_for_each_child`]) rather
            /// than enumerating fields by hand — hand-rolled walkers historically
            /// each covered a different subset and missed variables hidden in
            /// aggregate bodies, `filter` predicates, integral bounds,
            /// aggregate `key`s, or template `bindings`.
            ///
            /// Note: this enumerates children only. `output_idx`, `ranges` and
            /// `int_var` *bind* index symbols for the node's body;
            /// callers that resolve variable names decide how to treat them.
            pub fn for_each_child<'a>(&'a self, f: &mut impl FnMut(&'a Expr)) {
                $( expr_child_visit!(@each $shape, self, f, $field); )*
            }

            /// [`Self::for_each_child`], also handing `f` each child's
            /// JSON-pointer suffix relative to this node (`args/0`, `expr`,
            /// `bindings/<key>`), for a diagnostic that names the child's
            /// own position.
            pub(crate) fn for_each_child_keyed<'a>(&'a self, f: &mut impl FnMut(String, &'a Expr)) {
                $( expr_child_visit!(@keyed $shape, self, f, $field); )*
            }

            /// Mutable variant of [`Self::for_each_child`], visiting the same
            /// field set in the same deterministic order.
            pub fn for_each_child_mut(&mut self, f: &mut impl FnMut(&mut Expr)) {
                $( expr_child_visit!(@each_mut $shape, self, f, $field); )*
            }

            /// Visit the same expression children in the operator's raw wire object.
            pub(crate) fn for_each_raw_child_mut(
                node: &mut serde_json::Map<String, serde_json::Value>,
                f: &mut impl FnMut(&mut serde_json::Value),
            ) {
                $( expr_child_visit!(@json $shape, node, f, $field); )*
            }

            /// Short-circuiting predicate over the same child set as
            /// [`Self::for_each_child`]: true iff `f` returns true for any
            /// expression-bearing child.
            pub fn any_child(&self, f: &mut impl FnMut(&Expr) -> bool) -> bool {
                $( if expr_child_visit!(@any $shape, self, f, $field) { return true; } )*
                false
            }

            /// Rebuild this node with `f` applied to every expression-bearing
            /// child (the [`Self::for_each_child`] field set), preserving ALL
            /// other fields by cloning.
            ///
            /// This is the safe replacement for the
            /// `ExpressionNode { op, args, ..Default::default() }` rebuild
            /// pattern, which silently drops sidecar fields (`expr`, `filter`,
            /// `values`, `regions`, `ranges`, …) and corrupts array / integral
            /// nodes — see the corruption note on `crate::flatten`'s
            /// variable substitution.
            pub fn map_children(&self, f: &mut impl FnMut(&Expr) -> Expr) -> ExpressionNode {
                let mut out = self.clone();
                $( expr_child_visit!(@map $shape, self, out, f, $field); )*
                out
            }
        }
    };
}

// The single ordered child-field spec. Order here IS the `for_each_child`
// traversal order (contract); the shape token drives both the walker code and
// the JSON-key bucket.
expr_children! {
    args: array,
    lower: scalar,
    upper: scalar,
    expr: scalar,
    filter: scalar,
    values: opt_array,
    key: scalar,
    bindings: map,
}

impl ExpressionNode {
    /// Error-propagating [`Self::for_each_child`]: visits the same child set
    /// in the same contractual order and returns the FIRST error `f` raises
    /// (later children are not passed to `f`).
    ///
    /// Defined in terms of `for_each_child` itself, so the two can never
    /// disagree about which fields carry children. This is the walker for the
    /// recursive "check every child, fail on the first offender" passes that
    /// previously hand-captured the first error in a closure at each call
    /// site.
    pub fn try_for_each_child<'a, E>(
        &'a self,
        f: &mut impl FnMut(&'a Expr) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut first_err: Option<E> = None;
        self.for_each_child(&mut |child| {
            if first_err.is_none()
                && let Err(e) = f(child)
            {
                first_err = Some(e);
            }
        });
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Mutable [`Self::try_for_each_child`], defined in terms of
    /// [`Self::for_each_child_mut`] the same way. Children after the first
    /// error are not passed to `f`, so they are left unmodified.
    pub fn try_for_each_child_mut<E>(
        &mut self,
        f: &mut impl FnMut(&mut Expr) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut first_err: Option<E> = None;
        self.for_each_child_mut(&mut |child| {
            if first_err.is_none()
                && let Err(e) = f(child)
            {
                first_err = Some(e);
            }
        });
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Pins the JSON-token → [`Expr`] variant mapping that the hand-written
/// `Deserialize` impl performs, INCLUDING the corner cases where it has to
/// reproduce a decision the old `#[serde(untagged)]` derive reached only by
/// trying variants in order. A hand-written impl that silently widened or
/// narrowed what parses is the one real hazard of dropping the derive, so each
/// case below states which untagged behavior it is standing in for.
#[cfg(test)]
mod expr_deserialize_token_mapping_tests {
    use super::*;

    fn parse(src: &str) -> Result<Expr, serde_json::Error> {
        serde_json::from_str::<Expr>(src)
    }

    /// The same document routed through `serde_json::Value` — the shape the
    /// LOADER actually uses (`load_with_options` ends in a `from_value`) —
    /// must land on the same variant as parsing the text directly.
    fn parse_via_value(src: &str) -> Result<Expr, serde_json::Error> {
        let v: serde_json::Value = serde_json::from_str(src).expect("fixture is JSON");
        serde_json::from_value::<Expr>(v)
    }

    #[test]
    fn const_value_writes_in_canonical_number_form() {
        // §5.5.3.1 rule 1: every integral number of a `const` node's `value`,
        // at any depth, is written as an integer, as Julia writes it, so both
        // bindings write the same bytes. Parsed and built nodes alike.
        for parse in [parse, parse_via_value] {
            let e = parse(
                r#"{"op": "const", "args": [], "value": [[100.0, 0.5, 2], [-0.0, 1e3, 1.0e300]]}"#,
            )
            .unwrap();
            assert_eq!(
                serde_json::to_string(&e).unwrap(),
                r#"{"op":"const","args":[],"value":[[100,0.5,2],[0,1000,1e+300]]}"#
            );
            // Memory keeps what was parsed: only the output is canonical.
            let Expr::Operator(node) = &e else { panic!() };
            let held = node.value.as_ref().unwrap().to_json();
            assert!(held[0][0].is_f64() && held[0][2].is_i64());
            // A dense payload (all floats, or all integers) writes the same.
            for (src, want) in [
                ("[[100.0, 0.5], [-0.0, 1.0e300]]", "[[100,0.5],[0,1e+300]]"),
                (
                    "[[1, -2], [3, 9007199254740992]]",
                    "[[1,-2],[3,9007199254740992]]",
                ),
            ] {
                let e =
                    parse(&format!(r#"{{"op": "const", "args": [], "value": {src}}}"#)).unwrap();
                let Expr::Operator(node) = &e else { panic!() };
                assert!(node.value.as_ref().unwrap().as_dense().is_some(), "{src}");
                assert_eq!(
                    serde_json::to_string(&e).unwrap(),
                    format!(r#"{{"op":"const","args":[],"value":{want}}}"#)
                );
            }
            let scalar = parse(r#"{"op": "const", "args": [], "value": 4.0}"#).unwrap();
            assert_eq!(
                serde_json::to_value(&scalar).unwrap()["value"],
                serde_json::json!(4)
            );
            let text = parse(r#"{"op": "const", "args": [], "value": "NO2"}"#).unwrap();
            assert_eq!(
                serde_json::to_value(&text).unwrap()["value"],
                serde_json::json!("NO2")
            );
            // A `bc` value may be an expression object; its numbers too.
            let bc =
                parse(r#"{"op": "bc", "args": ["u"], "value": {"op": "*", "args": [2.0, "k"]}}"#)
                    .unwrap();
            assert_eq!(
                serde_json::to_value(&bc).unwrap()["value"],
                serde_json::json!({"op": "*", "args": [2, "k"]})
            );
        }
        // Built in code (holding `f64`s): same bytes.
        let built = Expr::operator(ExpressionNode {
            op: "const".to_string(),
            value: Some(serde_json::json!([100.0, 0.5]).into()),
            ..Default::default()
        });
        assert_eq!(
            serde_json::to_string(&built).unwrap(),
            r#"{"op":"const","args":[],"value":[100,0.5]}"#
        );
    }

    #[test]
    fn canonical_i64_is_the_int64_range_exactly() {
        assert_eq!(canonical_i64(100.0), Some(100));
        assert_eq!(canonical_i64(-0.0), Some(0));
        assert_eq!(canonical_i64(0.5), None);
        assert_eq!(canonical_i64(f64::NAN), None);
        assert_eq!(canonical_i64(f64::INFINITY), None);
        // -2^63 is `i64::MIN`; 2^63 is one past `i64::MAX`.
        assert_eq!(canonical_i64(-9_223_372_036_854_775_808.0), Some(i64::MIN));
        assert_eq!(canonical_i64(9_223_372_036_854_775_808.0), None);
    }

    #[test]
    fn integer_tokens_bind_to_integer_and_float_tokens_to_number() {
        // Untagged tried `Integer(i64)` first; `deserialize_integer` accepts
        // only Content's integer variants, so a float token fell through to
        // `Number`. §5.4.6 round-trip parse rule.
        for (src, want) in [
            ("0", Expr::Integer(0)),
            ("-7", Expr::Integer(-7)),
            ("9223372036854775807", Expr::Integer(i64::MAX)),
            ("-9223372036854775808", Expr::Integer(i64::MIN)),
            ("0.0", Expr::Number(0.0)),
            ("9.0", Expr::Number(9.0)),
            ("1e3", Expr::Number(1e3)),
            ("-104.52369275835723", Expr::Number(-104.52369275835723)),
        ] {
            assert_eq!(parse(src).expect(src), want, "from_str {src}");
            assert_eq!(parse_via_value(src).expect(src), want, "from_value {src}");
        }
    }

    #[test]
    fn unsigned_tokens_above_i64_max_become_number() {
        // Untagged: `i64`'s visitor rejects `visit_u64` past `i64::MAX`, so the
        // `Number(f64)` variant took it (its `deserialize_float` forwards
        // `Content::U64` to `visit_u64`, which `f64` accepts).
        let src = "9223372036854775808";
        let want = Expr::Number(9223372036854775808u64 as f64);
        assert_eq!(parse(src).expect(src), want);
        assert_eq!(parse_via_value(src).expect(src), want);
    }

    #[test]
    fn string_tokens_bind_to_variable() {
        assert_eq!(parse(r#""theta""#).unwrap(), Expr::Variable("theta".into()));
        assert_eq!(
            parse_via_value(r#""theta""#).unwrap(),
            Expr::Variable("theta".into())
        );
        // A numeric-looking STRING is still a variable reference, never a
        // number: `Integer` / `Number` reject `Content::Str`.
        assert_eq!(parse(r#""12""#).unwrap(), Expr::Variable("12".into()));
    }

    #[test]
    fn objects_bind_to_operator_nodes() {
        let src = r#"{"op":"+","args":[1,2.5,"x"]}"#;
        let Expr::Operator(node) = parse(src).expect(src) else {
            panic!("expected an operator node");
        };
        assert_eq!(node.op, "+");
        assert_eq!(
            node.args,
            vec![
                Expr::Integer(1),
                Expr::Number(2.5),
                Expr::Variable("x".into())
            ]
        );
        assert_eq!(parse_via_value(src).expect(src), Expr::Operator(node));
    }

    #[test]
    fn non_expression_tokens_are_rejected() {
        // Untagged rejected these too (no variant matched) — only the message
        // wording changes. `[1,2]` is a SHORT positional array: it stands in
        // for the seq case, which `ExpressionNode`'s derived `visit_seq`
        // rejects for want of the remaining fields, exactly as it did when
        // `ContentDeserializer::deserialize_struct` fed it a `Content::Seq`.
        // `{"op":"x"}` covers the required-field rule: `ExpressionNode::args`
        // carries no `#[serde(default)]`, so an operator node without `args`
        // is rejected here exactly as it was under the derive.
        for src in [
            "null",
            "true",
            "false",
            "[]",
            "[1,2]",
            "{}",
            r#"{"op":"x"}"#,
        ] {
            assert!(parse(src).is_err(), "{src} must not parse as an Expr");
            assert!(
                parse_via_value(src).is_err(),
                "{src} must not parse as an Expr via Value"
            );
        }
    }

    #[test]
    fn nested_expressions_recurse_through_every_child_slot() {
        // The nesting is the whole reason the untagged derive was expensive
        // (each level re-buffered its own subtree); make sure the streaming
        // impl still reaches children in `args`, the scalar slots, and the
        // map slot.
        let src = r#"{
            "op":"faq","args":[],"output_idx":["i"],
            "expr":{"op":"*","args":[{"op":"-","args":["a",1]},2.0]},
            "filter":{"op":">","args":["i",0]},
            "bindings":{"z":{"op":"+","args":["b",3]}}
        }"#;
        let Expr::Operator(node) = parse(src).expect("nested fixture parses") else {
            panic!("expected an operator node");
        };
        let Some(Expr::Operator(inner)) = node.expr.as_deref() else {
            panic!("expr slot must hold an operator node");
        };
        assert_eq!(inner.op, "*");
        assert_eq!(inner.args[1], Expr::Number(2.0));
        let Expr::Operator(lhs) = &inner.args[0] else {
            panic!("nested arg must be an operator node");
        };
        assert_eq!(lhs.args, vec![Expr::Variable("a".into()), Expr::Integer(1)]);
        assert!(node.filter.is_some());
        assert!(node.bindings.as_ref().is_some_and(|m| m.contains_key("z")));
    }

    #[test]
    fn parse_emit_round_trip_is_byte_identical() {
        // The `Serialize` half is unchanged, but the round trip is what the
        // AST byte-identity conformance actually pins, so guard the pair.
        for src in [
            r#"{"op":"+","args":[1,"x"]}"#,
            r#"{"op":"/","args":[{"op":"sin","args":["t"]},2.5]}"#,
        ] {
            let expr = parse(src).expect(src);
            assert_eq!(serde_json::to_string(&expr).unwrap(), src);
        }
    }
}

#[cfg(test)]
mod expr_child_spec_tests {
    use super::*;

    /// Drift guard: `for_each_child` visits exactly one child per
    /// child-bearing field, in the CONTRACTUAL order (args, lower, upper, expr,
    /// filter, values, key, bindings sorted). `any_child` and
    /// `map_children` agree on the same set. Adding a child-bearing field without
    /// wiring it into the spec changes the visited sequence and fails here.
    #[test]
    fn walkers_cover_all_child_fields_in_contract_order() {
        let mut node = ExpressionNode {
            op: "probe".into(),
            args: vec![Expr::Variable("args0".into())],
            lower: Some(Box::new(Expr::Variable("lower".into()))),
            upper: Some(Box::new(Expr::Variable("upper".into()))),
            expr: Some(Box::new(Expr::Variable("expr".into()))),
            filter: Some(Box::new(Expr::Variable("filter".into()))),
            values: Some(vec![Expr::Variable("values0".into())]),
            key: Some(Box::new(Expr::Variable("key".into()))),
            ..Default::default()
        };
        let mut bindings = HashMap::new();
        bindings.insert("z_bind".to_string(), Expr::Variable("bind_z".into()));
        bindings.insert("a_bind".to_string(), Expr::Variable("bind_a".into()));
        node.bindings = Some(bindings);

        let mut seen = Vec::new();
        node.for_each_child(&mut |c| {
            if let Expr::Variable(v) = c {
                seen.push(v.clone());
            }
        });
        assert_eq!(
            seen,
            vec![
                "args0", "lower", "upper", "expr", "filter", "values0", "key", "bind_a",
                "bind_z", // bindings: sorted by key
            ]
        );

        // for_each_child_mut visits the same set (touch each, then re-read).
        let mut count_mut = 0usize;
        node.for_each_child_mut(&mut |_c| count_mut += 1);
        assert_eq!(count_mut, seen.len());

        // any_child membership matches; map_children preserves every child.
        assert!(node.any_child(&mut |c| matches!(c, Expr::Variable(v) if v == "filter")));
        assert!(node.any_child(&mut |c| matches!(c, Expr::Variable(v) if v == "bind_z")));
        assert!(!node.any_child(&mut |c| matches!(c, Expr::Variable(v) if v == "absent")));

        let rebuilt = node.map_children(&mut |c| c.clone());
        let mut seen_rebuilt = Vec::new();
        rebuilt.for_each_child(&mut |c| {
            if let Expr::Variable(v) = c {
                seen_rebuilt.push(v.clone());
            }
        });
        assert_eq!(seen, seen_rebuilt);

        // try_for_each_child: same sequence on Ok; the first Err propagates
        // and later children are not visited. Same for the mutable variant.
        let mut seen_try = Vec::new();
        let ok: Result<(), ()> = node.try_for_each_child(&mut |c| {
            if let Expr::Variable(v) = c {
                seen_try.push(v.clone());
            }
            Ok(())
        });
        assert_eq!(ok, Ok(()));
        assert_eq!(seen, seen_try);

        let mut before_err = Vec::new();
        let failed = node.try_for_each_child(&mut |c| {
            if let Expr::Variable(v) = c {
                before_err.push(v.clone());
                if v == "expr" {
                    return Err(format!("stopped at {v}"));
                }
            }
            Ok(())
        });
        assert_eq!(failed, Err("stopped at expr".to_string()));
        assert_eq!(before_err, vec!["args0", "lower", "upper", "expr"]);

        let mut count_try_mut = 0usize;
        let failed_mut: Result<(), ()> = node.try_for_each_child_mut(&mut |_c| {
            count_try_mut += 1;
            if count_try_mut == 2 { Err(()) } else { Ok(()) }
        });
        assert_eq!(failed_mut, Err(()));
        assert_eq!(count_try_mut, 2);
    }
}
