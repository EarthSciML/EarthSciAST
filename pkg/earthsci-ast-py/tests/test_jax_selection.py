"""Operators of a right-hand side under the ``jax`` compiler, selected by the origin
of their terms."""

from __future__ import annotations

import json

import numpy as np
import pytest
from array_program_helpers import REDUCTION, TRANSCENDENTAL, document, op, problem
from public_program_helpers import CONFORMANCE, GRIDDED, assert_same_fields
from tile_helpers import global_fields, packed, whole

import earthsci_ast as esa
from earthsci_ast.classification import _derivative_targets
from earthsci_ast.errors import RangeRestrictionError, SimulationError

TWO_OPERATORS = "range_restricted_rhs/fixtures/selection_two_operator.esm"


def program_of(document) -> esa.RhsProgram:
    source = str(CONFORMANCE / document) if isinstance(document, str) else document
    return esa.rhs_program(esa.esm_problem(source, (0.0, 1.0), compiler="jax"))


def written_by(program: esa.RhsProgram) -> dict[esa.TermOrigin, set[str]]:
    """The states that the terms of each origin add to."""
    found: dict[esa.TermOrigin, set[str]] = {}
    for eq in program.source.prepared.source_equations:
        for term in eq.contributions:
            for origin in term.origins:
                found.setdefault(origin, set()).update(_derivative_targets(eq.lhs))
    return found


def names(blocks) -> list[str]:
    return [block.name for block in blocks]


def add(total: dict[str, np.ndarray], program: esa.RhsProgram, value: np.ndarray) -> None:
    for block in program.state_layout:
        part = value[block.offset : block.offset + int(np.prod(block.shape))]
        total[block.name] += part.reshape(block.shape, order="F")


# --------------------------------------------------------------------------- #
# Operators add up
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    "document",
    [
        TWO_OPERATORS,
        "pointwise_lift/values/lift_values_scoped_ic.esm",
        # Terms written over whole arrays, and terms of 0-d states.
        "pointwise_lift/fixtures/lift_operator_elementwise.esm",
        "merged_rename_reach/fixtures/later_couple_connector.esm",
    ],
)
def test_the_operators_of_a_document_add_up_to_its_right_hand_side(jax, document) -> None:
    prog = program_of(document)
    fields = global_fields(prog)
    operators = written_by(prog)
    assert len(operators) > 1
    total = {name: np.zeros(field.shape) for name, field in fields.items()}
    for origin, writes in operators.items():
        part = esa.select(prog, writes=sorted(writes), terms=[origin])
        assert set(names(part.state_layout)) == writes
        assert not writes & set(names(part.aux_layout))
        assert len(part.program.body.nodes) < len(prog.program.body.nodes)
        add(total, part, whole(part, fields))
    # The documents call elementary functions.
    expected = whole(prog, fields)
    assert_same_fields(prog, packed(prog.state_layout, total), expected, TRANSCENDENTAL)


def tallied() -> dict:
    """The forced tracer ``Grid2D.q``, and a component of its own for its total."""
    document = json.loads(GRIDDED.read_text())
    grid = document["models"]["Grid2D"]
    (total,) = [e for e in grid["equations"] if e["lhs"] == op("D", "total", wrt="t")]
    grid["equations"].remove(total)
    tally = {name: grid["variables"].pop(name) for name in ("total", "kd")}
    tally["q"] = {**grid["variables"]["q"], "type": "parameter"}
    document["models"]["Tally"] = {"variables": tally, "equations": [total]}
    document["coupling"] = [
        {"type": "variable_map", "from": "Grid2D.q", "to": "Tally.q", "transform": "param_to_var"}
    ]
    return document


def test_a_selection_has_the_parameters_and_the_forcing_of_the_whole(jax) -> None:
    # API_SPEC §5.8: one `p` and one forcing set serve every operator, so a slot
    # stays although the operator does not read it.
    prog = program_of(tallied())
    part = esa.select(prog, writes=["Tally.total"], terms=[esa.TermOrigin(component="Tally")])
    assert len(prog.forcing_slots) == 2
    assert part.forcing_slots == prog.forcing_slots
    assert len(prog.parameters) == 2
    assert part.parameters == prog.parameters
    assert part.baked_forcing == prog.baked_forcing
    assert esa.default_forcing_set(part) is esa.default_forcing_set(prog)


def test_a_state_that_is_read_and_not_written_is_aux(jax) -> None:
    prog = program_of(tallied())
    fields = global_fields(prog)
    expected = whole(prog, fields)
    for writes, aux in ((["Tally.total"], ["Grid2D.q"]), (["Grid2D.q"], [])):
        origin = esa.TermOrigin(component=writes[0].split(".")[0])
        part = esa.select(prog, writes=writes, terms=[origin])
        assert names(part.state_layout) == writes
        assert names(part.aux_layout) == aux
        (block,) = [b for b in prog.state_layout if b.name == writes[0]]
        place = slice(block.offset, block.offset + int(np.prod(block.shape)))
        # The total adds up 30 cells.
        assert_same_fields(part, whole(part, fields), expected[place], REDUCTION)


