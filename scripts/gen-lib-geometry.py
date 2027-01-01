#!/usr/bin/env python3
"""Generate lib/geometry.esm, the pure-AST convex overlap-area templates
(esm-spec §8.6.1, §9.7.1).

Three public match-less templates give the overlap area of two convex polygons:

    overlap_area_planar(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)
    overlap_area_spherical(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)
    lonlat_to_unit(ring, cell, vert, comp)

Each operand is cell `cell` of a ring stack (`[cells, nv, 2]` x-y on the plane,
`[cells, nv, 3]` unit vectors on the sphere) with `nv` vertex slots, an integer
used as a `faq` `ranges` bound (esm-spec §9.6.1).

By Green's theorem the overlap is the sum over every edge of each polygon of its
boundary contribution restricted to the part inside the other polygon, which for
convex cells is one chord-parameter interval [t0, t1]. Its length is

    [end vertex inside] + sum over the other polygon's edges of (+t | -t | 0),

+t where the edge leaves through the other edge at parameter t, -t where it
enters, 0 where the two edges do not cross. A crossing ends a piece of an edge of
each polygon, decided by the same four tests, so the crossing terms of both
polygons are one sum over the pairs of their edges.

Ties. Which vertices are inside and which edges cross (the combinatorial
structure of the overlap) is decided for ring A and ring B moved by one small
displacement common to all its vertices; the parameters t are those of the
rings as given. The displacement is far above rounding and far below any cell
size, so no test is a tie, and because all the tests are about one pair of
polygons they agree with each other: the edge pieces close up into the boundary
of one region. The sum is then, for that structure, an analytic function of the
coordinates whose value is the overlap area and whose derivative is the
derivative of the area wherever the area has one; where it has none (edges
collinear over a length), it is the derivative for the displaced side. Snapping
each test to zero on its own instead gives the same areas but loses the motion
of a crossing at a vertex from the derivative.

Each step is written once, as a helper template (prefix `geo_`), and called by
reference (`apply_operator`, esm-spec §9.7.3):

    geo_next(v, n)                     the next vertex slot, cyclic
    geo_in2                            1 inside, 0 outside one half-plane, displaced
    geo_in3_a / _b                     the same on the sphere, of a vertex of ring A / ring B
    geo_sign(x)                        +1 when x >= 0, else -1 (orientation)
    geo_pair2 / geo_pair3              what one pair of edges adds, for both polygons
    geo_vos(t, ...)                    the Van Oosterom-Strackee term of a spherical
                                       edge's prefix up to chord parameter t
    geo_edge3(t, ...)                  geo_vos of a spherical edge about the vertex o
    <template>_fan_a / _fan_b          a ring's orientation fan sum (the faq keeps
                                       the public template's loop symbol)
    overlap_area_planar_scale_a / _b   a ring's largest vertex L1 norm

The loop symbols (`k_<template>_<n>`) and every `faq` stay in the public bodies,
so expanding every reference gives exactly the tree a fully inlined body would.
`--check` also verifies that the expanded public bodies equal `--inline` output.

Usage:
    scripts/gen-lib-geometry.py            # write lib/geometry.esm
    scripts/gen-lib-geometry.py --check    # exit 1 if lib/geometry.esm is stale
    scripts/gen-lib-geometry.py --inline OUT.esm   # the fully inlined library
Then `scripts/sync-lib.sh` mirrors it into docs/static/lib/.
"""

import copy
import json
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "lib" / "geometry.esm"

DEG2RAD = 0.017453292519943295  # binary64 pi/180, the constant math.radians / deg2rad / S2 use
# The displacement of ring B that decides ties (see above). Its direction is a
# generic constant: no edge of a practical mesh is parallel to it (planar), and
# no edge's great circle contains it (spherical).
SHIFT = 1e-13  # planar: times the largest vertex L1 norm; spherical: absolute
SHIFT_SLOPE = 0.7310585786300049  # planar direction (1, SHIFT_SLOPE)
SHIFT_DIR3 = (0.5736, 0.6281, 0.5259)  # spherical direction

INLINE = False  # set by --inline: helpers are expanded in place instead of referenced


def op(name, *args, **fields):
    node = {"op": name, "args": list(args)}
    node.update(fields)
    return node


def add(*a):
    return op("+", *a)


def sub(a, b):
    return op("-", a, b)


def mul(*a):
    return op("*", *a)


