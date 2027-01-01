"""``EsioDocumentProvider.sample_times``: the anchors of the source records a
provider's sample holds, checked against the records the sample delivers. Every
file here encodes its record in its values, so the record a sample read is known
from the sample alone. Mirrors the Rust ``tests/esio_sample_times.rs`` and the
Julia ``test/provider_sample_times_test.jl``."""

from __future__ import annotations

import datetime as _dt

import numpy as np
import pytest

esio = pytest.importorskip("earthsciio")
if not hasattr(esio, "source_from_esm"):
    pytest.skip("earthsciio predates source_from_esm", allow_module_level=True)
netCDF4 = pytest.importorskip("netCDF4")

from earthsci_ast.data_sources.esio_provider import (  # noqa: E402
    EsioDocumentProvider,
    providers_from_document,
)
from earthsci_ast.errors import SimulationError  # noqa: E402

UTC = _dt.timezone.utc


def _utc(*a):
    return _dt.datetime(*a, tzinfo=UTC)


def _write(path, records):
    """A file holding ``NOX(TSTEP, ROW)``, record ``r`` being ``[10 r, 10 r + 1]``."""
    with netCDF4.Dataset(path, "w", format="NETCDF3_CLASSIC") as ds:
        ds.createDimension("TSTEP", len(records))
        ds.createDimension("ROW", 2)
        v = ds.createVariable("NOX", "f4", ("TSTEP", "ROW"))
        v[:] = np.array([[10.0 * r, 10.0 * r + 1] for r in records], dtype="f4")


def _doc(source):
    """Two parameters reading source ``S``: ``Emis.pair`` receives two records
    per sample (its first axis is a record axis), ``Emis.single`` one."""

    def param(shape):
        return {
            "type": "parameter",
            "units": "mol/s",
            "shape": shape,
            "update": {"kind": "data", "source": "S", "from": {"file_variable": "NOX"}},
        }

    return {
        "esm": "2.0.0",
        "index_sets": {
            "rec": {"kind": "interval", "size": 2, "records": True},
            "row": {"kind": "interval", "size": 2},
        },
        "data_sources": {"S": {"kind": "grid", "metadata": {"esio_format": "netcdf"}, **source}},
        "models": {
            "Emis": {"variables": {"pair": param(["rec", "row"]), "single": param(["row"])}}
        },
    }


