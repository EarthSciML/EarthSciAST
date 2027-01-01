"""Adapter: serve an ESS ``LoaderField`` through a real EarthSciIO ``Provider``.

ESS keeps its in-tree :class:`~earthsci_ast.data_sources.provider.LoadDataProvider`
as the default and does **not** import ``earthsciio`` on that path (the rigs are
deliberately decoupled — see provider.py). This module is the opt-in bridge:
:func:`esio_provider_factory` matches the ESS ``provider_factory`` contract
``(LoaderField, window) -> Provider`` and returns a real ``earthsciio.Provider``,
so a caller can run the loader seam through EarthSciIO's transport + content-
addressed cache (+ CDS, etc.)::

    from earthsci_ast.data_sources.esio_provider import esio_provider_factory
    prob = esm_problem(flat, tspan, provider_factory=esio_provider_factory)
    sol = solve(prob)

It is intentionally NOT the default factory: EarthSciIO is an optional
dependency, and wiring it unconditionally would couple ESS to it, so it stays
caller-selected. A source's reader is :func:`reader_format`'s (esm-spec §8.1.1).
"""

from __future__ import annotations

import datetime as _dt
import sys
import threading
from collections.abc import Mapping
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

import numpy as np

from ..errors import DataSourceReaderUnresolvedError, SimulationError
from ..pushdown_rewrite import parse_select_axes
from .variables import apply_unit_conversion, parse_unit_conversion

Window = tuple[_dt.datetime, _dt.datetime]


if TYPE_CHECKING:  # structural contract only — no runtime import of earthsciio/ESS.
    from collections.abc import Sequence
    from typing import Protocol

    class SourceLike(Protocol):
        """The ESS ``DataSourceLocation`` attribute surface this adapter reads."""

        url_template: str
        mirrors: Sequence[str]

    class VariableLike(Protocol):
        """The ESS ``DataSourceBinding`` attribute surface this adapter reads."""

        file_variable: str | None

    class TemporalLike(Protocol):
        """The ESS ``DataSourceTemporal`` attribute surface this adapter reads."""

        start: str | None
        end: str | None
        file_period: str | None
        frequency: str | None
        time_variable: str | None

    class LoaderLike(Protocol):
        """The ESS ``DataSource`` attribute surface this adapter reads. It has no
        ``variables`` map from 1.0.0: the per-variable binding lives on the
        consuming parameter, which is what a ``LoaderField`` describes."""

        name: str
        metadata: Mapping[str, Any]
        source: SourceLike
        temporal: TemporalLike | None

    class FieldLike(Protocol):
        """The ESS ``LoaderField`` attribute surface this adapter reads."""

        name: str
        var: str
        data_source: LoaderLike


#: The readers inferred from a ``url_template``'s extension (esm-spec §8.1.1).
_READER_BY_EXTENSION = {"nc": "netcdf", "tif": "geotiff", "tiff": "geotiff", "csv": "csv"}


def reader_format(metadata: Any, url_template: Any) -> str | None:
    """The EarthSciIO reader for a data source (esm-spec §8.1.1), or ``None``.

    A non-empty ``metadata.esio_format`` wins. Otherwise the reader is inferred
    from the extension of the resolved ``url_template``: cut at the first ``?`` or
    ``#``, the text after the last ``.``, compared ignoring ASCII case. An
    extension holding a ``/``, ``{`` or ``}`` is none, and only ``.nc``,
    ``.tif``, ``.tiff`` and ``.csv`` name a reader. The one resolution used by
    :func:`providers_from_document` and :func:`to_esio_loader`.
    """
    fmt = metadata.get("esio_format") if isinstance(metadata, Mapping) else None
    if isinstance(fmt, str) and fmt:
        return fmt
    if not isinstance(url_template, str):
        return None
    path = url_template
    for stop in "?#":
        path = path.split(stop, 1)[0]
    _, dot, ext = path.rpartition(".")
    if not dot or any(c in ext for c in "/{}"):
        return None
    return _READER_BY_EXTENSION.get(ext.lower())


def _temporal_field(temporal: Any, name: str) -> Any:
    """One field of a temporal block, whether it arrives as a typed object or as
    the raw JSON mapping ``providers_from_document`` works in.

    Both shapes reach :func:`_to_esio_temporal`. Reading only attributes made a
    mapping answer ``None`` to everything, so a declared cadence silently
    degraded to CONST rather than raising — the failure mode this whole function
    exists to avoid.
    """
    if isinstance(temporal, Mapping):
        return temporal.get(name)
    return getattr(temporal, name, None)


def _to_esio_temporal(temporal: TemporalLike | Mapping | None) -> Any:
    """Convert an ESS ``DataSourceTemporal`` to an ``earthsciio.SourceTemporal``
    (``None`` for a CONST loader)."""
    if temporal is None:
        return None
    import earthsciio as esio

    from .time_resolution import _coerce_datetime, parse_iso_duration

    start = _temporal_field(temporal, "start")
    if not start:
        return None  # no anchor ⇒ treat as CONST

    def _dur(spec):
        if not spec:
            return None
        # An EarthSciIO with calendar cadences takes the ISO period itself, so a
        # `P1M` source steps by calendar months (EarthSciIO
        # spec/esm-sources.md §2); an older one gets the mean-length seconds.
        if hasattr(esio, "CalendarPeriod"):
            parse_iso_duration(spec)  # the same grammar check as before
            return esio.CalendarPeriod.parse(spec)
        return _dt.timedelta(seconds=parse_iso_duration(spec).approximate_seconds())

    freq = _dur(_temporal_field(temporal, "frequency"))
    file_period = _dur(_temporal_field(temporal, "file_period")) or freq
    if freq is None:
        freq = file_period
    if freq is None or file_period is None:
        raise ValueError(
            "EarthSciIO temporal needs frequency + file_period; "
            f"loader temporal has frequency={_temporal_field(temporal, 'frequency')!r} "
            f"file_period={_temporal_field(temporal, 'file_period')!r}"
        )
    kwargs = {"start": _coerce_datetime(start), "frequency": freq, "file_period": file_period}
    end = _temporal_field(temporal, "end")
    if end:
        kwargs["end"] = _coerce_datetime(end)
    time_var = _temporal_field(temporal, "time_variable")
    if time_var:
        kwargs["time_dim"] = time_var
    return esio.SourceTemporal(**kwargs)


def _cds_metadata(dl: LoaderLike) -> dict | None:
    """The loader's ``metadata.cds`` block (a CDS dataset descriptor), or ``None``.

    A loader opts into the CDS request path by carrying ``metadata.cds`` with a
    ``dataset`` id (e.g. ``reanalysis-era5-pressure-levels``) — parallel to the
    ``metadata.url_defaults`` that drives the ArcGIS bbox fills. ESS stays generic
    (it does not hard-code ERA5); it only sees "this loader resolves to CDS
    dataset X", and the esio-side ``era5`` request builder fills in the rest.
    """
    meta = getattr(dl, "metadata", None) or {}
    cds = meta.get("cds")
    if isinstance(cds, dict) and cds.get("dataset"):
        return cds
    return None


def _bbox_from_target(target: Any) -> tuple[float, float, float, float]:
    """``(min_lon, min_lat, max_lon, max_lat)`` of the target grid's lon/lat env."""
    import numpy as np

    lon = np.asarray(target.center_lon)
    lat = np.asarray(target.center_lat)
    return float(lon.min()), float(lat.min()), float(lon.max()), float(lat.max())


def _window_bounds(window: Window | None) -> tuple[Any, Any]:
    """``(start, end)`` datetimes from a ``simulate`` loader window — a
    ``(start, end)`` tuple/list or an object exposing ``.start``/``.end`` — or
    ``(None, None)`` when absent."""
    if window is None:
        return None, None
    if isinstance(window, (tuple, list)) and len(window) == 2:
        return window[0], window[1]
    return getattr(window, "start", None), getattr(window, "end", None)