def div(a, b):
    return op("/", a, b)


def neg(a):
    return op("-", a)


def ifelse(c, a, b):
    return op("ifelse", c, a, b)


def absn(a):
    return op("abs", a)


def faq(sym, n, body, reduce, arrays):
    return {
        "op": "faq",
        "args": list(arrays),
        "output_idx": [],
        "reduce": reduce,
        "ranges": {sym: [1, n]},
        "expr": body,
    }


# --------------------------------------------------------------------------- helpers

HELPERS = {}  # name -> (params, body builder, description)


def helper(name, params, description):
    """Register `fn(*params)` as the body of match-less template `name`; calling the
    returned function gives an `apply_operator` reference (or, under
    --inline, the body with the arguments substituted)."""

    def wrap(fn):
        HELPERS[name] = (params, fn, description)

        def call(*args):
            assert len(args) == len(params), name
            if INLINE:
                return fn(*args)
            return {
                "op": "apply_operator",
                "args": [],
                "name": name,
                "bindings": dict(zip(params, args)),
            }

        return call

    return wrap


@helper(
    "geo_next",
    ["gn_v", "gn_n"],
    "The vertex slot after `gn_v` in a ring of `gn_n` slots: gn_v + 1, wrapping to 1.",
)
def geo_next(v, n):
    return ifelse(op("<", v, n), add(v, 1), 1)


def minus(u, w):
    return tuple(sub(x, y) for x, y in zip(u, w))


def cross2(u, w):
    """The planar cross product u x w."""
    return sub(mul(u[0], w[1]), mul(u[1], w[0]))


def norm1(u):
    return add(*(absn(x) for x in u))


def side2(p, a, e):
    """e x (p - a): positive when p is left of the line through a along e."""
    return cross2(e, minus(p, a))


def inner_side2(e, s, h):
    """The test "signed side g is on the inner side" for an edge e of a polygon of
    orientation s and points displaced by h (1, SHIFT_SLOPE) (see `geo_in2`)."""
    moved = mul(h, cross2(e, (1, SHIFT_SLOPE)))
    short = op("<=", norm1(e), absn(h))
    return lambda g: ifelse(op("or", short, op(">=", mul(s, add(g, moved)), 0)), 1, 0)


@helper(
    "geo_in2",
    ["gi_px", "gi_py", "gi_ax", "gi_ay", "gi_bx", "gi_by", "gi_s", "gi_h"],
    "1 when p is on the inner side of the line a -> b of a polygon of orientation s, else 0, with "
    f"p displaced by h (1, {SHIFT_SLOPE}): "
    f"s ((b - a) x (p + h (1, {SHIFT_SLOPE}) - a)) >= 0. "
    "An edge no longer than |h| (a repeated vertex, exactly or up to rounding) has every point "
    "inside. `h` is negative for the vertices of ring A and positive for those of ring B, so every "
    "test is about the same two polygons.",
)
def geo_in2(px, py, ax, ay, bx, by, s, h):
    e = minus((bx, by), (ax, ay))
    return inner_side2(e, s, h)(side2((px, py), (ax, ay), e))


def dot3(u, w):
    return add(*(mul(x, y) for x, y in zip(u, w)))


def cross3(u, w):
    return tuple(sub(mul(u[i], w[j]), mul(u[j], w[i])) for i, j in ((1, 2), (2, 0), (0, 1)))


def triple(o, a, b):
    """o . (a x b)."""
    return dot3(o, cross3(a, b))


def side3(p, a, e):
    """(a x (a + e)) . p = a . (e x (p - a)): positive when p is left of the great circle
    from a to a + e. The differences keep the rounding error in proportion to the edge length."""
    return triple(a, e, minus(p, a))


def inner_side3(g, m, e, s):
    """1 when s (g + h w . m) >= 0, else 0, for the signed side g of a point against an edge e of
    a polygon of orientation s, with ring B displaced by h w (h = SHIFT, w = SHIFT_DIR3)."""
    moved = mul(SHIFT, dot3(m, SHIFT_DIR3))
    return ifelse(op("or", op("<=", norm1(e), SHIFT), op(">=", mul(s, add(g, moved)), 0)), 1, 0)


@helper("geo_sign", ["gg_x"], "The orientation sign of a fan sum: 1 when gg_x >= 0, else -1.")
def geo_sign(x):
    return ifelse(op(">=", x, 0), 1, -1)


