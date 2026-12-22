"""Per-term provenance through flatten (esm-libraries-spec §4.7.5, issue #539).

Every flattened equation carries ``contributions``: the ordered summands of its
right-hand side, each with the component or coupling entry that authored it. The
corpus (``tests/conformance/flatten/cases.json``) pins the rendered lists for
every binding; this module checks what a rendering cannot:

* the INVARIANT, by evaluation: ``body(eq)`` evaluates bit for bit to the
  left-fold sum of the contributions' values, at a sampled non-default state;
* the systems-order pair: the same contributions and origins in both argument
  orders, in ``rhs_A + rhs_B`` order;
* non-vacuity: two structurally identical contributions stay two;
* the type contract of :class:`TermOrigin` and the default contribution of an
  equation built without one.
"""

from __future__ import annotations

import json
import struct
import warnings
import zlib

import numpy as np
import pytest
from conftest import CONFORMANCE_DIR, FIXTURES_ROOT, canonical_expr

from earthsci_ast import (
    Contribution,
    CoupleAdditiveNoTendencyError,
    CoupleReplacementNotAlgebraicError,
    FlattenedEquation,
    TermOrigin,
    expression_names,
    flatten,
    load_path,
    load_string,
    print_math,
)
from earthsci_ast.esm_types import ExprNode
from earthsci_ast.expression import free_variables
from earthsci_ast.flatten import (
    FlattenMetadata,
    _apply_couple,
    _apply_couplings,
    _collect_components,
)
from earthsci_ast.numpy_interpreter import EvalContext, eval_expr
from earthsci_ast.serialize import _serialize_expression

TP_DIR = CONFORMANCE_DIR / "term_provenance" / "fixtures"
TP_FIXTURES = sorted(p.name for p in TP_DIR.glob("*.esm"))
CORPUS_CASES = json.loads((CONFORMANCE_DIR / "flatten" / "cases.json").read_text())["cases"]


def _flatten(path):
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        return flatten(load_path(str(path)))


def _origins(contribution: Contribution) -> list[dict]:
    return [o.to_json() for o in contribution.origins]


def _show(expr) -> str:
    """An expression as Typst math, for a failure message."""
    e = _serialize_expression(expr)
    return print_math(e, expression_names(e), "typst")


def _ddt(name: str) -> dict:
    return {"op": "D", "args": [name], "wrt": "t"}


def _equation(flat, lhs) -> FlattenedEquation:
    """The one equation whose left-hand side is ``lhs`` (a name, or the JSON of
    an expression such as :func:`_ddt`), compared in canonical JSON."""
    want = canonical_expr(lhs)
    matches = [eq for eq in flat.equations if canonical_expr(eq.lhs) == want]
    assert len(matches) == 1, f"expected one equation {want}, got {len(matches)}"
    return matches[0]


# --- the invariant, by evaluation --------------------------------------------


#: Independent sampled states per equation. One state can sum to the same bits
#: in every association by chance; several make that vanishingly unlikely.
SAMPLES = 8


def _sample(name: str, salt: int) -> float:
    """A deterministic, non-default value for ``name`` in sample ``salt``. The
    magnitudes spread over many decades so that summing in another association
    rounds differently, which is what lets a bit comparison see the order."""
    h = zlib.crc32(f"{salt}:{name}".encode())
    return (1.0 + (h % 100003) / 100003.0) * 10.0 ** ((h >> 17) % 13 - 6)


def _bits(x: float) -> bytes:
    return struct.pack("<d", float(x))


class _Unevaluable(Exception):
    pass