def _to_esio_cds_loader(
    field: FieldLike, target: Any, window: Window | None, cds: dict, fmt: str
) -> Any:
    """Project a ``metadata.cds`` loader onto a CDS-backed ``earthsciio.DataSource``.

    Builds a per-anchor ``cds://<dataset>?<request>`` URL resolver via the esio
    ``era5`` request builder: the ``area`` comes from the simulation domain
    (``target``), the variable list maps the loader's NetCDF short names to CDS
    long names, and the pressure levels come from ``metadata.cds.pressure_levels``
    (else the full ERA5 set). The registered ``cds`` transport performs the
    submit/poll/download against ``~/.cdsapirc`` credentials.
    """
    import calendar

    import earthsciio as esio
    from earthsciio import era5 as esio_era5

    dl = field.data_source
    dataset = cds["dataset"]
    if dataset != esio_era5.ERA5_DATASET:
        raise NotImplementedError(
            f"no CDS request builder for dataset {dataset!r}; only "
            f"{esio_era5.ERA5_DATASET!r} is wired (earthsciio.era5)."
        )
    if target is None:
        raise ValueError(
            f"CDS loader {getattr(dl, 'name', field.name)!r} needs a spatial target "
            "to build the CDS 'area'; pass provider_factory with target= "
            "(simulate threads it from the domain)."
        )

    # NetCDF short names (what the file/reader carries) -> CDS long request names.
    # ONE field, one file variable: from 1.0.0 the binding is the consuming
    # parameter's, so a provider reads exactly the variable that parameter names.
    short_to_long = {short: long for long, short in esio_era5.ERA5_VARIABLES.items()}
    file_vars = [v for v in [getattr(field, "var", None)] if v]
    long_vars = [short_to_long[v] for v in file_vars if v in short_to_long]
    if not long_vars:
        raise ValueError(
            f"no CDS variables resolved from loader file_variables {file_vars!r}; "
            f"known ERA5 short names: {sorted(short_to_long)}"
        )

    min_lon, min_lat, max_lon, max_lat = _bbox_from_target(target)
    area = esio_era5.era5_area_from_bbox(min_lon, min_lat, max_lon, max_lat)
    levels = [int(p) for p in (cds.get("pressure_levels") or esio_era5.ERA5_PRESSURE_LEVELS_HPA)]

    # Calendar-correct months + day-trim from the simulation WINDOW when it is
    # available. This both (a) trims the request to the days actually simulated —
    # the whole-month request (all days × 24 h × 37 levels × 16 vars) blows past
    # the CDS cost limit — and (b) fixes a month error: the esio Provider's
    # file-period anchor drifts off calendar for ERA5's 1940 availability start
    # (P1M is approximated as a fixed-seconds period), so a November sim time can
    # resolve to an October anchor. era5_months_in_span computes the months from
    # the window by the calendar, ±3 h buffer. Without a window we fall back to
    # the anchor's whole month (the legacy path; used by unit tests).
    w_start, w_end = _window_bounds(window)
    months = (
        esio_era5.era5_months_in_span(w_start, w_end)
        if (w_start is not None and w_end is not None)
        else None
    )

    def url(anchor: _dt.datetime) -> str:
        # ERA5 files are monthly (one cds:// per (year, month) → one CDS job +
        # cached blob). With a window, request only its calendar month(s)/days;
        # pick the window month nearest the (possibly drifting) provider anchor.
        if months:
            year, month, days = min(
                months,
                key=lambda ym: abs((ym[0] * 12 + ym[1]) - (anchor.year * 12 + anchor.month)),
            )
        else:
            year, month = anchor.year, anchor.month
            days = list(range(1, calendar.monthrange(year, month)[1] + 1))
        return esio_era5.era5_cds_url(year, month, days, long_vars, levels, area)

    return esio.DataSource(
        name=getattr(dl, "name", field.name),
        format=fmt,
        url=url,
        variables=file_vars,
        temporal=_to_esio_temporal(getattr(dl, "temporal", None)),
    )


def to_esio_loader(field: FieldLike, target: Any = None, window: Window | None = None) -> Any:
    """Project an ESS ``LoaderField`` onto an ``earthsciio.DataSource``.

    ``target`` is the simulation's lon/lat target grid; when present it fills the
    domain-derived URL parameters — the ArcGIS ImageServer ``{bbox…}``/image-size
    placeholders for the GeoTIFF loaders (LANDFIRE / USGS 3DEP), and the CDS
    ``area`` for a ``metadata.cds`` loader (ERA5). ``window`` is the simulation's
    absolute ``(start, end)`` time window; a CDS loader uses it to request only
    the calendar months/days actually simulated. A ``metadata.cds`` loader takes
    the CDS branch (:func:`_to_esio_cds_loader`), using ``metadata.esio_format``
    before its CDS reader setting or NetCDF default. Other loaders expand
    ``source.url_template`` directly.
    """
    dl = field.data_source
    src = dl.source
    template = src.url_template
    name = getattr(dl, "name", field.name)
    cds = _cds_metadata(dl)
    # The CDS branch reads a generated request URL instead of the template.
    fmt = reader_format(getattr(dl, "metadata", None), template if cds is None else None)
    if cds is not None:
        if fmt is None:
            fmt = str(cds.get("format", "netcdf"))
        return _to_esio_cds_loader(field, target, window, cds, fmt)

    import earthsciio as esio

    from .provider import _static_url_substitutions
    from .url_template import expand_with_mirrors

    mirrors = list(getattr(src, "mirrors", []) or [])
    # constant url fills (version/product) + the domain-derived WGS84 bbox/image
    # size for the server-side-subsetting GeoTIFF loaders (now readable: gap G3).
    consts = _static_url_substitutions(dl, target=target)

    def url(anchor: _dt.datetime) -> str:
        return expand_with_mirrors(template, mirrors, date=anchor, variables=consts)[0]

    variables = [v for v in [getattr(field, "var", None)] if v]
    if fmt is None:
        raise DataSourceReaderUnresolvedError(name)
    return esio.DataSource(
        name=name,
        format=fmt,
        url=url,
        variables=variables,
        temporal=_to_esio_temporal(getattr(dl, "temporal", None)),
    )


# --------------------------------------------------------------------------- #
# The DECLARED loader semantics (esm-spec §8.9) this module honours:
# ``reader_options`` (handed to the reader verbatim), a per-variable ``codes``
# map, a loader ``record_filter``, a per-axis ``select`` and the loader's own
# ``extent``. Everything here is read off the DOCUMENT — none of it is a
# caller-side transform any more. Mirrors the Rust
# ``earthsci_ast::esio_provider`` and the Julia EarthSciIO extension.
# --------------------------------------------------------------------------- #


@dataclass
class _CodeMap:
    """A loader variable's declared string→number code map (``codes``)."""

    map: dict[str, float]
    case_insensitive: bool = False
    #: ``"drop"`` (drop the whole RECORD), ``"error"``, or a substitute number.
    unmapped: Any = "error"

    def lookup(self, raw: Any, var: str) -> float | None:
        """The code for one raw cell, or ``None`` when it is unmapped and the
        declared policy is to drop the record."""
        key = str(raw).strip()
        if self.case_insensitive:
            key = key.upper()
        if key in self.map:
            return self.map[key]
        if self.unmapped == "drop":
            return None
        if self.unmapped == "error":
            raise ValueError(
                f"loader variable {var!r}: value {str(raw)!r} is not in its declared "
                f'`codes` map (set codes.unmapped to "drop" or a number to accept it)'
            )
        return float(self.unmapped)


@dataclass
class _ColumnSpec:
    """One column of a record-table loader: where it comes from and how its
    cells become numbers."""

    name: str
    file_variable: str
    codes: _CodeMap | None = None
    #: The declared ``unit_conversion`` (esm-spec §8.5), parsed; ``None`` when
    #: the variable declares none.
    unit_conversion: Any = None


