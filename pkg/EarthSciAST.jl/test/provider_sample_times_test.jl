# provider_sample_times: the anchors of the source records a provider's sample
# at `t` holds, checked against the records `provider_sample` actually
# delivers. Every test file here encodes its record in its values, so the
# record a sample read is known from the sample alone. Mirrors the Rust
# tests/esio_sample_times.rs.

using Test
using Dates
using EarthSciAST
using EarthSciIO
import EarthSciIO: NCDatasets

const _PST = EarthSciAST

# A NetCDF file holding `NOX(TSTEP, ROW)`: record `k` (1-based) is `recs[k]`.
function _pst_write(path, recs)
    NCDatasets.NCDataset(path, "c") do ds
        NCDatasets.defDim(ds, "ROW", 2)
        NCDatasets.defDim(ds, "TSTEP", Inf)
        v = NCDatasets.defVar(ds, "NOX", Float32, ("ROW", "TSTEP"))
        for (k, r) in enumerate(recs)
            v[:, k] = collect(Float32, r)
        end
    end
    return path
end

# Two parameters reading source `S`: `Emis.pair` receives two records per
# sample (its first axis is the record axis `rec`), `Emis.single` one.
function _pst_doc(source)
    param(shape) = Dict{String, Any}(
        "type" => "parameter", "units" => "mol/s", "shape" => shape,
        "update" => Dict{String, Any}(
            "kind" => "data", "source" => "S",
            "from" => Dict{String, Any}("file_variable" => "NOX"),
        ),
    )
    return Dict{String, Any}(
        "esm" => "2.0.0",
        "index_sets" => Dict{String, Any}(
            "rec" => Dict{String, Any}("kind" => "interval", "size" => 2, "records" => true),
            "row" => Dict{String, Any}("kind" => "interval", "size" => 2),
        ),
        "data_sources" => Dict{String, Any}("S" => source),
        "models" => Dict{String, Any}(
            "Emis" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "pair" => param(["rec", "row"]), "single" => param(["row"]),
                )
            )
        ),
    )
end

_pst_u(y, m, d = 1, h = 0, mi = 0) = datetime2unix(DateTime(y, m, d, h, mi))

# --- an hourly source anchored at :30 ---------------------------------------

const _PST_START = _pst_u(2016, 1, 1, 0, 30)   # the first record
const _PST_W0 = _pst_u(2016, 1, 1, 3)          # the run window, 03:00Z ..
const _PST_W1 = _pst_u(2016, 1, 1, 6)          # .. 06:00Z: neither end an anchor

# Hourly records from 00:30Z on 2016-01-01 in daily files of 24 records (each
# file anchored at 00:30), two days of them. Record `g` (counted from the
# first, from 0) holds `NOX = [10 g, 10 g + 1]`. `stop` is the source's end.
function _pst_hourly(dir, stop)
    for day in 0:1
        _pst_write(
            joinpath(dir, "h_2016010$(day + 1).ncf"),
            [(10.0 * (24day + k), 10.0 * (24day + k) + 1) for k in 0:23]
        )
    end
    return _pst_doc(
        Dict{String, Any}(
            "kind" => "grid",
            "source" => Dict{String, Any}("url_template" => "file://$dir/h_{date:%Y%m%d}.ncf"),
            "temporal" => Dict{String, Any}(
                "start" => "2016-01-01T00:30:00Z", "end" => stop,
                "file_period" => "P1D", "frequency" => "PT1H",
                "records_per_file" => 24, "time_variable" => "TSTEP",
            ),
            "metadata" => Dict{String, Any}("esio_format" => "netcdf"),
        )
    )
end

# Model time (seconds from the window start, the document declaring no
# origin) of hourly record `g`'s anchor.
_pst_hour(g) = _PST_START + 3600.0 * g - _PST_W0

# The records a sample holds, decoded from its values, one per entry of its
# record axis (the leading axis of a two-record sample).
function _pst_records(sample)
    rows = ndims(sample) == 1 ? [vec(sample)] : [vec(sample[k, :]) for k in axes(sample, 1)]
    for r in rows
        @test r[2] == r[1] + 1
    end
    return Int[round(Int, r[1] / 10) for r in rows]
end

# `provider_sample_times(p, t)` against the anchors (`anchor(record)`) of the
# records `provider_sample(p, t)` delivers; returns the former.
function _pst_check(p, t, anchor)
    times = _PST.provider_sample_times(p, t)
    held = [anchor(r) for r in _pst_records(_PST.provider_sample(p, t))]
    @test times == held
    return times