def _context(flat, names: set[str], loops: set[str], salt: int) -> EvalContext:
    """An evaluation context binding every free name of the equation: a scalar
    name to a sampled value, a lifted state to a sampled column."""
    layout: dict[str, slice] = {}
    shapes: dict[str, tuple[int, ...]] = {}
    values: list[float] = []
    params: dict[str, float] = {}
    for name in sorted(names - loops - {"t"}):
        shape = flat.lifted_shapes.get(name)
        if shape is None:
            var = flat.state_variables.get(name) or flat.parameters.get(name)
            if var is not None and var.shape:
                raise _Unevaluable(f"{name} is arrayed outside the lift")
            params[name] = _sample(name, salt)
            continue
        n = int(np.prod(shape))
        layout[name] = slice(len(values), len(values) + n)
        shapes[name] = tuple(shape)
        values.extend(_sample(f"{name}[{k}]", salt) for k in range(n))
    return EvalContext(
        state_layout=layout,
        state_shapes=shapes,
        param_values=params,
        observed_values={},
        y=np.asarray(values, dtype=float),
        t=0.75,
        index_sets=dict(flat.index_sets),
    )


def _cells(flat, eq: FlattenedEquation):
    """The per-cell loop bindings of a lifted equation, or one empty binding.
    The lift ranges each loop over an index set, ``{"from": <name>}``."""
    if not eq.lifted:
        yield {}
        return
    ranges = eq.rhs.ranges
    loops = list(eq.rhs.output_idx)
    grid = [range(1, int(flat.index_sets[ranges[k]["from"]]["size"]) + 1) for k in loops]
    for point in np.ndindex(*[len(r) for r in grid]):
        yield {k: grid[d][point[d]] for d, k in enumerate(loops)}


def _check_invariant(flat, eq: FlattenedEquation) -> tuple[bool, bool]:
    """Assert the invariant for one equation at ``SAMPLES`` states.

    Returns ``(evaluated, discriminating)``: ``evaluated`` is False when this
    interpreter cannot evaluate the equation (an undiscretized spatial operator,
    an arrayed operand outside the lift); ``discriminating`` is True when some
    sampled state sums the contributions to different bits in the right-nested
    association, i.e. the check could tell the two orders apart."""
    names: set[str] = set()
    for c in eq.contributions:
        names |= free_variables(c.expr)
    loops = set(eq.rhs.output_idx) if eq.lifted else set()
    discriminating = False
    try:
        for salt in range(SAMPLES):
            ctx = _context(flat, names, loops, salt)
            for cell in _cells(flat, eq):
                ctx.locals = dict(cell)
                body = float(eval_expr(eq.body, ctx))
                parts = [float(eval_expr(c.expr, ctx)) for c in eq.contributions]
                fold = parts[0]
                for part in parts[1:]:
                    fold = fold + part
                assert _bits(body) == _bits(fold), (
                    f"{_show(eq.lhs)} at {cell}: body {body!r} != left fold {fold!r} of {parts}"
                )
                right = parts[-1]
                for part in reversed(parts[:-1]):
                    right = part + right
                discriminating = discriminating or _bits(right) != _bits(fold)
    except _Unevaluable:
        return False, False
    except AssertionError:
        raise
    except Exception:  # noqa: BLE001 -- an operator this interpreter cannot evaluate
        return False, False
    return True, discriminating


@pytest.mark.parametrize("fixture", TP_FIXTURES)
def test_body_is_the_left_fold_of_the_contributions(fixture):
    flat = _flatten(TP_DIR / fixture)
    results = [_check_invariant(flat, eq) for eq in flat.equations]
    # Only `grad` without a discretization is out of this interpreter's reach.
    if fixture != "placeholder_expansion.esm":
        assert all(ok for ok, _ in results), f"{fixture}: some equations could not be evaluated"
    # With three or more contributions the check must be able to see the order.
    for eq, (ok, discriminating) in zip(flat.equations, results):
        if ok and len(eq.contributions) >= 3:
            assert discriminating, f"{fixture}: {_show(eq.lhs)} cannot tell sum orders apart"


@pytest.mark.parametrize("case", CORPUS_CASES, ids=[c["id"] for c in CORPUS_CASES])
def test_corpus_equations_keep_the_invariant(case):
    """The same check over every corpus fixture, for the equations this
    interpreter can evaluate at a scalar state."""
    flat = _flatten(FIXTURES_ROOT / case["fixture"])
    for eq in flat.equations:
        _check_invariant(flat, eq)