@helper(
    "geo_vos",
    ["gv_t", "gv_tau", "gv_oa1", "gv_lin", "gv_dd"],
    "atan2 of the Van Oosterom-Strackee half-angle of the spherical triangle (o, a, x(t)), x(t) the "
    "point at chord parameter t on the edge a -> q: atan2(t tau, (1 + o.a)(|a + t d| + 1) + t "
    "(o.d + a.d)) with d = q - a, tau = o . (a x q), dd = d . d and |a + t d| = sqrt(1 - t (1 - t) dd). "
    "When a is the point opposite o, both arguments are 0 and the second is taken as 1: the value 0 "
    "is unchanged and the derivative is finite.",
)
def geo_vos(t, tau, oa1, lin, dd):
    chord = op("sqrt", sub(1, mul(t, sub(1, t), dd)))
    den = add(mul(oa1, add(chord, 1)), mul(t, lin))
    num = mul(t, tau)
    opposite = op("and", op("==", num, 0), op("==", den, 0))
    return op("atan2", num, ifelse(opposite, 1, den))


@helper(
    "geo_edge3",
    [
        "gq_t",
        "gq_ax",
        "gq_ay",
        "gq_az",
        "gq_qx",
        "gq_qy",
        "gq_qz",
        "gq_ox",
        "gq_oy",
        "gq_oz",
    ],
    "Half the signed area of the spherical triangle the part [0, t] of the edge a -> q spans with "
    "the vertex o (see geo_vos).",
)
def geo_edge3(t, *c):
    a, q, o = (c[:3], c[3:6], c[6:])
    d = minus(q, a)
    lin = add(dot3(o, d), dot3(a, d))
    return geo_vos(t, triple(o, a, q), add(1, dot3(o, a)), lin, dot3(d, d))


# --------------------------------------------------------------------------- bodies


class Ring:
    """Ring stack `arr` [cells, verts, dim], cell index `cell`, vertex-slot count `n`."""

    def __init__(self, arr, cell, n, dim):
        self.arr, self.cell, self.n, self.dim = arr, cell, n, dim

    def pt(self, v):
        return tuple(op("index", self.arr, self.cell, v, c) for c in range(1, self.dim + 1))

    def nxt(self, v):
        return geo_next(v, self.n)


def fan_helper(tname, which, sym, ofan, arrays, dim):
    """`<tname>_fan_<which>(ring, cell, n, other)`: ring `ring`'s signed orientation fan
    sum, a `faq` over the template's loop symbol `sym` (a helper per symbol, so the
    expanded tree keeps the symbol). `other` is the other ring stack, listed in the
    `faq` `args` as the public body lists both."""
    name = f"{tname}_fan_{which}"
    params = ["gf_ring", "gf_cell", "gf_n", "gf_other"]
    if name not in HELPERS:
        first = which == "a"

        def body(ring, cell, n, other):
            r = Ring(ring, cell, n, dim)
            args = [ring, other] if first else [other, ring]
            return faq(sym, n, ofan(r, sym), "+", args)

        helper(
            name,
            params,
            f"The signed orientation fan sum of ring `gf_ring` (cell `gf_cell`, `gf_n` slots): positive when it runs counter-clockwise. Loop symbol `{sym}`.",
        )(body)
    params_, fn, _ = HELPERS[name]

    def call(*a):
        if INLINE:
            return fn(*a)
        return {
            "op": "apply_operator",
            "args": [],
            "name": name,
            "bindings": dict(zip(params_, a)),
        }

    return call


def scale_helper(tname, which, sym, arrays):
    """`<tname>_scale_<which>(ring, cell, n, other)`: the largest L1 norm of a vertex of
    `ring`, a `max` `faq` over the template's loop symbol `sym` (a repeated vertex
    does not change it)."""

    def body(ring, cell, n, other):
        first = which == "a"
        args = [ring, other] if first else [other, ring]
        return faq(sym, n, norm1(Ring(ring, cell, n, 2).pt(sym)), "max", args)

    return helper(
        f"{tname}_scale_{which}",
        ["gf_ring", "gf_cell", "gf_n", "gf_other"],
        f"The largest L1 norm |x| + |y| of a vertex of ring `gf_ring` (cell `gf_cell`, `gf_n` slots). Loop symbol `{sym}`.",
    )(body)