def _is_text(arr: Any) -> bool:
    """Whether a decoded column carries text (the FF10 POLID case) rather than
    numbers — the distinction ``codes`` exists for."""
    a = np.asarray(arr)
    if a.dtype.kind in ("U", "S"):
        return True
    return a.dtype.kind == "O" and a.size > 0 and isinstance(a.reshape(-1)[0], (str, bytes))


def _widen(name: str, data: Any) -> np.ndarray:
    """Widen one numeric column to float64.

    A text column with NO ``codes`` map is a modelling mistake, not a silent
    drop: a loader wired to feed a model variable from a text column should
    fail at the boundary, never as an absent forcing much later
    (FORMAT-08-A-007).
    """
    if _is_text(data):
        raise ValueError(
            f"loader variable {name!r} decoded as strings; a model forcing must be "
            f"numeric (declare a `codes` map for it)"
        )
    return np.asarray(data, dtype=float)


class _RecordTable:
    """A record-table loader's decode, SHARED by its per-variable providers.

    A loader that declares a ``record_filter`` or a ``codes`` map is a TABLE,
    not a bag of independent arrays: which rows survive is a property of the
    whole RECORD, so every column must be filtered by the same mask or the
    columns silently misalign. That forces one decode — this object — rather
    than one per variable, which also means the 69 MB FF10 zip is unzipped and
    parsed once for all eight of its columns instead of eight times.

    Decoded lazily on first use and then held: EsmProblem construction samples the
    providers one after another, and the second one must not re-read. A
    time-varying table is decoded per record anchor (see :meth:`_materialize`).
    """

    def __init__(
        self,
        loader_name: str,
        loader: Any,
        cache: Any,
        columns: list[_ColumnSpec],
        require_finite: list[str],
        window: tuple[_dt.datetime, _dt.datetime] | None = None,
    ) -> None:
        self.loader_name = loader_name
        self.loader = loader
        self.cache = cache
        self.columns = list(columns)
        self.require_finite = list(require_finite)
        self.window = window
        self._lock = threading.Lock()
        self._provider: Any = None
        #: The record anchor the held decode is for (``None`` for a const source).
        self._key: Any = None
        self._decoded: dict[str, np.ndarray] | None = None

    @property
    def temporal(self) -> Any:
        return getattr(self.loader, "temporal", None)

    def column(self, name: str, when: _dt.datetime | None = None) -> np.ndarray:
        """The filtered column for loader variable ``name`` at the absolute UTC
        instant ``when`` (ignored for a const source)."""
        cols = self._materialize(when)
        if name not in cols:
            raise ValueError(
                f"loader {self.loader_name!r} has no column {name!r} (declared: {sorted(cols)})"
            )
        return cols[name]

    def _materialize(self, when: _dt.datetime | None) -> dict[str, np.ndarray]:
        """The decode for ``when``'s record anchor.

        A time-varying table is keyed by the source's record anchor (the last
        refresh anchor at or before ``when``); a const one has a single key.
        Only the most recent decode is held, so memory stays bounded while every
        column served for one instant comes from the same decode.
        """
        temporal = self.temporal
        if temporal is None:
            key = None
        else:
            if when is None:
                raise ValueError(
                    f"loader {self.loader_name!r} is time-varying; its record table "
                    f"is decoded at an instant, and none was given"
                )
            key = temporal.record_anchor(when)
        with self._lock:
            if self._decoded is None or self._key != key:
                self._decoded = None  # drop the old decode before reading the next
                self._decoded = self._decode(when)
                self._key = key
            return self._decoded

    def _decode(self, when: _dt.datetime | None) -> dict[str, np.ndarray]:
        import earthsciio as esio

        if self._provider is None:
            self._provider = esio.Provider(self.loader, self.cache, self.window)
        if self.temporal is None:
            nds = self._provider.materialize()
        else:
            # The stateless sampler: no provider buffer, just the record at `when`.
            nds = self._provider.sample_at(when)

        # Raw columns (unfiltered), plus the per-record keep mask the `codes`
        # drops and the finite requirement build up.
        raw: dict[str, np.ndarray] = {}
        keep: np.ndarray | None = None
        nrec: int | None = None
        for spec in self.columns:
            if spec.file_variable not in nds:
                raise ValueError(
                    f"loader {self.loader_name!r}: the reader returned no column "
                    f"{spec.file_variable!r} for variable {spec.name!r}"
                )
            f = nds[spec.file_variable]
            if len(f.shape) != 1:
                raise ValueError(
                    f"loader {self.loader_name!r} declares a record filter, but "
                    f"variable {spec.name!r} is rank {len(f.shape)} "
                    f"({list(f.shape)}); a record filter needs a single record axis"
                )
            n = int(f.shape[0])
            if nrec is None:
                nrec, keep = n, np.ones(n, dtype=bool)
            elif nrec != n:
                raise ValueError(
                    f"loader {self.loader_name!r}: column {spec.name!r} has {n} "
                    f"records but an earlier column has {nrec}; the reader did not "
                    f"return one aligned table"
                )
            assert keep is not None  # sized with the first column
            if spec.codes is None:
                raw[spec.name] = _widen(spec.name, f.data)
                continue
            if not _is_text(f.data):
                raise ValueError(
                    f"loader {self.loader_name!r} variable {spec.name!r} declares "
                    f"`codes`, but the column decoded as "
                    f"{np.asarray(f.data).dtype}; a code map maps a TEXT column "
                    f"to numbers"
                )
            values = np.empty(n, dtype=float)
            for i, cell in enumerate(f.data):
                code = spec.codes.lookup(cell, spec.name)
                if code is None:
                    keep[i] = False
                    values[i] = np.nan
                else:
                    values[i] = code
            raw[spec.name] = values

        n = nrec or 0
        if keep is None:
            keep = np.ones(0, dtype=bool)
        # `require_finite` names FILE variables (esm-spec §8.9): from 1.0.0 a
        # source declares no variables of its own, so the filter is stated in the
        # reader's vocabulary. Resolve it there -- through a bound parameter's
        # already-decoded column when one reads it, and straight from the reader
        # otherwise, since a source may filter on a column no parameter reads.
        by_file: dict[str, np.ndarray] = {}
        for spec in self.columns:
            by_file.setdefault(spec.file_variable, raw[spec.name])
        for name in self.require_finite:
            if name in by_file:
                col = by_file[name]
            elif name in nds:
                col = _widen(name, nds[name].data)
            else:
                raise ValueError(
                    f"loader {self.loader_name!r}: record_filter.require_finite "
                    f"names file variable {name!r}, which the source does not "
                    f"deliver"
                )
            if len(col) != n:
                raise ValueError(
                    f"loader {self.loader_name!r}: record_filter.require_finite "
                    f"column {name!r} has {len(col)} records but the table has {n}"
                )
            keep &= np.isfinite(col)

        kept = int(keep.sum())
        out = {name: col[keep] for name, col in raw.items()}
        if kept != n:
            # The record count IS the loader's extent, so say what was dropped.
            print(
                f"  [esio] loader {self.loader_name!r}: {n} records read, {kept} "
                f"kept by its declared record filter",
                file=sys.stderr,
                flush=True,
            )
        return out