def _check(provider, when, anchor):
    """``sample_times(when)``, after checking it against the records (and, for
    two, the time coordinate) of what the provider delivers at ``when``."""
    times = provider.sample_times(when)
    values = provider.refresh(when)
    t = (when - provider.time_origin).total_seconds()
    np.testing.assert_array_equal(values, provider.sample(t))
    rows = np.atleast_2d(values)
    np.testing.assert_array_equal(rows[:, 1], rows[:, 0] + 1)
    assert times == [anchor(int(r) // 10) for r in rows[:, 0]]
    if provider.records_per_sample == 2:
        coord = provider._inner.refresh(when).coords["TSTEP"].data
        assert [x.timestamp() for x in times] == coord.tolist()
    return times


# --- an hourly source anchored at :30 ---------------------------------------- #

#: The run window, neither end of which is an anchor.
WINDOW = (_utc(2016, 1, 1, 3), _utc(2016, 1, 1, 6))


def _hour(g):
    """The anchor of hourly record ``g``, counted from the first (00:30Z)."""
    return _utc(2016, 1, 1, 0, 30) + _dt.timedelta(hours=g)


def _hourly_doc(tmp_path, end="2016-01-03T00:30:00Z"):
    """Hourly records from 00:30Z in daily files of 24 (each anchored at 00:30),
    two days of them; ``end`` is the source's declared end."""
    for day in range(2):
        _write(tmp_path / f"h_2016010{day + 1}.ncf", range(24 * day, 24 * day + 24))
    return _doc(
        {
            "source": {"url_template": f"file://{tmp_path}/h_{{date:%Y%m%d}}.ncf"},
            "temporal": {
                "start": "2016-01-01T00:30:00Z",
                "end": end,
                "file_period": "P1D",
                "frequency": "PT1H",
                "records_per_file": 24,
                "time_variable": "TSTEP",
            },
        }
    )


def _build(doc, tmp_path, window=WINDOW):
    return providers_from_document(doc, cache_root=str(tmp_path / "cache"), window=window)


def _unread(*_a, **_k):
    raise AssertionError("the anchors were to be found without reading a sample")


@pytest.mark.parametrize(
    ("when", "records"),
    [
        (_utc(2016, 1, 1, 4, 10), [3, 4]),  # between two anchors
        (_hour(4), [4, 5]),  # at an anchor
        (WINDOW[0], [2, 3]),  # the record in effect at the window's start, before it
        (_utc(2016, 1, 1, 5, 45), [5, 6]),  # the successor is past the window's end
        (_utc(2016, 1, 1, 23, 40), [23, 24]),  # the successor is in the next file
    ],
)
def test_two_records_are_the_one_in_effect_and_its_successor(tmp_path, when, records):
    pair = _build(_hourly_doc(tmp_path), tmp_path)["Emis.pair"]
    assert _check(pair, when, _hour) == [_hour(g) for g in records]


def test_the_anchors_are_on_the_clock_of_the_refresh_times(tmp_path):
    pair = _build(_hourly_doc(tmp_path), tmp_path)["Emis.pair"]
    assert pair.refresh_times() == [_hour(3), _hour(4), _hour(5)]
    assert pair.sample_times(_hour(4)) == pair.refresh_times()[1:]
    # a naive instant is UTC, and another zone's is the same instant
    naive = _hour(4).replace(tzinfo=None)
    zoned = _hour(4).astimezone(_dt.timezone(_dt.timedelta(hours=-6)))
    for when in (naive, zoned):
        assert pair.sample_times(when) == [_hour(4), _hour(5)]


def test_one_record_is_the_one_in_effect_and_is_found_without_a_read(tmp_path, monkeypatch):
    single = _build(_hourly_doc(tmp_path), tmp_path)["Emis.single"]
    cases = [(WINDOW[0], 2), (_utc(2016, 1, 1, 4, 10), 3), (_hour(4), 4)]
    for when, g in cases:
        assert _check(single, when, _hour) == [_hour(g)]
    monkeypatch.setattr(single._inner, "refresh", _unread)
    for when, g in cases:
        assert single.sample_times(when) == [_hour(g)]


def test_at_the_sources_end_the_last_record_is_listed_twice(tmp_path, monkeypatch):
    # The source ends at 06:30Z, so the record of 05:30 has no successor.
    pair = _build(_hourly_doc(tmp_path, end="2016-01-01T06:30:00Z"), tmp_path)["Emis.pair"]
    when = _utc(2016, 1, 1, 5, 45)
    assert _check(pair, when, _hour) == [_hour(5), _hour(5)]
    assert _check(pair, _hour(4), _hour) == [_hour(4), _hour(5)]
    monkeypatch.setattr(pair._inner, "refresh", _unread)
    assert pair.sample_times(when) == [_hour(5), _hour(5)]


def test_a_missing_successor_file_lists_the_record_twice(tmp_path):
    doc = _hourly_doc(tmp_path)
    (tmp_path / "h_20160102.ncf").unlink()
    pair = _build(doc, tmp_path)["Emis.pair"]
    assert _check(pair, _hour(23), _hour) == [_hour(23), _hour(23)]


def test_a_record_table_column_holds_its_tables_record(tmp_path):
    doc = _hourly_doc(tmp_path)
    doc["data_sources"]["S"]["record_filter"] = {"require_finite": ["NOX"]}
    del doc["models"]["Emis"]["variables"]["pair"]
    single = _build(doc, tmp_path)["Emis.single"]
    for when, g in [(WINDOW[0], 2), (_utc(2016, 1, 1, 4, 10), 3), (_hour(5), 5)]:
        assert _check(single, when, _hour) == [_hour(g)]


@pytest.mark.parametrize("key", ["Emis.pair", "Emis.single"])
def test_an_instant_before_the_first_record_is_refused(tmp_path, key):
    provider = _build(_hourly_doc(tmp_path), tmp_path)[key]
    when = _hour(0) - _dt.timedelta(seconds=1)
    with pytest.raises(ValueError, match="precedes the source's first record"):
        provider.sample_times(when)
    with pytest.raises(ValueError):
        provider.refresh(when)


# --- a monthly (calendar) source --------------------------------------------- #


def test_a_monthly_source_holds_calendar_months(tmp_path):
    for m in range(1, 5):
        _write(tmp_path / f"m_{m:02d}.ncf", [m])
    doc = _doc(
        {
            "source": {"url_template": f"file://{tmp_path}/m_{{date:%m}}.ncf"},
            "temporal": {
                "start": "2016-01-01T00:00:00Z",
                "end": "2016-05-01T00:00:00Z",
                "file_period": "P1M",
                "frequency": "P1M",
                "records_per_file": 1,
                "time_variable": "TSTEP",
            },
        }
    )
    provs = _build(doc, tmp_path, window=(_utc(2016, 1, 1), _utc(2016, 4, 1)))

    def month(m):
        return _utc(2016, m, 1)

    # February through its leap day
    assert _check(provs["Emis.single"], _utc(2016, 2, 29, 23), month) == [month(2)]
    pair = provs["Emis.pair"]
    assert _check(pair, _utc(2016, 2, 15), month) == [month(2), month(3)]
    # April is past the window's end
    assert _check(pair, _utc(2016, 3, 20), month) == [month(3), month(4)]


# --- providers that hold no timed record, or cannot report one --------------- #


def test_a_const_provider_holds_no_timed_record(tmp_path):
    with netCDF4.Dataset(tmp_path / "c.ncf", "w", format="NETCDF3_CLASSIC") as ds:
        ds.createDimension("ROW", 2)
        ds.createVariable("NOX", "f4", ("ROW",))[:] = [7.0, 8.0]
    doc = _doc({"source": {"url_template": f"file://{tmp_path}/c.ncf"}})
    del doc["models"]["Emis"]["variables"]["pair"]
    single = _build(doc, tmp_path)["Emis.single"]
    assert single.is_const
    assert single.sample_times(WINDOW[0]) == []
    np.testing.assert_array_equal(single.sample(), [7.0, 8.0])


def test_a_time_varying_source_without_a_cadence_to_read_is_refused():
    class Opaque:
        is_const = False

    with pytest.raises(SimulationError, match="Emis.x.*sample_times"):
        EsioDocumentProvider("Emis.x", Opaque()).sample_times(WINDOW[0])