@pytest.mark.parametrize("case", CORPUS_CASES, ids=[c["id"] for c in CORPUS_CASES])
def test_every_contribution_has_an_author(case):
    """Origins are non-empty and deduplicated for every equation flatten
    produces; the empty list is only for equations built outside flatten."""
    flat = _flatten(FIXTURES_ROOT / case["fixture"])
    for eq in flat.equations:
        assert eq.contributions
        for c in eq.contributions:
            assert c.origins, f"{case['id']}: {_show(eq.lhs)} has an unattributed term"
            assert len(set(c.origins)) == len(c.origins)


# --- the step table, row by row ----------------------------------------------


def test_systems_order_changes_order_not_origins():
    ab = _equation(_flatten(TP_DIR / "systems_order_ab.esm"), _ddt("Chem.O3"))
    ba = _equation(_flatten(TP_DIR / "systems_order_ba.esm"), _ddt("Chem.O3"))
    as_pairs = lambda eq: [(canonical_expr(c.expr), _origins(c)) for c in eq.contributions]  # noqa: E731
    assert sorted(as_pairs(ab), key=str) == sorted(as_pairs(ba), key=str)
    assert [o for _, o in as_pairs(ab)] == [[{"component": "Chem"}], [{"component": "Sink"}]]
    assert [o for _, o in as_pairs(ba)] == [[{"component": "Sink"}], [{"component": "Chem"}]]


def test_structurally_identical_contributions_stay_two():
    eq = _equation(_flatten(TP_DIR / "non_vacuity.esm"), _ddt("Chem.O3"))
    tail = eq.contributions[1:]
    assert [canonical_expr(c.expr) for c in tail] == [canonical_expr("Emis.flux")] * 2
    assert [_origins(c) for c in tail] == [[{"component": "OpA"}], [{"component": "OpB"}]]


def test_chained_compose_names_every_author():
    flat = _flatten(FIXTURES_ROOT / "coupling" / "chained_operator_compose.esm")
    eq = _equation(flat, _ddt("Chem.O3"))
    assert [_origins(c) for c in eq.contributions] == [
        [{"component": c}] for c in ("Src", "Sink", "Chem", "Adv")
    ]
    # The slot owner is not provenance.
    assert eq.source_system == "Src"


def test_additive_couple_appends_with_the_coupling_index():
    flat = _flatten(TP_DIR / "couple_additive_tendency.esm")
    co2 = _equation(flat, _ddt("Atm.CO2"))
    assert [_origins(c) for c in co2.contributions] == [[{"component": "Atm"}], [{"coupling": 1}]]
    # The variable_map that ran afterwards rewrote the input, not the author.
    assert canonical_expr(co2.contributions[1].expr) == canonical_expr("Ocean.Fref")


def test_additive_couple_without_a_tendency_is_refused():
    # esm-spec §10.3: an additive term needs an existing D(to); it never
    # creates one (Atm.O2) and never drops silently.
    with pytest.raises(CoupleAdditiveNoTendencyError, match="Atm.O2"):
        _flatten(FIXTURES_ROOT / "coupling" / "couple_additive_unknown_no_tendency.esm")
    with pytest.raises(CoupleAdditiveNoTendencyError, match="Atm.ratio"):
        _flatten(FIXTURES_ROOT / "coupling" / "couple_additive_no_tendency.esm")


def test_couple_to_wrapped_tendency():
    source = (FIXTURES_ROOT / "coupling" / "couple_wrapped_tendency.esm").read_text()
    (eq,) = flatten(load_string(source)).equations
    assert canonical_expr(eq.rhs) == canonical_expr(ExprNode(op="+", args=[1, "B.source"]))
    with pytest.raises(CoupleReplacementNotAlgebraicError, match=r"A\.u"):
        flatten(load_string(source.replace('"additive"', '"replacement"')))