def _apply_axes(key: str, arr: np.ndarray, axes: list[Any]) -> np.ndarray:
    """Apply a declared ``select`` to an already-materialized array: take each
    axis's indices, then DROP the ``fixed`` axes (which come back length 1)."""
    if len(axes) != arr.ndim:
        raise ValueError(
            f"provider {key!r}: the declared select has {len(axes)} axes but the "
            f"array is rank {arr.ndim} ({list(arr.shape)})"
        )
    out = arr
    for i, ax in enumerate(axes):
        if ax == "all":
            continue
        if "gated_by" in ax:
            raise ValueError(
                f"provider {key!r}: axis {i} gates on {ax['gated_by']!r}, which is "
                f"resolved by value-invention inside prepare, not by an eager sample"
            )
        if "fixed" in ax:
            idx = [int(ax["fixed"])]
        else:
            r = ax["range"]
            idx = list(range(r["start"], r["stop"], r["step"]))
        dim = out.shape[i]
        over = [g for g in idx if g >= dim]
        if over:
            raise ValueError(
                f"provider {key!r}: the declared select reaches index {over[0]} on "
                f"axis {i}, whose native length is {dim}"
            )
        out = np.take(out, idx, axis=i)
    drop = {i for i, ax in enumerate(axes) if isinstance(ax, dict) and "fixed" in ax}
    if not drop:
        return out
    # Fixed axes are length-1 by construction now; drop them.
    return out.reshape(tuple(s for i, s in enumerate(out.shape) if i not in drop))


def _to_reader_select(axes: list[Any]) -> dict[str, Any]:
    """The reader-side spelling of a declared ``select`` carrying no ``gated_by``
    axis — what a store-backed reader can fetch pre-sliced."""
    out: list[Any] = []
    for ax in axes:
        if ax == "all":
            out.append("all")
        elif "fixed" in ax:
            out.append({"indices": [int(ax["fixed"])]})
        elif "range" in ax:
            r = ax["range"]
            out.append({"slice": [r["start"], r["stop"], r["step"]]})
        else:  # unreachable: a gated axis defers, it is never pushed eagerly
            out.append("all")
    return {"axes": out}


def _neutral_to_native(selection: list[Any]) -> dict[str, Any]:
    """The engine's neutral per-axis selection (``"all"`` | 0-based index list),
    in EarthSciIO's native ``{"axes": [...]}`` spelling."""
    return {
        "axes": ["all" if ax == "all" else {"indices": [int(i) for i in ax]} for ax in selection]
    }


def _single_native(key: str, nds: Any) -> tuple[str, Any]:
    """The name and ``NativeField`` of a sample's single data variable (one
    provider per fed variable)."""
    names = sorted(nds.variables)
    if len(names) != 1:
        raise ValueError(
            f"provider {key!r} expects exactly one field per provider, got {names}; "
            f"construct one provider per variable (providers_from_document does)"
        )
    return names[0], nds.variables[names[0]]


def _single_field(key: str, nds: Any) -> np.ndarray:
    """The single data variable of a sample, widened to float64."""
    name, field = _single_native(key, nds)
    return _widen(name, field.data)


def _gather(key: str, arr: np.ndarray, selection: list[Any]) -> np.ndarray:
    """Apply the engine's neutral per-axis selection (``"all"`` | 0-based index
    list) to a delivered array, keeping every axis."""
    if len(selection) != arr.ndim:
        raise ValueError(
            f"provider {key!r}: the selection has {len(selection)} axes but the "
            f"delivered array is rank {arr.ndim} ({list(arr.shape)})"
        )
    out = arr
    for i, ax in enumerate(selection):
        if ax == "all":
            continue
        idx = [int(g) for g in ax]
        over = [g for g in idx if g < 0 or g >= out.shape[i]]
        if over:
            raise ValueError(
                f"provider {key!r}: the selection reaches index {over[0]} on axis "
                f"{i}, whose delivered length is {out.shape[i]}"
            )
        out = np.take(out, idx, axis=i)
    return out


def _record_count(doc: dict, key: str) -> int | None:
    """How many records consuming parameter ``key`` receives, from its record
    shape in the raw document (esm-spec §8.5.1): its own ``shape``, else the
    declared shapes of the inline ``param_to_var`` targets it is the ``from``
    of, the first entry looked up in the raw ``index_sets`` for
    ``"records": true``. A record shape naming a record axis anywhere but
    first, or targets disagreeing about one, is refused. ``None`` when the
    document as given cannot show the record shape: every target is
    unreachable (behind an unmounted ref), or the parameter is shapeless, mapped
    by no inline entry, and a ``coupling_import`` (expanded only by ``flatten``)
    could still bring one."""
    from ..structural_checks import (
        _declared_variable,
        inline_param_to_var_targets,
        judge_record_shapes,
        raw_record_shapes,
    )

    vdef = _declared_variable(doc, key) or {}
    p2v, has_import = inline_param_to_var_targets(doc)
    shapes, _complete = raw_record_shapes(doc, vdef, key, p2v, has_import)
    if not shapes:
        return None
    index_sets = doc.get("index_sets") if isinstance(doc.get("index_sets"), dict) else {}
    misplaced, count = judge_record_shapes(index_sets, shapes, undeclared_is_plain=True)
    if misplaced:
        raise ValueError(
            f"providers_from_document: parameter {key!r} has record shape(s) {shapes} "
            f"naming a record axis somewhere but first, or disagreeing about beginning "
            f"with one (record_axis_misplaced, esm-spec §8.5.1)"
        )
    return count if count is not None else 1


def _strict_records_per_sample(key: str, where: str, value: Any) -> int:
    """A ``records_per_sample`` value read by :func:`providers_from_document`,
    checked strictly: a JSON number with an integral value of 1 or 2 (so ``2``
    and ``2.0`` are accepted, ``1.5``, ``3``, ``"2"`` and ``true`` are not)."""
    ok = (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and float(value) in (1.0, 2.0)
    )
    if not ok:
        raise ValueError(
            f"providers_from_document: parameter {key!r} has records_per_sample "
            f"{value!r} from {where}; it must be the number 1 or 2 (esm-spec §8.5.1)"
        )
    return int(value)


_POSIX_EPOCH = _dt.datetime(1970, 1, 1, tzinfo=_dt.timezone.utc)


def _as_utc(when: _dt.datetime) -> _dt.datetime:
    """``when`` as an aware UTC datetime (a naive one is read as UTC)."""
    if when.tzinfo is None:
        return when.replace(tzinfo=_dt.timezone.utc)
    return when.astimezone(_dt.timezone.utc)


