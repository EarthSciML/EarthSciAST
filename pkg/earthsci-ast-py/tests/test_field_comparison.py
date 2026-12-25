"""The comparisons of the conformance tests see a difference just above their
tolerance and accept one just below it."""

from __future__ import annotations

from types import SimpleNamespace

import numpy as np
import pytest
from array_program_helpers import ALGEBRAIC, assert_field
from public_program_helpers import assert_same_fields

FIELD = np.array([4.0, 0.0, -1.0])


@pytest.mark.parametrize("element", [0, 1, 2])
def test_a_field_is_compared_at_its_largest_magnitude(element: int) -> None:
    found = FIELD.copy()
    found[element] += 0.5 * ALGEBRAIC * 4.0
    assert_field(found, FIELD, ALGEBRAIC)
    found[element] = FIELD[element] + 2.0 * ALGEBRAIC * 4.0
    with pytest.raises(AssertionError):
        assert_field(found, FIELD, ALGEBRAIC)


@pytest.mark.parametrize("found", [[4.0, 0.0], [4.0, np.nan, -1.0], [np.inf, 0.0, -1.0]])
def test_another_shape_or_a_value_that_is_not_finite_is_no_match(found: list[float]) -> None:
    with pytest.raises(AssertionError):
        assert_field(found, FIELD, 1.0)


def test_each_variable_is_compared_at_its_own_magnitude() -> None:
    """An error that is small beside another variable is still an error."""
    blocks = [
        SimpleNamespace(name="large", offset=0, shape=(2,)),
        SimpleNamespace(name="small", offset=2, shape=(1,)),
    ]
    program = SimpleNamespace(state_layout=blocks)
    expected = np.array([1e6, 1e6, 1.0])
    assert_same_fields(program, expected + [1e-8, 0.0, 0.0], expected, ALGEBRAIC)
    with pytest.raises(AssertionError, match="small"):
        assert_same_fields(program, expected + [0.0, 0.0, 1e-8], expected, ALGEBRAIC)