@pytest.mark.parametrize("shape", [[], ["cells"]])
def test_couple_new_definition_matches_authored_variable_maps(shape):
    doc = {
        "esm": "2.0.0",
        "metadata": {"name": "Replacement definition"},
        "index_sets": {"cells": {"kind": "interval", "size": 3}},
        "models": {
            "A": {
                "variables": {"x": {"type": "unknown", "shape": shape}, "y": {"type": "unknown"}},
                "equations": [{"lhs": "y", "rhs": 1}],
            },
            "B": {"variables": {"p": {"type": "parameter", "shape": shape}}, "equations": []},
        },
        "coupling": [
            {
                "type": "couple",
                "systems": ["A", "B"],
                "connector": {
                    "equations": [{"from": "B.p", "to": "A.x", "transform": "replacement"}]
                },
            }
        ],
    }
    coupled = flatten(load_string(json.dumps(doc)))
    del doc["coupling"]
    doc["models"]["A"]["equations"].append({"lhs": "x", "rhs": "B.p"})
    authored = flatten(load_string(json.dumps(doc)))
    assert list(coupled.state_variables) == list(authored.state_variables) == []
    assert list(coupled.observed_variables) == list(authored.observed_variables) == ["A.x", "A.y"]


def test_couple_restores_observed_order_once_across_entries():
    doc = {
        "esm": "2.0.0",
        "metadata": {"name": "Separate replacement entries"},
        "models": {
            "A": {
                "variables": {name: {"type": "unknown"} for name in ("x", "y", "z")},
                "equations": [{"lhs": "y", "rhs": 1}],
            },
            "B": {"variables": {"p": {"type": "parameter"}}, "equations": []},
        },
        "coupling": [
            {
                "type": "couple",
                "systems": ["A", "B"],
                "connector": {
                    "equations": [{"from": "B.p", "to": target, "transform": "replacement"}]
                },
            }
            for target in ("A.z", "A.x")
        ],
    }

    class CountedDeclarations(list):
        scans = 0

        def __iter__(self):
            self.scans += 1
            return super().__iter__()

    file = load_string(json.dumps(doc))
    components, _ = _collect_components(file)
    declarations = CountedDeclarations(components["A"].declaration_order)
    components["A"].declaration_order = declarations

    _apply_couplings(file, components, FlattenMetadata(), file.coupling)

    assert list(components["A"].observed) == ["A.x", "A.y", "A.z"]
    assert declarations.scans == 1


def test_replacement_couple_replaces_the_algebraic_value():
    flat = _flatten(TP_DIR / "couple_replacement.esm")
    ratio = _equation(flat, "Atm.ratio")
    assert [_origins(c) for c in ratio.contributions] == [[{"coupling": 0}]]
    assert canonical_expr(ratio.rhs) == canonical_expr("Ocean.R")
    mix = _equation(flat, "Atm.mix")
    assert [_origins(c) for c in mix.contributions] == [[{"coupling": 0}]]
    assert "Atm.mix" in flat.observed_variables and "Atm.mix" not in flat.state_variables
    with pytest.raises(CoupleReplacementNotAlgebraicError, match="Atm.CO2"):
        _flatten(FIXTURES_ROOT / "coupling" / "couple_replacement_not_algebraic.esm")


def test_replacement_couple_onto_an_implicitly_determined_unknown_is_refused():
    # esm-spec §10.3: `Atm.c` occurs in the implicit equation `0 ~ c - k`, which
    # may be the one determining it; adding `Atm.c ~ Ocean.f` could define it twice.
    with pytest.raises(CoupleReplacementNotAlgebraicError, match=r"Atm\.c"):
        _flatten(FIXTURES_ROOT / "coupling" / "couple_replacement_implicit.esm")


def test_multiplicative_couple_collapses_to_the_union():
    eq = _equation(_flatten(TP_DIR / "couple_multiplicative.esm"), _ddt("Chem.O3"))
    assert len(eq.contributions) == 1
    assert _origins(eq.contributions[0]) == [
        {"component": "Chem"},
        {"component": "Sink"},
        {"coupling": 1},
    ]


def test_translate_factor_collapses_only_a_multi_contribution_b():
    flat = _flatten(TP_DIR / "translate_factor.esm")
    y = _equation(flat, _ddt("Host.Y"))
    assert [_origins(c) for c in y.contributions] == [
        [{"component": "Host"}],
        [{"component": "Chem"}, {"component": "Sink"}],
    ]
    w = _equation(flat, _ddt("Host.W"))
    assert [_origins(c) for c in w.contributions] == [
        [{"component": "Host"}],
        [{"component": "Chem"}],
    ]