def test_a_term_over_a_whole_array_keeps_its_axes(jax) -> None:
    # The second term names one axis of the two. It is put in place by name when
    # the system is resolved, in the sum and in each of its terms.
    document = {
        "esm": "2.6.0",
        "metadata": {"name": "Aligned"},
        "index_sets": {s: {"kind": "interval", "size": 3} for s in ("x", "y")},
        "models": {
            "A": {
                "variables": {
                    "u": {"type": "unknown", "shape": ["x", "y"], "default": 1.0},
                    "a": {"type": "unknown", "shape": ["x"]},
                },
                "equations": [
                    {"lhs": "a", "rhs": {"op": "const", "args": [], "value": [1.0, 2.0, 4.0]}},
                    {"lhs": op("D", "u", wrt="t"), "rhs": op("+", op("neg", "u"), "a")},
                ],
            }
        },
    }
    prog = program_of(document)
    fields = {"A.u": np.zeros((3, 3))}
    expected = np.repeat([1.0, 2.0, 4.0], 3).reshape(3, 3).ravel(order="F")
    part = esa.select(prog, terms=[esa.TermOrigin(component="A")])
    np.testing.assert_array_equal(whole(prog, fields), expected)
    np.testing.assert_array_equal(whole(part, fields), expected)
    assert part.program.signature == prog.program.signature


# --------------------------------------------------------------------------- #
# Selections of selections
# --------------------------------------------------------------------------- #


def test_a_selection_can_be_selected_from(jax) -> None:
    prog = program_of(TWO_OPERATORS)
    adv, chem = (esa.TermOrigin(component=name) for name in ("Adv", "Chem"))
    both = esa.select(prog, terms=[adv, chem])
    twice = esa.select(both, terms=[adv])
    assert twice.program.signature == esa.select(prog, terms=[adv]).program.signature
    # What was left out does not come back.
    gone = esa.select(both, terms=[esa.TermOrigin(coupling=0)])
    assert (whole(gone, global_fields(gone)) == 0).all()
    one = esa.select(prog, writes=["Chem.NO2"], terms=[esa.TermOrigin(coupling=0)])
    assert names(esa.select(one).state_layout) == ["Chem.NO2"]
    with pytest.raises(SimulationError, match="'Chem.O3' in `writes` is no state this program"):
        esa.select(one, writes=["Chem.O3"])


def test_selecting_everything_is_the_same_program(jax) -> None:
    prog = program_of(TWO_OPERATORS)
    assert esa.select(prog).program.signature == prog.program.signature


# --------------------------------------------------------------------------- #
# In a caller's program
# --------------------------------------------------------------------------- #


def test_operators_run_in_one_compiled_loop(jax) -> None:
    prog = program_of(TWO_OPERATORS)
    fields = global_fields(prog)
    p = esa.parameter_vector(prog)
    forcing = esa.default_forcing_set(prog).buffers
    adv, chem = (
        esa.select(prog, terms=[esa.TermOrigin(component=name)]).fragment
        for name in ("Adv", "Chem")
    )
    none = np.zeros(0)

    def step(u, _):
        for operator in (adv, chem):
            u = u + 0.01 * operator(u, none, p, 0.0, forcing).value
        return u, None

    u = packed(prog.state_layout, fields)
    found, _ = jax.jit(lambda u: jax.lax.scan(step, u, length=3))(u)
    for _ in range(3):
        for name in ("Adv", "Chem"):
            part = esa.select(prog, terms=[esa.TermOrigin(component=name)])
            u = u + 0.01 * part(u, none, p, 0.0, esa.default_forcing_set(prog))
    assert_same_fields(prog, np.asarray(found), u, TRANSCENDENTAL)


# --------------------------------------------------------------------------- #
# Refusals
# --------------------------------------------------------------------------- #


def test_a_kept_term_of_a_state_left_out_is_refused(jax) -> None:
    prog = program_of(TWO_OPERATORS)
    with pytest.raises(RangeRestrictionError) as caught:
        esa.select(prog, writes=["Chem.O3"])
    assert caught.value.code == "range_selection_writes_incomplete"
    assert caught.value.variable == "Chem.NO2"
    for origin in ("component 'Chem'", "component 'Adv'", "coupling 0"):
        assert origin in str(caught.value)


def test_writes_is_a_list_of_names(jax) -> None:
    with pytest.raises(TypeError, match="'all' or a list of state names"):
        esa.select(program_of(TWO_OPERATORS), writes="Chem.O3")


def test_selection_reuses_operand_shapes(jax, monkeypatch):
    from earthsci_ast import prepared_system

    infer = prepared_system.operand_shapes
    calls = 0

    def counted(*args):
        nonlocal calls
        calls += 1
        return infer(*args)

    scaled = op("*", "k", op("const", value=[1, 2]))
    joined = op("concat", scaled, op("const", value=[3, 4]), axis=0)
    built = problem(document(rhs=joined))

    # rhs_program prepares its own system for derivative selection.
    monkeypatch.setattr(prepared_system, "operand_shapes", counted)
    prog = esa.rhs_program(built)
    part = esa.select(prog, terms=[esa.TermOrigin(component="M")])
    values = {}
    for block in part.state_layout:
        values[block.name] = np.zeros(block.shape)
    add(values, part, whole(part, global_fields(part)))
    np.testing.assert_allclose(values["M.u"], [-0.3, -0.6, 3, 4])
    assert calls == 1
