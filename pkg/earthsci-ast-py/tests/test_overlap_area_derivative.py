"""The derivative of the overlap-area definitions of ``lib/geometry.esm``.

A definition is differentiated as a compiler or a differentiation tool sees it:
its body, with the branch each test takes held fixed. That derivative must be
the one of the overlap area wherever the area has one, in particular where a
vertex of one cell lies on an edge or a vertex of the other, and must lie
between the two one-sided derivatives where the area has a kink (edges of the
two cells collinear over a length).

The body is evaluated here over first-order dual numbers. The reference on the
plane is a difference quotient, in both directions, of the exact rational area;
on the sphere it is one of the definition's own values, which
``test_geometry_templates.py`` holds to a 40-digit reference.
"""

from __future__ import annotations

import json
import math
from fractions import Fraction

import numpy as np
import pytest
from conftest import REPO_ROOT

LIBRARY = json.loads((REPO_ROOT / "lib" / "geometry.esm").read_text())["operators"]


class Dual:
    """A value and its derivative in one direction."""

    def __init__(self, v, d=0.0):
        self.v, self.d = v, d


def _dual(x):
    return x if isinstance(x, Dual) else Dual(float(x))


def _binary(op, a, b):
    if op == "+":
        return Dual(a.v + b.v, a.d + b.d)
    if op == "-":
        return Dual(a.v - b.v, a.d - b.d)
    if op == "*":
        return Dual(a.v * b.v, a.d * b.v + a.v * b.d)
    if op == "/":
        return Dual(a.v / b.v, (a.d * b.v - a.v * b.d) / (b.v * b.v))
    if op == "min":
        return b if b.v < a.v else a
    if op == "max":
        return b if b.v > a.v else a
    if op == "atan2":
        return Dual(math.atan2(a.v, b.v), (a.d * b.v - b.d * a.v) / (a.v**2 + b.v**2))
    raise NotImplementedError(op)


_COMPARE = {
    "==": lambda a, b: a == b,
    "<": lambda a, b: a < b,
    "<=": lambda a, b: a <= b,
    ">=": lambda a, b: a >= b,
}


def _eval(e, env):
    """Evaluate `e`; integers (slots, counts, components) stay integers."""
    if isinstance(e, str):
        v = env[e]
        return v() if callable(v) else v
    if not isinstance(e, dict):
        return e
    op, args = e["op"], e.get("args", [])
    if op == "apply_operator":
        inner = {k: _delayed(x, env) for k, x in e["bindings"].items()}
        return _eval(LIBRARY[e["name"]]["body"], inner)
    if op == "index":
        v = _eval(args[0], env)
        for i in args[1:]:
            v = v[_eval(i, env) - 1]
        return v
    if op == "faq":
        ((k, (lo, hi)),) = e["ranges"].items()
        acc = None
        for i in range(lo, _eval(hi, env) + 1):
            v = _dual(_eval(e["expr"], {**env, k: i}))
            acc = v if acc is None else _binary(e["reduce"], acc, v)
        return acc
    if op == "ifelse":
        return _eval(args[1] if _eval(args[0], env) else args[2], env)
    if op == "or":
        return any(_eval(a, env) for a in args)
    vals = [_eval(a, env) for a in args]
    if op in _COMPARE:
        return _COMPARE[op](*(v.v if isinstance(v, Dual) else v for v in vals))
    if all(isinstance(v, int) for v in vals) and op == "+":
        return sum(vals)
    vals = [_dual(v) for v in vals]
    if op == "abs" or (op == "-" and len(vals) == 1):
        (x,) = vals
        return x if op == "abs" and x.v >= 0 else Dual(-x.v, -x.d)
    if op == "sqrt":
        r = math.sqrt(vals[0].v)
        return Dual(r, vals[0].d / (2 * r))
    acc = vals[0]
    for v in vals[1:]:
        acc = _binary(op, acc, v)
    return acc


def _delayed(x, env):
    cell = []

    def force():
        if not cell:
            cell.append(_eval(x, env))
        return cell[0]

    return force


def _area(name, a, b):
    return _dual(
        _eval(
            LIBRARY[name]["body"],
            {
                "ring_a": [a],
                "cell_a": 1,
                "nv_a": len(a),
                "ring_b": [b],
                "cell_b": 1,
                "nv_b": len(b),
            },
        )
    )


def _exact_area(a, b):
    """Area of the intersection of two convex rings of Fractions."""

    def twice(r):
        return sum(p[0] * q[1] - q[0] * p[1] for p, q in zip(r, r[1:] + r[:1]))

    out = a
    b = b if twice(b) > 0 else b[::-1]
    for p, q in zip(b, b[1:] + b[:1]):
        g = [(q[0] - p[0]) * (v[1] - p[1]) - (q[1] - p[1]) * (v[0] - p[0]) for v in out]
        nxt = []
        for k, v in enumerate(out):
            w, gv, gw = out[(k + 1) % len(out)], g[k], g[(k + 1) % len(out)]
            if gv >= 0:
                nxt.append(v)
            if (gv >= 0) != (gw >= 0):
                t = gv / (gv - gw)
                nxt.append((v[0] + t * (w[0] - v[0]), v[1] + t * (w[1] - v[1])))
        out = nxt
        if not out:
            return Fraction(0)
    return abs(twice(out)) / 2


def _box(x0, y0, x1, y1):
    return [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]