class EsioDocumentProvider:
    """One document-declared loader VARIABLE, served through EarthSciIO.

    The Python peer of the Rust ``EsioProvider``: it carries the loader's
    declared §8.9 semantics so that the build sees a plain array, already
    decoded (``reader_options``), coded (``codes``), filtered (``record_filter``)
    and selected (``select``) — and can ask it for the metaparameter its own
    delivered extent binds.

    Duck-typed onto the ESS provider seam (``sample(t)`` /
    ``sample(t, selection=…)`` / ``supports_selection`` / ``gate_spec`` /
    ``extent_metaparameter``) rather than onto EarthSciIO's ``Provider``, so the
    engine's gated fetch reaches THIS object and its declared select is honoured
    exactly once.

    The clock: ``t`` in :meth:`sample` is MODEL time, seconds from
    :attr:`time_origin` (the UTC instant of model time 0, esm-spec §2.2.7), so
    a time-varying source is read at ``time_origin + t``. :meth:`refresh`,
    :meth:`refresh_times` and :meth:`sample_times` stay on absolute UTC
    datetimes, the Python runtime's cadence contract; :attr:`window` is the run
    window the refresh times are bounded by.
    """

    def __init__(
        self,
        key: str,
        inner: Any,
        *,
        table: _RecordTable | None = None,
        column: str | None = None,
        declared: list[Any] | None = None,
        extent_metaparameter: str | None = None,
        unit_conversion: Any = None,
        time_origin: _dt.datetime = _POSIX_EPOCH,
        time_dim: str | None = None,
        records_per_sample: int = 1,
    ) -> None:
        self.key = key
        self._inner = inner
        self._table = table
        self._column = column
        #: The UTC instant at which model time is 0 (esm-spec §2.2.7).
        self.time_origin = _as_utc(time_origin)
        #: The source's time dimension when it is time-varying (a ``temporal``
        #: block with a ``start``); ``None`` for a time-invariant source.
        self._time_dim = time_dim
        #: The number of records the parameter receives, from its record shape
        #: (esm-spec §8.5.1).
        #: With 2 the delivered array's FIRST axis is the record axis.
        self.records_per_sample = int(records_per_sample)
        #: The variable's declared ``unit_conversion`` (esm-spec §8.5), parsed.
        #: ``None`` for a variable that declares none — in which case delivery
        #: is bit-for-bit what it was before this existed.
        self._unit_conversion = unit_conversion
        #: The metaparameter this provider's delivered extent BINDS (``extent``).
        self.extent_metaparameter = extent_metaparameter
        self._reader_select: dict[str, Any] | None = None
        self._drop_axes: tuple[int, ...] = ()
        self._engine_axes: list[Any] | None = None
        if declared is not None:
            declared = list(declared)
            if self.records_per_sample == 2 and not self.is_const:
                # A declared select names the source's native per-record axes
                # (esm-spec §8.9.2), never the bracket: the two-record sample
                # has an extra LEADING record axis, which the select keeps whole.
                declared = ["all", *declared]
            # Where a declared select is applied is an OPTIMIZATION, not a
            # semantic (esm-spec §8.9.2): pushed to the reader when the reader
            # can fetch pre-sliced and no rows are filtered first, else applied
            # engine-side after the decode. Both deliver the same array. A
            # `gated_by` axis always defers — it is resolved by value-invention,
            # which has not run yet. A time-varying source never pushes: a
            # reader-side select addresses the FILE's axes, record axis included,
            # which the declared select does not name.
            gated = any(isinstance(a, dict) and "gated_by" in a for a in declared)
            if not gated and self.supports_selection:
                self._reader_select = _to_reader_select(declared)
                self._drop_axes = tuple(
                    i for i, a in enumerate(declared) if isinstance(a, dict) and "fixed" in a
                )
            else:
                self._engine_axes = declared

    # -- introspection ------------------------------------------------------ #

    @property
    def window(self) -> Any:
        """The run window ``(start, end)`` (aware UTC datetimes) the inner
        EarthSciIO provider is bounded by, or ``None`` when unbounded."""
        return getattr(self._inner, "window", None)

    @property
    def supports_selection(self) -> bool:
        """Whether a per-axis selection can be pushed to the bound reader.

        A record-table column never can: its rows are chosen by the loader's
        declared filter AFTER the decode, so an index pushed to the reader would
        address raw rows rather than the delivered ones. Nor can a time-varying
        source: the reader's axes include the record axis the selection does not
        name, so the engine fetches the record at ``t`` whole and slices it.
        """
        return self._table is None and self.is_const and bool(self._inner.supports_selection)

    @property
    def is_const(self) -> bool:
        return bool(getattr(self._inner, "is_const", True))

    @property
    def gate_spec(self) -> dict[str, Any] | None:
        """A declared ``select`` carrying a ``gated_by`` axis IS a
        provider-declared gate: the build defers it past value-invention and
        fetches it pre-sliced to the materialised members."""
        axes = self._engine_axes
        if axes is None or not any(isinstance(a, dict) and "gated_by" in a for a in axes):
            return None
        return {"axes": list(axes), "applies_to": [self.key.rsplit(".", 1)[-1]]}

    def refresh_times(self) -> list:
        """The inner provider's refresh anchors, as absolute UTC datetimes."""
        return list(self._inner.refresh_times())

    def sample_times(self, when: _dt.datetime) -> list[_dt.datetime]:
        """The anchors of the source records that :meth:`refresh` ``(when)``
        delivers, in the order of its record axis: the record at or before
        ``when`` alone for one record per sample, and that record and its
        successor for two (esm-spec §8.5.1).

        ``when`` (naive is read as UTC) and the anchors are absolute datetimes,
        the clock of :meth:`refresh_times`; the sample at model time ``t`` is the
        one at ``time_origin + t``. An anchor may lie outside the run window:
        the record in effect at a window start that is not an anchor is anchored
        before it, and a two-record sample near the window's end holds the record
        past it. A two-record sample with no successor holds its record twice,
        and so lists its anchor twice.

        Empty for a const provider, which holds no timed record. A ``when``
        before the source's first record is a :class:`ValueError`, as it is for
        :meth:`refresh`.

        One record is found from the source's cadence alone. Two are read,
        unless the successor is at or past the source's declared end: a missing
        successor file also makes the sample hold its record twice, which only
        the read shows. The read goes through the decoded files :meth:`refresh`
        keeps, so asking about the instant being refreshed decodes nothing more.
        """
        if self.is_const:
            return []
        temporal = getattr(getattr(self._inner, "loader", None), "temporal", None)
        if temporal is None:
            raise SimulationError(
                f"provider {self.key!r} varies in time, but its source does not report "
                f"the anchors of its samples (sample_times)"
            )
        at = _as_utc(when)
        record = temporal.record_anchor(at)
        if record < temporal.start:
            raise ValueError(
                f"provider {self.key!r}: {at.isoformat()} precedes the source's first "
                f"record, at {temporal.start.isoformat()}"
            )
        if self.records_per_sample != 2:
            return [record]
        successor = temporal.next_record_anchor(record)
        if temporal.end is not None and successor >= temporal.end:
            return [record, record]
        first, second = self._inner.refresh(at).coords[temporal.time_dim].data
        return [record, record if first == second else successor]

    # -- sampling ----------------------------------------------------------- #

    def _instant(self, t: float) -> _dt.datetime:
        """The UTC instant of model time ``t``."""
        return self.time_origin + _dt.timedelta(seconds=float(t))

    def _whole(self, when: _dt.datetime) -> np.ndarray:
        """The undeclared-select array at absolute instant ``when`` (ignored for
        a const source)."""
        if self._table is not None:
            return self._table.column(str(self._column), when)
        if not self.is_const:
            return self._record_axis_first(self._inner.refresh(when))
        return _single_field(self.key, self._inner.materialize(select=self._reader_select))

    def _deliver(self, arr: np.ndarray) -> np.ndarray:
        # A gated provider's declared axes ARE its gate: the engine applies them
        # (pushed or fetch-whole-then-slice), so delivery here is the whole array.
        if self.gate_spec is None:
            arr = self._apply_declared(arr)
        return self._convert_units(arr)

    def sample(self, t: float = 0.0, selection: list[Any] | None = None) -> np.ndarray:
        """This variable's delivered array at model time ``t``.

        ``selection`` is the engine's resolved gated selection (pushdown hook 2);
        it IS the whole selection for this fetch, so the declared select is not
        applied a second time on top of it. It is over the delivered axes, so
        with two records its first entry addresses the record axis. It is pushed
        to the reader only for a const, non-table source; otherwise the record at
        ``t`` is read whole and the selection gathered from it here.
        """
        if selection is not None:
            if self._table is None and self.is_const:
                nds = self._inner.materialize(select=_neutral_to_native(selection))
                return self._convert_units(_single_field(self.key, nds))
            arr = _gather(self.key, self._whole(self._instant(t)), list(selection))
            return self._convert_units(arr)
        return self._deliver(self._whole(self._instant(t)))

    def refresh(self, when: _dt.datetime) -> np.ndarray:
        """The DISCRETE cadence entry, under the same declared select; ``when``
        is an absolute datetime (naive is read as UTC)."""
        return self._deliver(self._whole(_as_utc(when)))

    def _record_axis_first(self, nds: Any) -> np.ndarray:
        """The sample's array with, for two records, the time dimension moved
        to axis 0: esm-spec §8.5.1 stacks the pair along the parameter's first
        dimension, while EarthSciIO keeps the time dimension where the file
        has it. With one record EarthSciIO has already dropped it."""
        name, field = _single_native(self.key, nds)
        arr = _widen(name, field.data)
        if self.records_per_sample != 2:
            return arr
        dims = list(field.dims)
        if self._time_dim not in dims:
            raise ValueError(
                f"provider {self.key!r}: two records per sample were read, but the "
                f"field's dims {dims} hold no time dimension {self._time_dim!r} "
                f"(the source's temporal.time_variable)"
            )
        return np.moveaxis(arr, dims.index(self._time_dim), 0)

    def _convert_units(self, arr: np.ndarray) -> np.ndarray:
        """Produce the values in the variable's DECLARED ``units``.

        esm-spec §8.5 is normative: ``unit_conversion`` "is either a plain
        multiplicative factor or a full Expression AST (§4); the runtime applies
        it when producing values in the declared ``units``". Applied at
        DELIVERY, after the loader's decode / codes / record filter / select —
        so the filter still reasons about the raw column (a conversion cannot
        turn a dropped record into a kept one) and every axis of the delivered
        array is converted exactly once, whether it arrived through the table,
        the reader-pushed select, or the engine's gated fetch.

        A variable with no declared conversion returns ``arr`` unchanged: adding
        this is a no-op for every document that does not declare one.
        """
        if self._unit_conversion is None:
            return arr
        out = apply_unit_conversion(arr, self._unit_conversion, variable_name=self.key)
        return np.asarray(out, dtype=float)

    def _apply_declared(self, arr: np.ndarray) -> np.ndarray:
        if self._engine_axes is not None:
            return _apply_axes(self.key, arr, self._engine_axes)
        if self._drop_axes:
            # The reader already sliced; only the `fixed` axes still need dropping.
            axes = [{"fixed": 0} if i in self._drop_axes else "all" for i in range(arr.ndim)]
            return _apply_axes(self.key, arr, axes)
        return arr