IN3_PARAMS = [f"gk_{v}{c}" for v in "pab" for c in "xyz"] + ["gk_s"]
IN3_TEXT = (
    "side of the great-circle edge a -> b of a polygon of orientation `gk_s`, else 0, with ring B "
    f"displaced by w {SHIFT:g}, w = {SHIFT_DIR3}: s (g + {SHIFT:g} w . m) >= 0 with "
    "g = a . ((b - a) x (p - a)). An edge whose L1 length is at most the displacement (a repeated "
    "vertex, exactly or up to rounding) has every point inside"
)


@helper(
    "geo_in3_a",
    IN3_PARAMS,
    f"1 when a vertex p of ring A is on the inner {IN3_TEXT}. The edge is ring B's, and "
    "m = (b - a) x p: w . m is the change of (a x b) . p when a and b move by w.",
)
def geo_in3_a(*args):
    *c, s = args
    p, a, b = (tuple(c[3 * k : 3 * k + 3]) for k in range(3))
    e = minus(b, a)
    return inner_side3(side3(p, a, e), cross3(e, p), e, s)


@helper(
    "geo_in3_b",
    IN3_PARAMS,
    f"1 when a vertex p of ring B is on the inner {IN3_TEXT}. The edge is ring A's, and m = a x b.",
)
def geo_in3_b(*args):
    *c, s = args
    p, a, b = (tuple(c[3 * k : 3 * k + 3]) for k in range(3))
    e = minus(b, a)
    return inner_side3(side3(p, a, e), cross3(a, b), e, s)


def _pair_params(dim):
    return [f"gp_{v}{c}" for v in "pqabo" for c in "xyz"[:dim]] + ["gp_sa", "gp_sb"]


PAIR_TEXT = (
    "What the crossing of edge p -> q of ring A (orientation `gp_sa`) and edge a -> b of ring B "
    "(`gp_sb`) adds to the boundary sum about the point o: the part of each edge up to the crossing, "
    "+ where that edge leaves the other polygon and - where it enters, 0 when they do not cross"
)


def _cross_ratio(g0, g1):
    return div(g0, ifelse(op("==", g0, g1), 1, sub(g0, g1)))


def _points(c, dim):
    return [tuple(c[dim * k : dim * (k + 1)]) for k in range(5)]


def fan2(p, q, o):
    """Twice the signed area of the triangle o, p, q."""
    return cross2(minus(p, o), minus(q, o))


# A pair term reads each vertex once and makes each test and each signed side once: a
# helper called inside another one reads its arguments' ring coordinates again.
@helper(
    "geo_pair2",
    [*_pair_params(2), "gp_h"],
    f"{PAIR_TEXT}. Twice the area; `gp_h` is the size of ring B's displacement.",
)
def geo_pair2(*args):
    *c, sa, sb, h = args
    p, q, a, b, o = _points(c, 2)
    d, e = minus(q, p), minus(b, a)
    gp, gq, ga, gb = side2(p, a, e), side2(q, a, e), side2(a, p, d), side2(b, p, d)
    inside_b, inside_a = inner_side2(e, sb, neg(h)), inner_side2(d, sa, h)
    io_a = sub(inside_b(gp), inside_b(gq))
    io_b = sub(inside_a(ga), inside_a(gb))

    def crossing_at(io, across, g0, g1):
        none = op("or", op("==", io, 0), op("==", across, 0))
        return ifelse(none, 0, _cross_ratio(g0, g1))

    return add(
        mul(io_a, mul(sa, crossing_at(io_a, io_b, gp, gq), fan2(p, q, o))),
        mul(io_b, mul(sb, crossing_at(io_b, io_a, ga, gb), fan2(a, b, o))),
    )


@helper("geo_pair3", _pair_params(3), f"{PAIR_TEXT}. Half the solid angle.")
def geo_pair3(*args):
    *c, sa, sb = args
    p, q, a, b, o = _points(c, 3)
    d, e, normal_a = minus(q, p), minus(b, a), cross3(p, q)
    gp, gq, ga, gb = side3(p, a, e), side3(q, a, e), side3(a, p, d), side3(b, p, d)
    io_a = sub(inner_side3(gp, cross3(e, p), e, sb), inner_side3(gq, cross3(e, q), e, sb))
    io_b = sub(inner_side3(ga, normal_a, d, sa), inner_side3(gb, normal_a, d, sa))
    # Undo the ring orientations. At the same intersection the two directed
    # side changes have opposite signs (swap the normals in their triple
    # product with the intersection). At antipodes they have the same sign.
    # A zero change also fails this test, before either triangle is evaluated.
    crossing = op("==", mul(io_a, io_b, sa, sb), -1)
    return ifelse(
        crossing,
        add(
            mul(io_a, mul(sa, geo_edge3(_cross_ratio(gp, gq), *p, *q, *o))),
            mul(io_b, mul(sb, geo_edge3(_cross_ratio(ga, gb), *a, *b, *o))),
        ),
        0,
    )