SQUARE = _box(0.0, 0.0, 4.0, 4.0)
# name -> (ring, whether the area with SQUARE is differentiable)
CASES = {
    "vertex on an edge": ([(1.0, 4.0), (3.0, 2.5), (5.0, 4.5), (3.0, 6.0)], True),
    "vertex on an edge, from inside": ([(1.0, 1.0), (3.0, 1.0), (2.0, 4.0)], True),
    "vertex on an edge, touching": ([(2.0, 4.0), (3.0, 6.0), (1.0, 6.0)], True),
    "vertex on a vertex, inside": ([(4.0, 4.0), (1.0, 3.0), (2.0, 1.0)], True),
    "vertex on a vertex, crossing": ([(4.0, 4.0), (1.0, 3.0), (6.0, 1.0)], True),
    "vertex on a vertex, touching": ([(4.0, 4.0), (6.0, 5.0), (5.0, 6.0)], True),
    "diagonal through two vertices": ([(0.0, 0.0), (4.0, 4.0), (0.0, 6.0)], False),
    "edge through a vertex": ([(2.0, 6.0), (-1.0, -1.0), (6.0, 2.0)], True),
    "nested": (_box(1.0, 1.0, 2.0, 2.0), True),
    "disjoint": (_box(9.0, 9.0, 10.0, 10.0), True),
    "identical": (SQUARE, False),
    "identical, reversed": (SQUARE[::-1], False),
    "nested sharing an edge": (_box(1.0, 0.0, 3.0, 2.0), False),
    "nested sharing a corner": (_box(0.0, 0.0, 2.0, 2.0), False),
    "partly collinear": (_box(2.0, 0.0, 6.0, 3.0), False),
    "partly collinear, touching": (_box(2.0, 4.0, 6.0, 7.0), False),
    "shared edge, touching": (_box(4.0, 0.0, 8.0, 4.0), False),
}
for _m in (1e-15, 1e-14, 1e-13, 1e-12, 1e-10):
    for _s in (4.0, -4.0):
        CASES[f"vertex {_s * _m:g} off an edge"] = (
            [(1.0, 4.0 + _s * _m), (3.0, 2.5), (5.0, 4.5), (3.0, 6.0)],
            True,
        )


def _directions(n):
    rng = np.random.default_rng(0)
    return [*np.eye(n), *(rng.standard_normal(n) for _ in range(4))]


def _check(slope, below, above, differentiable, tol, label):
    assert min(below, above) - tol <= slope <= max(below, above) + tol, (label, slope, below, above)
    if differentiable:
        assert abs(below - above) <= tol, (label, below, above)


@pytest.mark.parametrize("swap", [False, True], ids=["a_b", "b_a"])
@pytest.mark.parametrize("name", CASES)
def test_planar_derivative(name, swap):
    ring, differentiable = CASES[name]
    a, b = (SQUARE, ring) if swap else (ring, SQUARE)
    x = [c for p in a + b for c in p]
    n = 2 * len(a)
    # Far below the smallest offset above, so that no crossing changes within the step.
    h = Fraction(1, 2**80)

    def at(d, s):
        v = [Fraction(c) + s * h * Fraction(float(e)) for c, e in zip(x, d)]
        v = list(zip(v[::2], v[1::2]))
        return _exact_area(v[: len(a)], v[len(a) :])

    for d in _directions(len(x)):
        rings = [Dual(c, float(e)) for c, e in zip(x, d)]
        pts = list(zip(rings[::2], rings[1::2]))
        got = _area("overlap_area_planar", pts[: n // 2], pts[n // 2 :])
        mid = at(d, 0)
        assert abs(got.v - float(mid)) <= 1e-13 * (1 + float(mid))
        below, above = float((mid - at(d, -1)) / h), float((at(d, 1) - mid) / h)
        _check(got.d, below, above, differentiable, 1e-9, (name, list(d)))


@pytest.mark.parametrize("swap", [False, True], ids=["a_b", "b_a"])
@pytest.mark.parametrize("name", [k for k in CASES if " off an edge" not in k])
def test_spherical_derivative(name, swap):
    """The same cells as lon-lat cells of 10 degrees a unit. Straight lon-lat
    edges that are not meridians bend on the sphere, so some ties of the plane
    are none here; every one of them must still give a right derivative."""
    ring, _ = CASES[name]
    a, b = (SQUARE, ring) if swap else (ring, SQUARE)
    x = np.array([c for p in a + b for c in p]) * 10.0 + np.tile([40.0, 20.0], len(a) + len(b))
    rad = math.pi / 180

    def value(z, d):
        pts = []
        for lon, lat, dlon, dlat in zip(z[::2] * rad, z[1::2] * rad, d[::2] * rad, d[1::2] * rad):
            cx, sx, cy, sy = math.cos(lon), math.sin(lon), math.cos(lat), math.sin(lat)
            pts.append(
                (
                    Dual(cy * cx, -sy * cx * dlat - cy * sx * dlon),
                    Dual(cy * sx, -sy * sx * dlat + cy * cx * dlon),
                    Dual(sy, cy * dlat),
                )
            )
        return _area("overlap_area_spherical", pts[: len(a)], pts[len(a) :])

    h = 1e-5  # degrees
    for d in _directions(len(x)):
        mid = value(x, d)
        below = (mid.v - value(x - h * d, d).v) / h
        above = (value(x + h * d, d).v - mid.v) / h
        unit = (10 * rad) ** 2 / 10  # the area of a unit cell per degree of its side
        _check(mid.d / unit, below / unit, above / unit, False, 1e-4, (name, list(d)))
