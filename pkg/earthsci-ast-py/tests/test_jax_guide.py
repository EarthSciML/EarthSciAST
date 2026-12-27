"""The code of the guide ``docs/api/guides/python-jax.md`` runs."""

from __future__ import annotations

import re

import numpy as np
import pytest
from conftest import REPO_ROOT

import earthsci_ast as esa


def test_the_code_of_the_guide_runs(jax, monkeypatch: pytest.MonkeyPatch) -> None:
    text = (REPO_ROOT / "docs" / "api" / "guides" / "python-jax.md").read_text()
    monkeypatch.chdir(REPO_ROOT)
    names: dict = {}
    blocks = re.findall(r"```python\n(.*?)```", text, re.S)
    for block in blocks:
        exec(block, names)
    assert names["sol"].retcode == esa.ReturnCode.Success
    np.testing.assert_allclose(names["stepped"], names["u"] + 0.01 * names["du"], rtol=1e-13)
    assert not np.array_equal(names["du_later"], names["du"])
    assert [block.owned[1] for block in names["blocks"]] == [(3, 4), (3, 4)]
    assert np.isfinite(names["value"]).all()