def build(manifold, tname):
    dim = 2 if manifold == "planar" else 3
    A = Ring("ring_a", "cell_a", "nv_a", dim)
    B = Ring("ring_b", "cell_b", "nv_b", dim)
    arrays = ["ring_a", "ring_b"]
    sym = [f"k_{tname}_{i}" for i in range(1, 11 if dim == 2 else 9)]
    origin = A.pt(1)

    if dim == 2:

        def ofan(r, v):
            o = r.pt(1)
            p, q = r.pt(v), r.pt(r.nxt(v))
            return fan2(p, q, o)

    else:

        def ofan(r, v):
            return triple(r.pt(1), r.pt(v), r.pt(r.nxt(v)))

    fanA = fan_helper(tname, "a", sym[0], ofan, arrays, dim)("ring_a", "cell_a", "nv_a", "ring_b")
    fanB = fan_helper(tname, "b", sym[1], ofan, arrays, dim)("ring_b", "cell_b", "nv_b", "ring_a")
    sA, sB = geo_sign(fanA), geo_sign(fanB)

    if dim == 2:
        # Ring B is displaced by +h (1, SHIFT_SLOPE): a vertex of B moves by it, and a
        # vertex of A moves by minus it relative to B.
        h = mul(
            op(
                "max",
                scale_helper(tname, "a", sym[8], arrays)("ring_a", "cell_a", "nv_a", "ring_b"),
                scale_helper(tname, "b", sym[9], arrays)("ring_b", "cell_b", "nv_b", "ring_a"),
            ),
            SHIFT,
        )

    def whole(R, S, k, k_in):
        """Sum over the edges of R whose end is inside S of the whole edge's term."""
        s = sA if R is A else sB
        k1 = R.nxt(k)
        v = (*R.pt(k1), *S.pt(k_in), *S.pt(S.nxt(k_in)), sB if S is B else sA)
        if dim == 2:
            test = geo_in2(*v, h if R is B else neg(h))
        else:
            test = (geo_in3_b if R is B else geo_in3_a)(*v)
        end_inside = faq(k_in, S.n, test, "min", arrays)
        term = (
            fan2(R.pt(k), R.pt(k1), origin)
            if dim == 2
            else geo_edge3(1, *R.pt(k), *R.pt(k1), *origin)
        )
        return faq(k, R.n, mul(s, end_inside, term), "+", arrays)

    def crossings(i, j):
        """Sum over the pairs of edges of what their crossing adds."""
        ends = (A.pt(i), A.pt(A.nxt(i)), B.pt(j), B.pt(B.nxt(j)), origin)
        v = (*(c for p in ends for c in p), sA, sB)
        pair = geo_pair2(*v, h) if dim == 2 else geo_pair3(*v)
        return faq(i, A.n, faq(j, B.n, pair, "+", arrays), "+", arrays)

    # A ring of no extent (every vertex on one line or point) overlaps nothing; its
    # zero-length or collinear edges would otherwise leave the other ring unclipped.
    return ifelse(
        op("or", op("==", fanA, 0), op("==", fanB, 0)),
        0,
        # An edge-touching pair can sum to minus a rounding error.
        op(
            "max",
            # The first operand supplies the derivative on a tie (§3.2).
            mul(
                add(
                    whole(A, B, sym[2], sym[3]),
                    whole(B, A, sym[4], sym[5]),
                    crossings(sym[6], sym[7]),
                ),
                # The float literal goes last: JSON3 (Julia) reads every integer in a
                # container that follows a float in the same array as a float.
                0.5 if dim == 2 else 2,
            ),
            0,
        ),
    )