def test_expression_transform_observed_is_authored_by_the_coupling():
    flat = _flatten(TP_DIR / "variable_map.esm")
    assert [_origins(c) for c in _equation(flat, "Chem.e").contributions] == [[{"coupling": 1}]]
    o3 = _equation(flat, _ddt("Chem.O3"))
    assert [_origins(c) for c in o3.contributions] == [[{"component": "Chem"}]]


def test_resolved_time_derivative_keeps_the_referencing_origin():
    eq = _equation(_flatten(TP_DIR / "rhs_time_derivative.esm"), "Diag.rate")
    assert [_origins(c) for c in eq.contributions] == [[{"component": "Diag"}]]
    assert '"op": "D"' not in canonical_expr(eq.rhs)


def test_the_lift_indexes_inside_each_contribution():
    flat = _flatten(TP_DIR / "pointwise_lift.esm")
    (eq,) = [e for e in flat.equations if e.lifted]
    assert isinstance(eq.rhs, ExprNode) and eq.rhs.op == "faq"
    assert eq.body is eq.rhs.expr
    assert [_origins(c) for c in eq.contributions] == [
        [{"component": c}] for c in ("Chem", "Src", "Adv")
    ]


# --- the types ---------------------------------------------------------------


def test_term_origin_names_exactly_one_author():
    assert TermOrigin(component="A.B").to_json() == {"component": "A.B"}
    assert TermOrigin(coupling=0).to_json() == {"coupling": 0}
    with pytest.raises(ValueError):
        TermOrigin()
    with pytest.raises(ValueError):
        TermOrigin(component="A", coupling=0)


def test_an_equation_built_outside_flatten_has_one_unattributed_contribution():
    eq = FlattenedEquation(lhs="x", rhs=ExprNode(op="+", args=["a", "b"]), source_system="M")
    assert len(eq.contributions) == 1
    assert eq.contributions[0].expr is eq.rhs
    assert eq.contributions[0].origins == []


def test_multiplicative_couple_scales_the_tendency_not_a_later_bare_equation():
    """The factor applies to the last `D(to, t)` equation, the ODE right-hand
    side, even when a bare `to ~ g` comes after it (esm-libraries-spec §4.7.2)."""
    flat = _flatten(TP_DIR / "couple_multiplicative_tendency_first.esm")
    d = _equation(flat, _ddt("Chem.O3"))
    k1_o3 = {"op": "*", "args": [{"op": "-", "args": ["Chem.k1"]}, "Chem.O3"]}
    assert canonical_expr(d.rhs) == canonical_expr({"op": "*", "args": [k1_o3, "Light.f"]})
    assert [_origins(c) for c in d.contributions] == [[{"component": "Chem"}, {"coupling": 0}]]
    bare = _equation(flat, "Chem.O3")
    assert canonical_expr(bare.rhs) == canonical_expr("Chem.O3_ref")
    assert [_origins(c) for c in bare.contributions] == [[{"component": "Chem"}]]


def test_an_emptied_contribution_list_reads_as_the_rhs():
    from earthsci_ast.flatten import _authoritative_contributions

    eq = FlattenedEquation(lhs="x", rhs=ExprNode(op="+", args=["a", "b"]), source_system="M")
    eq.contributions = []
    (only,) = _authoritative_contributions(eq)
    assert only.expr is eq.rhs and only.origins == []


def test_replacements_index_the_equation_pool_once_per_batch():
    class CountedEquations(list):
        scans = 0

        def __iter__(self):
            self.scans += 1
            return super().__iter__()

    doc = json.loads((TP_DIR / "couple_replacement.esm").read_text())
    file = load_string(json.dumps(doc))
    components, _ = _collect_components(file)
    equations = CountedEquations(components["Atm"].equations)
    components["Atm"].equations = equations
    _apply_couple(components, file.coupling[0], 0, "t", set())

    assert equations.scans == 1
    assert components["Atm"].observed["Atm.mix"].type == "observed"