end

@testset "provider_sample_times — explicit grid in CF hours" begin
    mktempdir() do dir
        path = joinpath(dir, "hours.nc")
        NCDatasets.NCDataset(path, "c") do ds
            NCDatasets.defDim(ds, "TSTEP", 3)
            time = NCDatasets.defVar(ds, "TSTEP", Float64, ("TSTEP",))
            time[:] = [0, 1, 2]
            time.attrib["units"] = "hours since 2000-01-01 00:00:00"
            v = NCDatasets.defVar(ds, "NOX", Float32, ("TSTEP",))
            v[:] = [0, 10, 20]
        end
        p = EarthSciIO.discrete_provider(
            EarthSciIO.Cache(root = joinpath(dir, "cache")), "file://$path", [0, 1, 2];
            format = "netcdf", time_dim = "TSTEP", variables = ["NOX"], records_per_sample = 2,
        )
        @test _PST.provider_sample_times(p, 0) == [0, 1]
        @test _PST.provider_sample_times(p, 2) == [2, 2]
    end
end

@testset "provider_sample_times — missing successor file before source end" begin
    mktempdir() do dir
        doc = _pst_hourly(dir, "2016-01-03T00:30:00Z")
        rm(joinpath(dir, "h_20160102.ncf"))
        provs = providers_from_document(
            doc; cache_root = joinpath(dir, "cache"), window = (_PST_W0, _PST_W1)
        )
        h = _pst_hour
        @test _pst_check(provs["Emis.pair"], h(23), h) == [h(23), h(23)]
    end
end

@testset "provider_sample_times — two records from an hourly source at :30" begin
    mktempdir() do dir
        doc = _pst_hourly(dir, "2016-01-03T00:30:00Z")
        provs = providers_from_document(
            doc; cache_root = joinpath(dir, "cache"), window = (_PST_W0, _PST_W1)
        )
        p = provs["Emis.pair"]
        h = _pst_hour
        @test _PST.provider_refresh_times(p) == [h(3), h(4), h(5)]
        # Between anchors (04:10): 03:30 and 04:30.
        @test _pst_check(p, 4200.0, h) == [h(3), h(4)]
        # Exactly at an anchor (04:30): that record and the next.
        @test _pst_check(p, h(4), h) == [h(4), h(5)]
        # Before the first in-window anchor (the window starts at 03:00, no
        # anchor): the record of 02:30, before the window, then 03:30.
        @test _pst_check(p, 0.0, h) == [h(2), h(3)]
        @test _pst_check(p, 1000.0, h) == [h(2), h(3)]
        # The last interval (05:45): the successor 06:30 is past the window's
        # end (06:00).
        @test _pst_check(p, 9900.0, h) == [h(5), h(6)]
        # Across a file boundary: 23:30 is the first file's last record.
        @test _pst_check(p, h(23) + 600.0, h) == [h(23), h(24)]
        # In-window anchors are refresh times, to the bit.
        @test all(in(_PST.provider_refresh_times(p)), _PST.provider_sample_times(p, h(4)))
        # Before the source's start, where no record is.
        @test_throws ArgumentError _PST.provider_sample_times(p, h(0) - 1.0)

        # One record: the record at or before t.
        q = provs["Emis.single"]
        for (t, g) in ((0.0, 2), (4200.0, 3), (h(4), 4), (9900.0, 5))
            @test _pst_check(q, t, h) == [h(g)]
        end

        # The bare EarthSciIO provider underneath the one-record parameter, on
        # its own clock (Unix seconds), agrees with what it samples.
        inner = q.inner
        unix(g) = _PST_START + 3600.0 * g
        @test _pst_check(inner, _PST_W0 + 4200.0, unix) == [unix(3)]
        @test _pst_check(inner, _PST_W0, unix) == [unix(2)]

        # A rekeyed wrapper forwards.
        w = _PST._RekeyedProvider(p, ["x" => "Emis.pair"])
        @test _PST.provider_sample_times(w, 4200.0) == [h(3), h(4)]
    end
end

@testset "provider_sample_times — at the source's end the bracket holds" begin
    mktempdir() do dir
        # The source ends at 06:30Z: the record of 05:30 has no successor.
        doc = _pst_hourly(dir, "2016-01-01T06:30:00Z")
        provs = providers_from_document(
            doc; cache_root = joinpath(dir, "cache"), window = (_PST_W0, _PST_W1)
        )
        p = provs["Emis.pair"]
        @test _pst_check(p, 9900.0, _pst_hour) == [_pst_hour(5), _pst_hour(5)]
        @test _pst_check(p, _pst_hour(4), _pst_hour) == [_pst_hour(4), _pst_hour(5)]
    end