def lonlat_to_unit_body():
    lon = mul(op("index", "ring", "cell", "vert", 1), DEG2RAD)
    lat = mul(op("index", "ring", "cell", "vert", 2), DEG2RAD)
    cl = op("cos", lat)
    return ifelse(
        op("==", "comp", 1),
        mul(cl, op("cos", lon)),
        ifelse(op("==", "comp", 2), mul(cl, op("sin", lon)), op("sin", lat)),
    )


PARAMS = ["ring_a", "cell_a", "nv_a", "ring_b", "cell_b", "nv_b"]


def library():
    public = {
        "overlap_area_planar": {
            "params": PARAMS,
            "description": (
                "Overlap area of two convex polygons with straight edges in the plane: cell `cell_a` "
                "of the `[cells, nv_a, 2]` ring stack `ring_a` and cell `cell_b` of `ring_b` "
                "(vertex v = [x, y], e.g. [lon, lat]), in squared coordinate units (esm-spec §8.6.1). "
                "Either ring orientation; repeated vertices contribute exactly zero. "
                "Contributions are taken about the first vertex of `ring_a`, so translating both "
                "polygons together changes the result only by rounding. Which vertices are inside and "
                "which edges cross is decided with ring_b displaced by about "
                f"{SHIFT:g} times the largest coordinate (`geo_in2`), the same displacement for every test, so "
                "shared edges and vertices are exact and the derivative is the area's wherever the "
                "area has one. Disjoint polygons and a ring of no extent give 0, and edge-touching "
                "polygons give 0 to rounding, never less. Non-convex input is outside the contract."
            ),
            "body": build("planar", "overlap_area_planar"),
        },
        "overlap_area_spherical": {
            "params": PARAMS,
            "description": (
                "Overlap area in steradians (unit sphere) of two convex spherical polygons with "
                "great-circle edges: cell `cell_a` of the `[cells, nv_a, 3]` unit-vector stack "
                "`ring_a` and cell `cell_b` of `ring_b` (build a stack from lon-lat degrees with "
                "`lonlat_to_unit`); multiply by R^2 for a physical area (esm-spec §8.6.1). Either ring "
                "orientation (the interior is the side of less than a hemisphere); repeated vertices "
                "contribute exactly zero. Half-space tests are linear in the chord parameter; each "
                "clipped edge contributes the signed area of the spherical triangle it spans with the "
                "first vertex of `ring_a` (Van Oosterom-Strackee, `atan2`). Which vertices are inside and "
                f"which edges cross is decided with ring_b displaced by about {SHIFT:g} (`geo_in3_a`, `geo_in3_b`), the "
                "same displacement for every test, as in `overlap_area_planar`. Each polygon must lie "
                "within a hemisphere; non-convex input is outside the contract."
            ),
            "body": build("spherical", "overlap_area_spherical"),
        },
        "lonlat_to_unit": {
            "params": ["ring", "cell", "vert", "comp"],
            "description": (
                "Component `comp` (1, 2, 3 = x, y, z) of the unit vector of vertex `vert` of cell "
                "`cell` of the `[cells, verts, 2]` lon-lat ring stack `ring` (degrees): "
                "(cos(lat) cos(lon), cos(lat) sin(lon), sin(lat)), with degrees converted by the "
                "binary64 constant pi/180. Applied in a `faq` over cells, vertex slots and a "
                "3-element component axis, it builds the `[cells, verts, 3]` stack "
                "`overlap_area_spherical` takes."
            ),
            "body": lonlat_to_unit_body(),
        },
    }
    templates = dict(public)
    if not INLINE:
        for name, (params, fn, description) in HELPERS.items():
            templates[name] = {"params": params, "description": description, "body": fn(*params)}
    return {
        "esm": "2.4.0",
        "metadata": {
            "name": "Geometry",
            "description": (
                "Standard-library polygon-overlap templates (esm-spec §9.7.1 template-library file). "
                "Match-less expression templates giving the pure-AST overlap area of two convex "
                "polygons (esm-spec §8.6.1). `overlap_area_planar(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)` "
                "takes two `[cells, verts, 2]` lon-lat (or x-y) ring stacks and returns the area with "
                "straight edges, in squared coordinate units. "
                "`overlap_area_spherical(ring_a, cell_a, nv_a, ring_b, cell_b, nv_b)` takes two "
                "`[cells, verts, 3]` stacks of unit vectors and returns the area with great-circle "
                "edges, in steradians; "
                "`lonlat_to_unit(ring, cell, vert, comp)` gives component `comp` of the unit vector of "
                "a lon-lat vertex in degrees, so a caller builds the unit-vector stack once per cell "
                "with a `faq`. `cell` is the cell index and `nv` the number of vertex slots (an integer "
                "used as a `faq` `ranges` bound, esm-spec §9.6.1). Rings close implicitly, may run "
                "either way round, and may carry repeated vertices (an explicit closing duplicate or "
                "rectangular-storage padding): a zero-length edge contributes exactly zero and "
                "constrains nothing. By Green's theorem the overlap area is the sum over every edge of "
                "each polygon of its shoelace (planar) or signed spherical-triangle (spherical, Van "
                "Oosterom-Strackee) contribution restricted to the part inside the other polygon; for "
                "convex polygons that part is one chord-parameter interval, found from the end vertex's "
                "side and the crossings with the other polygon's edges. Ties are decided as if "
                "`ring_b` were displaced by a small common amount, so an edge shared by both polygons is "
                "counted once when the two run the same way, and cancels or is not counted when they run "
                "opposite ways. Each step is a `geo_` helper template the public bodies call by "
                "reference (esm-spec §9.7.3); the loop symbols and every `faq` stay in the public "
                "bodies. Generated by scripts/gen-lib-geometry.py. Import with "
                "`operator_imports` and invoke with `apply_operator`; see "
                "docs/content/standard_library.md."
            ),
            "authors": ["EarthSciML"],
            "created": "2026-11-07T00:00:00Z",
            "tags": [
                "standard-library",
                "geometry",
                "conservative-regridding",
                "overlap-area",
                "expression-templates",
            ],
            "references": [
                {
                    "citation": "esm-spec.md §8.6.1 (overlap weights, rings, padding); §9.6 (expression templates); §9.7.1 (template-library files); §9.7.3 (references between templates); CONFORMANCE_SPEC.md §5.8 (geometry tolerance contract)."
                },
                {
                    "citation": "Van Oosterom, A. and Strackee, J. (1983). The solid angle of a plane triangle. IEEE Transactions on Biomedical Engineering BME-30(2), 125-126.",
                    "doi": "10.1109/TBME.1983.325207",
                },
            ],
        },
        "operators": templates,
    }