def _resolve_range_bounds(doc: Any, ctx: str, ax: Any) -> Any:
    """Replace any metaparameter-NAMED ``range`` bound with its document default.

    So a loader can say ``W[0:N_SRC]`` in the model's own terms instead of
    repeating 52411 and drifting from the index set sized by the same
    metaparameter (esm-spec §8.9.2).
    """
    if not isinstance(ax, dict) or not isinstance(ax.get("range"), dict):
        return ax
    out = dict(ax["range"])
    mps = doc.get("metaparameters") if isinstance(doc, dict) else None
    for bound in ("start", "stop", "step"):
        name = out.get(bound)
        if not isinstance(name, str):
            continue
        entry = mps.get(name) if isinstance(mps, dict) else None
        default = entry.get("default") if isinstance(entry, dict) else None
        if not isinstance(default, int) or isinstance(default, bool):
            raise ValueError(
                f"{ctx}.select: range.{bound} names {name!r}, which is not a "
                f"metaparameter with an integer default"
            )
        out[bound] = int(default)
    return {"range": out}


def _parse_declared_select(doc: Any, ctx: str, node: Any) -> list[Any] | None:
    """A ``select.axes`` declaration on a data source or on one of the parameter
    bindings that reads it."""
    sel = node.get("select") if isinstance(node, dict) else None
    if sel is None:
        return None
    axes = sel.get("axes") if isinstance(sel, dict) else None
    if not isinstance(axes, list):
        raise ValueError(f'{ctx}.select needs an "axes" array')
    resolved = [_resolve_range_bounds(doc, ctx, ax) for ax in axes]
    return parse_select_axes(f"{ctx}.select", resolved)


def _parse_codes(ctx: str, vd: Any) -> _CodeMap | None:
    """A data-source binding's ``codes`` map (text column → number)."""
    codes = vd.get("codes") if isinstance(vd, dict) else None
    if codes is None:
        return None
    mapping = codes.get("map") if isinstance(codes, dict) else None
    if not isinstance(mapping, dict):
        raise ValueError(f'{ctx}.codes needs a "map" object')
    case_insensitive = bool(codes.get("case_insensitive", False))
    unmapped = codes.get("unmapped", "error")
    if unmapped not in ("drop", "error"):
        if isinstance(unmapped, bool) or not isinstance(unmapped, (int, float)):
            raise ValueError(f'{ctx}.codes.unmapped must be "drop", "error" or a number')
        unmapped = float(unmapped)
    out: dict[str, float] = {}
    for k, v in mapping.items():
        if isinstance(v, bool) or not isinstance(v, (int, float)):
            raise ValueError(f"{ctx}.codes.map[{str(k)!r}] must be a number")
        out[str(k).upper() if case_insensitive else str(k)] = float(v)
    return _CodeMap(map=out, case_insensitive=case_insensitive, unmapped=unmapped)


def _document_bindings(doc: dict) -> dict[str, list[tuple[str, str, dict]]]:
    """``{data_sources key -> [(flattened parameter name, local name, binding)]}``.

    From 1.0.0 a data source declares no variables: the CONSUMING PARAMETER
    carries `update: {kind: "data", source, from: {file_variable, ...}}` and owns
    the units (esm-spec §8.5). This is the inversion of the 0.x
    `data_loaders[l].variables` map, and it is where the provider path now reads
    what to decode.

    The flattened name is the parameter's namespaced path
    (``"Ingest.lon"``, ``"Parent.Child.lon"``), which is what keys the provider:
    it is the only spelling that names one parameter and every parameter. Neither
    half of the source-qualified alternative works -- two parameters may read one
    `file_variable` differently (the ingest fixture's `W` / `src_W` / `emis_W`
    all read `Grid`'s `W`), and two models may declare the same parameter name
    against one source.

    Parameters are collected across models, reaction systems and their
    subsystems. The resulting bindings are sorted by flattened name.
    """
    out: dict[str, list[tuple[str, str, dict]]] = {}

    def visit(model: Any, prefix: str, table: str) -> None:
        if not isinstance(model, dict):
            return
        for vname, vdef in (model.get(table) or {}).items():
            if not isinstance(vdef, dict) or (
                table == "variables" and vdef.get("type") != "parameter"
            ):
                continue
            update = vdef.get("update")
            rules = update if isinstance(update, list) else [update]
            for rule in rules:
                if not isinstance(rule, dict) or rule.get("kind") != "data":
                    continue
                binding = rule.get("from")
                source = rule.get("source")
                if not isinstance(binding, dict) or not isinstance(source, str):
                    continue
                key = f"{prefix}.{vname}" if prefix else str(vname)
                out.setdefault(source, []).append((key, str(vname), binding))
                break  # the FIRST data rule of an `update` (esm-spec §5.4)
        for sname, sub in (model.get("subsystems") or {}).items():
            visit(sub, f"{prefix}.{sname}" if prefix else str(sname), table)

    for section, table in (("models", "variables"), ("reaction_systems", "parameters")):
        for mname, model in (doc.get(section) or {}).items():
            visit(model, str(mname), table)
    for entries in out.values():
        entries.sort(key=lambda kv: kv[0])
    return out


def _window_instant(i: int, value: Any) -> _dt.datetime:
    """One ``window`` entry as an aware UTC datetime: a ``datetime`` (naive is
    read as UTC) or a real number of Unix seconds."""
    import numbers

    if isinstance(value, _dt.datetime):
        return _as_utc(value)
    if isinstance(value, numbers.Real) and not isinstance(value, bool):
        return _POSIX_EPOCH + _dt.timedelta(seconds=float(value))
    raise TypeError(
        f"providers_from_document: window[{i}] is {value!r} ({type(value).__name__}); "
        f"each window entry must be a datetime or a real number of Unix seconds"
    )


def _normalize_window(window: Any) -> tuple[_dt.datetime, _dt.datetime] | None:
    """A caller's run window as ``(start, end)`` aware UTC datetimes, or ``None``."""
    if window is None:
        return None
    if not isinstance(window, (tuple, list)) or len(window) != 2:
        raise TypeError(
            f"providers_from_document: window must be a (start, end) pair, got {window!r}"
        )
    return _window_instant(0, window[0]), _window_instant(1, window[1])