end

@testset "provider_sample_times — a record-table column" begin
    mktempdir() do dir
        doc = _pst_hourly(dir, "2016-01-03T00:30:00Z")
        doc["data_sources"]["S"]["record_filter"] = Dict{String, Any}("require_finite" => ["NOX"])
        delete!(doc["models"]["Emis"]["variables"], "pair")
        provs = providers_from_document(
            doc; cache_root = joinpath(dir, "cache"), window = (_PST_W0, _PST_W1)
        )
        q = provs["Emis.single"]
        @test q.table !== nothing
        for (t, g) in ((0.0, 2), (4200.0, 3), (_pst_hour(5), 5))
            @test _pst_check(q, t, _pst_hour) == [_pst_hour(g)]
        end
    end
end

@testset "provider_sample_times — a monthly (P1M) source" begin
    mktempdir() do dir
        for m in 1:4
            _pst_write(joinpath(dir, "m_0$m.ncf"), [(10.0m, 10.0m + 1)])
        end
        doc = _pst_doc(
            Dict{String, Any}(
                "kind" => "grid",
                "source" => Dict{String, Any}("url_template" => "file://$dir/m_{date:%m}.ncf"),
                "temporal" => Dict{String, Any}(
                    "start" => "2016-01-01T00:00:00Z", "end" => "2016-05-01T00:00:00Z",
                    "file_period" => "P1M", "frequency" => "P1M",
                    "records_per_file" => 1, "time_variable" => "TSTEP",
                ),
                "metadata" => Dict{String, Any}("esio_format" => "netcdf"),
            )
        )
        t0 = _pst_u(2016, 1)
        provs = providers_from_document(
            doc; cache_root = joinpath(dir, "cache"), window = (t0, _pst_u(2016, 4))
        )
        month(m) = _pst_u(2016, m) - t0
        # One record: February through its leap day.
        @test _pst_check(provs["Emis.single"], _pst_u(2016, 2, 29, 23) - t0, month) == [month(2)]
        p = provs["Emis.pair"]
        # Two: [Feb, Mar] on 2016-02-15; [Mar, Apr] on 2016-03-20, April being
        # past the window's end; and at March's anchor itself.
        @test _pst_check(p, _pst_u(2016, 2, 15) - t0, month) == [month(2), month(3)]
        @test _pst_check(p, _pst_u(2016, 3, 20) - t0, month) == [month(3), month(4)]
        @test _pst_check(p, month(3), month) == [month(3), month(4)]
    end
end

@testset "provider_sample_times — a const provider" begin
    mktempdir() do dir
        NCDatasets.NCDataset(joinpath(dir, "c.ncf"), "c") do ds
            NCDatasets.defDim(ds, "ROW", 2)
            v = NCDatasets.defVar(ds, "NOX", Float32, ("ROW",))
            v[:] = Float32[7, 8]
        end
        doc = _pst_doc(
            Dict{String, Any}(
                "kind" => "grid",
                "source" => Dict{String, Any}("url_template" => "file://$dir/c.ncf"),
                "metadata" => Dict{String, Any}("esio_format" => "netcdf"),
            )
        )
        delete!(doc["models"]["Emis"]["variables"], "pair")
        provs = providers_from_document(doc; cache_root = joinpath(dir, "cache"))
        p = provs["Emis.single"]
        @test _PST.provider_is_const(p)
        @test _PST.provider_sample_times(p, 0.0) == Float64[]
        @test _PST.provider_sample_times(p, 1.0e9) == Float64[]
        @test vec(_PST.provider_sample(p, 0.0)) == [7.0, 8.0]
        @test _PST.provider_sample_times(p.inner, 0.0) == Float64[]
    end
end

struct _PSTMock
    times::Vector{Float64}
end
_PST.provider_refresh_times(p::_PSTMock) = p.times

@testset "provider_sample_times — the default" begin
    @test _PST.provider_sample_times(_PSTMock(Float64[]), 3.0) == Float64[]
    err = try
        _PST.provider_sample_times(_PSTMock([0.0, 10.0]), 3.0)
        nothing
    catch e
        e
    end
    @test err isa _PST.RefreshError
    @test err.code == _PST.ERROR_CODES.PROVIDER_METHOD_MISSING
end