# --------------------------------------------------------------------------- expansion check


def substitute(node, bindings):
    if isinstance(node, str):
        return copy.deepcopy(bindings[node]) if node in bindings else node
    if isinstance(node, list):
        return [substitute(x, bindings) for x in node]
    if isinstance(node, dict):
        return {k: (v if k == "op" else substitute(v, bindings)) for k, v in node.items()}
    return node


def expand(node, templates):
    """Expand every `apply_operator` reference (esm-spec §9.6.3)."""
    if isinstance(node, list):
        return [expand(x, templates) for x in node]
    if isinstance(node, dict):
        if node.get("op") == "apply_operator":
            t = templates[node["name"]]
            bindings = {k: expand(v, templates) for k, v in node["bindings"].items()}
            return expand(substitute(t["body"], bindings), templates)
        return {k: expand(v, templates) for k, v in node.items()}
    return node


def render(lib):
    """Indented JSON, every template body on one line."""
    lib = copy.deepcopy(lib)
    bodies = {}
    for name, tpl in lib["operators"].items():
        key = f"@@BODY:{name}@@"
        bodies[key] = json.dumps(tpl["body"], ensure_ascii=False, separators=(",", ":"))
        tpl["body"] = key
    text = json.dumps(lib, indent=2, ensure_ascii=False)
    for key, body in bodies.items():
        text = text.replace(json.dumps(key), body)
    return text + "\n"


def main():
    global INLINE
    args = sys.argv[1:]
    if args[:1] == ["--inline"]:
        INLINE = True
        Path(args[1]).write_text(render(library()))
        return
    lib = library()
    INLINE = True
    inlined = library()
    INLINE = False
    templates = lib["operators"]
    for name in ("overlap_area_planar", "overlap_area_spherical", "lonlat_to_unit"):
        if expand(templates[name]["body"], templates) != inlined["operators"][name]["body"]:
            sys.exit(f"{name}: the expanded body differs from the inlined body")
    text = render(lib)
    if "--check" in args:
        if not OUT.exists() or OUT.read_text() != text:
            sys.exit(f"STALE: {OUT}; run scripts/gen-lib-geometry.py")
        print(f"OK: {OUT}")
        return
    OUT.write_text(text)
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