def _document_time_origin(doc: dict) -> _dt.datetime | None:
    """The UTC instant ``domain.temporal.reference_time``, else
    ``domain.temporal.start``, names (esm-spec §2.2.7), or ``None`` when neither
    carries a value. An absent, ``null`` or empty-string field is skipped, as the
    loaders skip it; any other value that is not a readable date-time raises the
    clock accessor's ``time_origin_invalid``."""
    from ..solver import _origin_parts

    domain = doc.get("domain")
    temporal = domain.get("temporal") if isinstance(domain, dict) else None
    if not isinstance(temporal, dict):
        return None
    for name in ("reference_time", "start"):
        value = temporal.get(name)
        if value is None or value == "":
            continue
        whole, frac = _origin_parts({"temporal": {name: value}})
        return _POSIX_EPOCH + _dt.timedelta(seconds=whole, microseconds=round(frac * 1e6))
    return None


def _document_time_span(doc: dict) -> tuple[float, float] | None:
    """``solver.time_span`` in model seconds (esm-spec §2.2.7), or ``None``."""
    from ..solver import _time_span_seconds

    solver = doc.get("solver")
    span = solver.get("time_span") if isinstance(solver, dict) else None
    if not isinstance(span, dict) or "start" not in span or "end" not in span:
        return None
    domain = doc.get("domain")
    temporal = domain.get("temporal") if isinstance(domain, dict) else None
    return _time_span_seconds(span["start"], span["end"], temporal)


