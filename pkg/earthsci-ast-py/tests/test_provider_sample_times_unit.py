"""Exercise sample_times without the optional EarthSciIO reader."""

import datetime as dt
from types import SimpleNamespace
from unittest.mock import Mock

import pytest

from earthsci_ast.data_sources.esio_provider import EsioDocumentProvider
from earthsci_ast.errors import SimulationError

RECORD = dt.datetime(2016, 1, 1, 3, 30, tzinfo=dt.timezone.utc)
SUCCESSOR = RECORD + dt.timedelta(hours=1)


@pytest.mark.parametrize(
    ("count", "end", "coords", "expected"),
    [
        (1, None, None, [RECORD]),
        (2, SUCCESSOR, None, [RECORD, RECORD]),
        (2, None, [0, 1], [RECORD, SUCCESSOR]),
        (2, None, [0, 0], [RECORD, RECORD]),
    ],
)
def test_sample_times_uses_cadence_and_checks_for_a_missing_successor(count, end, coords, expected):
    temporal = SimpleNamespace(
        start=RECORD,
        end=end,
        time_dim="TSTEP",
        record_anchor=Mock(return_value=RECORD),
        next_record_anchor=Mock(return_value=SUCCESSOR),
    )
    inner = SimpleNamespace(is_const=False, loader=SimpleNamespace(temporal=temporal))
    if coords is not None:
        inner.refresh = Mock(
            return_value=SimpleNamespace(coords={"TSTEP": SimpleNamespace(data=coords)})
        )
    provider = EsioDocumentProvider("Emis.x", inner, records_per_sample=count)
    when = RECORD + dt.timedelta(minutes=40)
    assert provider.sample_times(when.replace(tzinfo=None)) == expected
    temporal.record_anchor.assert_called_once_with(when)
    if coords is not None:
        inner.refresh.assert_called_once_with(when)


def test_a_time_varying_source_without_a_cadence_to_read_is_refused():
    class Opaque:
        is_const = False

    with pytest.raises(SimulationError, match="Emis.x.*sample_times"):
        EsioDocumentProvider("Emis.x", Opaque()).sample_times(RECORD)