def providers_from_document(
    doc: Any,
    *,
    cache_root: str,
    loaders: Any = None,
    url_overrides: dict[str, str] | None = None,
    substitutions: dict[str, dict[str, str]] | None = None,
    window: Any = None,
    records_per_sample: dict[str, int] | None = None,
) -> dict[str, Any]:
    """Document-declared provider construction (Phase 3 clean consolidation) —
    the Python mirror of the Julia EarthSciIO extension's
    ``providers_from_document``. The document's ``data_sources`` say WHAT to read
    (``source.url_template``) and ``metadata.esio_format`` says HOW (the
    EarthSciIO format-registry name); the PARAMETERS say which ``file_variable``
    each consumer wants and how to convert it. The runner no longer
    hand-constructs providers — it asks the document.

    One provider PER CONSUMING PARAMETER (keyed ``"<Source>.<parameter>"``),
    matching (a) ``esm_problem``'s providers contract (one provider per consumer
    variable), (b) the single-variable sample the provider seam expects, and (c)
    the per-key gate the record-derived pushdown path attaches. All of a source's
    providers share one ``Cache`` (a per-source subdir under ``cache_root``) so a
    store's metadata objects are fetched once.

    ``doc`` is a raw document dict or a path to one. ``loaders`` restricts to the
    named sources; without it, the sources some parameter reads are built. A
    source built either way that declares no ``metadata.esio_format`` takes the
    reader its ``url_template``'s extension names (:func:`reader_format`); one
    with neither raises
    :class:`~earthsci_ast.errors.DataSourceReaderUnresolvedError`
    (``data_source_reader_unresolved``, esm-spec §8.1.1). ``url_overrides``
    maps a source name to a replacement URL template (e.g. a local ``file://``
    mirror of the canonical source; its mirrors are then dropped).

    Each source is read by EarthSciIO's ``source_from_esm`` (EarthSciIO
    spec/esm-sources.md §3): its ``url_template`` and ``mirrors`` are esm
    templates expanded at each file anchor, its ``temporal`` is a calendar
    cadence (``P1M`` is a calendar month, not a mean one), and
    ``substitutions[source]`` binds the custom ``{name}`` placeholders a mount's
    ``url_substitutions`` left (reseact's NEI 2016 ``{sector}``). An entry in
    ``url_overrides`` is honoured whatever its value; an empty string is refused.

    ``window`` is the run's ``(start, end)``, bounding ``refresh_times``: each
    entry a ``datetime`` (naive is read as UTC) or a real number of Unix seconds.
    Without one, the window is the document's ``solver.time_span`` placed on the
    time origin below; with neither, the providers are unbounded (a time-varying
    source then reports no refresh times unless its ``temporal.end`` bounds it).

    Every provider carries a ``time_origin``, the UTC instant of model time 0:
    ``domain.temporal.reference_time``, else ``domain.temporal.start`` (an empty
    one is skipped), else the start of ``window`` when one was given, else the
    POSIX epoch. ``sample(t)`` on a time-varying source reads ``time_origin + t``.

    How many records each parameter receives at a query time is said by its
    record shape (esm-spec §8.5.1): its own ``shape``, else the declared shape
    of each ``param_to_var`` target it is the ``from`` of in the document's
    ``coupling``. Two when that shape begins with a record axis (an
    ``interval`` index set with ``"records": true``), else one. With 2 the
    provider returns the record at or before ``t`` and the next one, stacked
    along a leading record axis of length 2, which a declared ``select``
    (naming the per-record axes) leaves whole. Each consuming parameter has its
    own provider, so two parameters may read one source with different counts.
    A deprecated written ``records_per_sample`` (the parameter's own
    ``update.from.records_per_sample``, else the source's
    ``temporal.records_per_sample``) is read strictly, the number 1 or 2, and
    refused when it disagrees with the record shape. Two records are refused on
    a time-invariant source (no ``temporal.start``) and on a source served as a
    record table (``record_filter`` or ``codes``).

    The ``records_per_sample`` argument (consuming parameter key -> 1 or 2) may
    only restate the document: an entry that differs from the parameter's
    count is refused, because the count fixes the rank of the delivered array,
    and validation approved the declared shape for it. Shape the parameter over
    a record axis in the document instead. Entries for keys that are not
    consuming parameters are ignored.
    """
    import json
    import os as _os

    from ..structural_checks import written_records_per_sample

    if isinstance(doc, (str, bytes)):
        with open(doc) as fh:
            doc = json.load(fh)
    dss = doc.get("data_sources") if isinstance(doc, dict) else None
    if not isinstance(dss, dict):
        raise ValueError("providers_from_document: the document declares no data_sources")
    window = _normalize_window(window)
    origin = _document_time_origin(doc)
    if origin is None:
        origin = window[0] if window is not None else _POSIX_EPOCH
    if window is None:
        span = _document_time_span(doc)
        if span is not None:
            window = (
                origin + _dt.timedelta(seconds=span[0]),
                origin + _dt.timedelta(seconds=span[1]),
            )
    want = None if loaders is None else {str(x) for x in loaders}
    overrides = url_overrides or {}
    bindings = _document_bindings(doc)
    out: dict[str, Any] = {}
    selected = []
    # Select readers before importing EarthSciIO, in deterministic source order.
    for lname in sorted(map(str, dss)):
        ld = dss[lname]
        if want is not None and lname not in want:
            continue
        if not isinstance(ld, dict):
            continue
        consumers = bindings.get(lname) or []
        # A sweep builds the sources a parameter reads; a named source is built
        # whether or not one does. Either is refused without a reader, never
        # skipped (esm-spec §8.1.1).
        if want is None and not consumers:
            continue
        md = ld.get("metadata")
        src = ld.get("source")
        fmt = reader_format(md, src.get("url_template") if isinstance(src, dict) else None)
        if fmt is None:
            raise DataSourceReaderUnresolvedError(lname)
        if not (isinstance(md, dict) and md.get("esio_format") == fmt):
            # EarthSciIO reads the reader off the entry: hand it the inferred one.
            ld = {**ld, "metadata": {**(md if isinstance(md, dict) else {}), "esio_format": fmt}}
        url_override = None
        if lname in overrides:
            url_override = overrides[lname]
            if url_override == "":
                raise ValueError(f'providers_from_document: url_overrides["{lname}"] is empty')
        if consumers:
            selected.append((lname, ld, consumers, url_override))

    if not selected:
        return out

    import earthsciio as esio

    esio.register_format_readers()
    for lname, ld, consumers, url_override in selected:
        source_subs = dict((substitutions or {}).get(lname) or {})
        cache = esio.Cache(root=_os.path.join(str(cache_root), lname))

        # ---- the source's DECLARED decode semantics (esm-spec §8.9) --------
        source_select = _parse_declared_select(doc, f"data_sources.{lname}", ld)
        extent = ld.get("extent")
        extent_mp = extent.get("metaparameter") if isinstance(extent, dict) else None
        extent_mp = str(extent_mp) if isinstance(extent_mp, str) else None
        temporal = ld.get("temporal")
        time_varying = isinstance(temporal, dict) and bool(temporal.get("start"))
        time_dim = str(temporal.get("time_variable") or "time") if time_varying else None
        rfilter = ld.get("record_filter")
        require_finite = (
            [str(v) for v in (rfilter.get("require_finite") or [])]
            if isinstance(rfilter, dict)
            else []
        )

        specs = [
            _ColumnSpec(
                # The column's identity is the CONSUMING PARAMETER's flattened
                # name: two models may bind a same-named parameter to one source
                # with different `file_variable`s, and the decoded columns must
                # not collide.
                name=key,
                file_variable=str(binding.get("file_variable", vname)),
                codes=_parse_codes(f"{key}.update.from", binding),
                unit_conversion=parse_unit_conversion(
                    binding.get("unit_conversion"), variable_name=key
                ),
            )
            for key, vname, binding in consumers
        ]

        # The source's location and cadence, read by EarthSciIO itself
        # (spec/esm-sources.md §3): esm templates expanded at each file anchor,
        # calendar months and years exact. It is load-bearing for caching too —
        # EarthSciIO treats an absent `temporal` as IMMUTABLE and never
        # revalidates it, so a dropped cadence would pin stale bytes for ever.
        def _loader(
            vars_: list[str],
            rps: int | None = None,
            _l=lname,
            _ld=ld,
            _u=url_override,
            _s=source_subs,
        ):
            return esio.source_from_esm(
                _l,
                _ld,
                variables=vars_,
                substitutions=_s,
                url_override=_u,
                records_per_sample=rps,
            )

        # A record filter or a code map makes the source a TABLE: one decode,
        # one keep mask, columns that stay aligned.
        table = None
        if require_finite or any(s.codes is not None for s in specs):
            table = _RecordTable(
                lname,
                # A `require_finite` column no parameter reads is still
                # needed to compute the mask, so it is fetched alongside.
                _loader(sorted({s.file_variable for s in specs} | set(require_finite))),
                cache,
                specs,
                require_finite,
                window,
            )
            bracketed = sorted(
                key for key, _v, _b in consumers if (records_per_sample or {}).get(key) == 2
            )
            if bracketed:
                raise ValueError(
                    f"providers_from_document: data_sources.{lname} is a record table "
                    f"(record_filter or codes), whose columns are 1-D records; "
                    f"records_per_sample = 2 is not defined for it (asked by "
                    f"{', '.join(bracketed)})"
                )

        # Every consuming parameter's records_per_sample is checked before any
        # provider is constructed, so a refusal names the parameter rather than
        # whatever EarthSciIO says about the source on an earlier one.
        rps_of: dict[str, int] = {}
        for key, _vname, binding in consumers:
            shaped = _record_count(doc, key)
            raw, rps_from = written_records_per_sample(binding, ld)
            if shaped is None and rps_from is None:
                raise ValueError(
                    f"providers_from_document: parameter {key!r}: its record shape "
                    f"(esm-spec §8.5.1) comes from a param_to_var target this document "
                    f"does not show yet (it arrives through a coupling_import, or sits "
                    f"in a model behind an unmounted ref), so providers_from_document "
                    f"cannot tell whether it receives one record or two. Pass a "
                    f"document whose coupling_import entries are expanded and refs "
                    f"mounted, or declare the parameter's shape."
                )
            # Where the shape cannot be seen, a written (deprecated) value stands
            # in: flatten checks it against the shape.
            rps = (
                shaped
                if shaped is not None
                else _strict_records_per_sample(
                    key,
                    "update.from" if rps_from == "from" else f"data_sources.{lname}.temporal",
                    raw,
                )
            )
            if rps_from is not None:
                where = {
                    "from": "update.from",
                    "temporal": f"data_sources.{lname}.temporal",
                }[rps_from]
                written = _strict_records_per_sample(key, where, raw)
                if written != rps:
                    raise ValueError(
                        f"providers_from_document: parameter {key!r} has the deprecated "
                        f"records_per_sample {written} written at {where}, but its record "
                        f"shape gives {rps} (records_per_sample_invalid, esm-spec §8.5.1)"
                    )
            runtime_rps = records_per_sample or {}
            if key in runtime_rps:
                given = _strict_records_per_sample(
                    key, "the run-time records_per_sample option", runtime_rps[key]
                )
                if given != rps:
                    raise ValueError(
                        f"providers_from_document: the run-time records_per_sample "
                        f"option gives parameter {key!r} {given}, but its record shape "
                        f"gives {rps}; the count fixes the rank of the delivered array, "
                        f"so shape the parameter over a record axis (an interval index "
                        f'set with "records": true) in the document instead'
                    )
            if rps == 2 and table is not None:
                raise ValueError(
                    f"providers_from_document: parameter {key!r} asks for two records "
                    f"per sample from data source {lname!r}, which is served as a "
                    f"record table (it declares a record_filter or a codes map); two "
                    f"records per sample is not supported on a filtered or coded source"
                )
            if rps == 2 and not time_varying:
                raise ValueError(
                    f"providers_from_document: parameter {key!r} asks for two records "
                    f"per sample from data source {lname!r}, which is time-invariant "
                    f"(it declares no temporal start), so it has no successor record"
                )
            rps_of[key] = rps

        for spec, (key, _vname, binding) in zip(specs, consumers):
            declared = _parse_declared_select(doc, f"{key}.update.from", binding)
            if declared is None and source_select is not None:
                declared = list(source_select)
            # Resolving the reader NOW (rather than mid-solve) is also what
            # rejects an unrecognised `reader_options` key: EarthSciIO checks
            # the declared decode options against the bound reader at Provider
            # construction (spec/registries.md §2.1, FORMAT-08-A-006).
            rps = rps_of[key]
            inner = esio.Provider(_loader([spec.file_variable], rps), cache, window)
            out[key] = EsioDocumentProvider(
                key,
                inner,
                table=table,
                column=spec.name,
                declared=declared,
                extent_metaparameter=extent_mp,
                unit_conversion=spec.unit_conversion,
                time_origin=origin,
                time_dim=time_dim,
                records_per_sample=rps,
            )
    return out


def esio_provider_factory(
    field: FieldLike, window: Window | None = None, *, target: Any = None
) -> Any:
    """A ``provider_factory`` building a real ``earthsciio.Provider`` for ``field``.

    Pass to ``esm_problem(..., provider_factory=esio_provider_factory)``. The
    build threads the domain ``target`` in (it introspects this ``target`` kwarg), which
    the loader projection needs for the GeoTIFF bbox / ERA5 CDS ``area``. Requires
    ``earthsciio`` installed; the EarthSciIO ``Cache`` honours ``EARTHSCIDATADIR``
    and the ``cds`` transport reads ``~/.cdsapirc`` for ERA5.
    """
    import earthsciio as esio

    esio.register_format_readers()  # idempotent; netcdf/csv/geotiff available
    return esio.Provider(to_esio_loader(field, target=target, window=window), esio.Cache(), window)
