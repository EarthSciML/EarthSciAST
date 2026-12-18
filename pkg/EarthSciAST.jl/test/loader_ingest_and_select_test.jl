# The loader-ingest surface of esm-spec §8.9, executed: `reader_options`,
# `codes`, `record_filter`, `extent` and `select` served by
# `providers_from_document` + `esm_problem`, over real local fixtures (an FF10 zip
# and a Zarr v2 store, both over the `file` transport — no network).
#
# The document under test is the committed conformance fixture
# `tests/valid/data_sources_ingest_and_select.esm`; only its two `url_template`s
# are patched onto the temporary fixtures, so what the validation sweep checks
# and what this file runs are the same declaration. The Rust mirror is
# `pkg/earthsci-ast-rs/tests/loader_ingest_and_select.rs` — same fixture, same
# numbers, which is the point of the exercise.
#
# ESM_COMPLIANCE_VALIDATION_MATRIX rows exercised here:
#   FORMAT-08-A-006  an unrecognised `reader_options` key is an ERROR
#   FORMAT-08-A-007  a text column with no `codes` map is a boundary error
#   FORMAT-08-A-008  a dropped record leaves EVERY variable of the loader
#   FORMAT-08-A-009  `select` is over the DELIVERED axis; both paths agree
#   FORMAT-08-A-010  `extent` closes a metaparameter before the typed load

using Test
using EarthSciAST
using EarthSciIO
using EarthSciIO: Cache, LocalStore, const_provider
import Blosc
import JSON
import ZipFile
import Parquet2
import DiffEqCallbacks, OrdinaryDiffEqTsit5, SciMLBase

include("testutils.jl")  # TESTUTILS_REPO_ROOT

const EA_LIS = EarthSciAST

# --------------------------------------------------------------------------- #
# Fixtures — an EPA-2016fd-shaped FF10 zip and a 1-D Zarr v2 grid store.
# --------------------------------------------------------------------------- #

# The FF10 point schema's 77 columns, by the indices this fixture writes.
const _LIS_N_COL = 77
const _LIS_C_POLID = 13      # 1-based Julia index of FF10 column 12 (0-based)
const _LIS_C_ANN = 14
const _LIS_C_LON = 24
const _LIS_C_LAT = 25

function _lis_ff10_row(polid, ann, lon, lat)
    r = fill("", _LIS_N_COL)
    r[1] = "US"; r[2] = "01001"
    r[_LIS_C_POLID] = polid; r[_LIS_C_ANN] = ann
    r[_LIS_C_LON] = lon; r[_LIS_C_LAT] = lat
    return join(r, ",")
end

# Two `*egu*` members plus one the glob must exclude. The `*egu*` rows, in the
# order the reader concatenates them (member name ascending), and what the
# document's declarations do to each:
#
#   | POLID | ann | lon | fate                                        |
#   | NOX   | 100 | -90 | kept, code 36                               |
#   | CO    |  50 | -91 | DROPPED — not in the `codes` map            |
#   | SO2   |  25 |     | DROPPED — blank longitude is not finite     |
#   | nox   |   7 | -92 | kept, code 36 (`case_insensitive`)          |
#   | VOC   |   3 | -93 | kept, code 1                                |
function _lis_write_ff10_zip(dir)
    header = join(
        vcat(
            [
                "country_cd", "region_cd", "tribal_code", "facility_id",
                "unit_id", "rel_point_id", "process_id", "agy_facility_id",
                "agy_unit_id", "agy_rel_point_id", "agy_process_id", "scc",
                "polid", "ann_value",
            ],
            ["col$i" for i in 14:(_LIS_N_COL - 1)]
        ), ","
    )
    member(rows) = "#FORMAT=FF10_POINT\n$header\n" * join(rows, "\n") * "\n"
    path = joinpath(dir, "2016fd_inputs_point.zip")
    w = ZipFile.Writer(path)
    for (name, rows) in [
            (
                "point/egu_alpha.csv", [
                    _lis_ff10_row("NOX", "100.0", "-90.0", "40.0"),
                    _lis_ff10_row("CO", "50.0", "-91.0", "41.0"),
                    _lis_ff10_row("SO2", "25.0", "", "42.0"),
                ],
            ),
            (
                "point/egu_beta.csv", [
                    _lis_ff10_row("nox", "7.0", "-92.0", "43.0"),
                    _lis_ff10_row("VOC", "3.0", "-93.0", "44.0"),
                ],
            ),
            ("point/ptnonipm.csv", [_lis_ff10_row("NOX", "999.0", "-94.0", "45.0")]),
        ]
        f = ZipFile.addfile(w, name; method = ZipFile.Store)
        write(f, member(rows))
    end
    close(w)
    return "file://" * path
end

# A Zarr v2 store with one uncompressed 1-D `W` array, `W[i] = 100 + i`.
function _lis_write_grid_store(dir, n)
    store = joinpath(dir, "grid.zarr")
    arr = joinpath(store, "W")
    mkpath(arr)
    write(
        joinpath(arr, ".zarray"), JSON.json(
            Dict(
                "zarr_format" => 2, "shape" => [n], "chunks" => [n], "dtype" => "<f8",
                "compressor" => nothing, "fill_value" => 0.0, "order" => "C",
                "filters" => nothing
            )
        )
    )
    write(joinpath(arr, ".zattrs"), JSON.json(Dict("_ARRAY_DIMENSIONS" => ["cell"])))
    open(joinpath(arr, "0"), "w") do io
        for i in 0:(n - 1)
            write(io, htol(100.0 + i))
        end
    end
    return "file://" * store * "/"
end

"""The committed fixture with its two placeholder URLs pointed at `dir`."""
function _lis_document(dir)
    path = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", "data_sources_ingest_and_select.esm")
    doc = JSON.parsefile(path)
    doc["data_sources"]["EGU_Emis"]["source"]["url_template"] = _lis_write_ff10_zip(dir)
    doc["data_sources"]["Grid"]["source"]["url_template"] = _lis_write_grid_store(dir, 10)
    return doc
end

_lis_sample(providers, key) = Float64.(EA_LIS.provider_sample(providers[key], 0.0))

"""The `update.from` binding of the parameter a provider key names.

From esm 1.0.0 the data binding lives on the CONSUMER: `codes`, `select` and
`unit_conversion` are fields of the reading parameter's `update.from`, not of a
variable the source declares — a source declares none (esm-spec §8.5)."""
function _lis_binding(doc, key::AbstractString)
    model, param = split(key, "."; limit = 2)
    return doc["models"][model]["variables"][param]["update"]["from"]
end

"""The `data_sources` key the parameter a provider key names reads."""
function _lis_source_of(doc, key::AbstractString)
    model, param = split(key, "."; limit = 2)
    return doc["models"][model]["variables"][param]["update"]["source"]
end

@testset "loader ingest + select (esm-spec §8.9)" begin

    # ---- U1: the ingest is the LOADER's, not the caller's ------------------ #

    @testset "the document alone decodes, maps and filters the FF10 table" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            # reader_options selected the two *egu* members and dropped their
            # header lines; codes mapped POLID; record_filter removed the
            # unmapped CO record and the SO2 record with no longitude. All of it
            # from the declaration — FORMAT-08-A-006/007/008.
            @test _lis_sample(providers, "Ingest.pollutant") == [36.0, 36.0, 1.0]
            @test _lis_sample(providers, "Ingest.annual") == [100.0, 7.0, 3.0]
            @test _lis_sample(providers, "Ingest.lon") == [-90.0, -92.0, -93.0]
            @test _lis_sample(providers, "Ingest.lat") == [40.0, 43.0, 44.0]

            pinned = EA_LIS.providers_from_document(
                doc; cache_root = joinpath(dir, "cache"), _skip_consumer = ==("Ingest.pollutant")
            )
            @test !haskey(pinned, "Ingest.pollutant")
            @test _lis_sample(pinned, "Ingest.annual") == [100.0, 7.0, 3.0]
        end
    end

    @testset "a pinned coded column still feeds the shared finite filter" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            push!(doc["data_sources"]["EGU_Emis"]["record_filter"]["require_finite"], "POLID")
            _lis_binding(doc, "Ingest.pollutant")["codes"]["unmapped"] = 0.0
            providers = EA_LIS.providers_from_document(
                doc; cache_root = joinpath(dir, "cache"), _skip_consumer = ==("Ingest.pollutant")
            )
            @test !haskey(providers, "Ingest.pollutant")
            @test _lis_sample(providers, "Ingest.annual") == [100.0, 50.0, 7.0, 3.0]

            # When another consumer decodes POLID, the pinned parameter's
            # stricter map must not reject the otherwise valid CO record.
            variables = doc["models"]["Ingest"]["variables"]
            variables["pollutant_copy"] = deepcopy(variables["pollutant"])
            _lis_binding(doc, "Ingest.pollutant")["codes"]["unmapped"] = "error"
            providers = EA_LIS.providers_from_document(
                doc; cache_root = joinpath(dir, "cache"), _skip_consumer = ==("Ingest.pollutant")
            )
            @test _lis_sample(providers, "Ingest.annual") == [100.0, 50.0, 7.0, 3.0]
        end
    end

    @testset "every parameter fed by a filtered source declares the same extent" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            provs = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            @test !isempty(provs)
            for (key, p) in provs
                declared = EA_LIS.provider_extent_metaparameter(p)
                # `extent` is the SOURCE's, inherited by every parameter that
                # reads it. A provider key names the consuming parameter, so the
                # source comes from the parameter's own `update` (esm-spec §8.5)
                # rather than from a prefix on the key.
                if _lis_source_of(doc, key) == "EGU_Emis"
                    @test declared == "N_REC"
                else
                    @test declared === nothing
                end
            end
        end
    end

    @testset "prepare discovers N_REC and the graph is sized by it" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            # NOTE the absent metaparameters: the caller passes NO N_REC. The
            # document declares that the loader knows it (FORMAT-08-A-010).
            prep = EA_LIS.esm_problem(
                doc, (0.0, 1.0); providers = providers, pushdown_rewrite = true
            )
            @test EA_LIS.observed_field(prep, "is_NOx") == [1.0, 1.0, 0.0]
            # 100 + 7 — the dropped CO/SO2 records contribute nothing, because
            # they are not records.
            @test only(EA_LIS.observed_field(prep, "E_NOx")) == 107.0
        end
    end

    @testset "a caller binding that contradicts the discovered extent errors" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            err = try
                EA_LIS.esm_problem(
                    doc, (0.0, 1.0); providers = providers, pushdown_rewrite = true,
                    metaparameters = Dict("N_REC" => 5)
                )  # the RAW row count
                nothing
            catch e
                e
            end
            @test err !== nothing            # never silently prefer either side
            msg = sprint(showerror, err)
            @test occursin("N_REC", msg)
            @test occursin("discovers 3", msg)
        end
    end

    # Two models may declare the SAME parameter name against one source, binding
    # it to different columns. The provider key separates them (it is the
    # flattened name), and so must the shared decode's column identity — keyed by
    # the LOCAL name, both would resolve to one column and one of the two models
    # would silently read the other's data.
    @testset "same-named parameters in two models keep their own columns" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            # A second model reading the same source, whose `lon` is the LATITUDE
            # column — so a collision would be visible as latitude values.
            doc["models"]["Ingest2"] = Dict{String, Any}(
                "system_kind" => "nonlinear",
                "equations" => Any[],
                "variables" => Dict{String, Any}(
                    "lon" => Dict{String, Any}(
                        "type" => "parameter",
                        "units" => "degree",
                        "default" => 0.0,
                        "shape" => Any["emis_records"],
                        "update" => Dict{String, Any}(
                            "kind" => "data",
                            "source" => "EGU_Emis",
                            "from" => Dict{String, Any}("file_variable" => "LATITUDE"),
                        ),
                    ),
                ),
            )
            cache = joinpath(dir, "cache")
            provs = EA_LIS.providers_from_document(doc; cache_root = cache)
            @test haskey(provs, "Ingest.lon") && haskey(provs, "Ingest2.lon")
            @test _lis_sample(provs, "Ingest.lon") == [-90.0, -92.0, -93.0]
            @test _lis_sample(provs, "Ingest2.lon") == [40.0, 43.0, 44.0]
        end
    end

    @testset "a text column with no codes map is a boundary error" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            delete!(_lis_binding(doc, "Ingest.pollutant"), "codes")
            provs = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            err = try
                EA_LIS.provider_sample(provs["Ingest.pollutant"], 0.0)
                nothing
            catch e
                e
            end
            @test err !== nothing            # a text forcing must not load
            msg = sprint(showerror, err)
            @test occursin("decoded as strings", msg)
            @test occursin("codes", msg)
            @test occursin("provider_data_invalid", msg)
        end
    end

    @testset "an unmapped code under unmapped = \"error\" is a data error" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            _lis_binding(doc, "Ingest.pollutant")["codes"]["unmapped"] = "error"
            provs = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            err = try
                EA_LIS.provider_sample(provs["Ingest.pollutant"], 0.0)
                nothing
            catch e
                e
            end
            @test err !== nothing            # the CO record is not in the map
            msg = sprint(showerror, err)
            @test occursin("is not in its declared", msg)
            @test occursin("provider_data_invalid", msg)
        end
    end

    @testset "a codes map on a numeric column is a data error" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            _lis_binding(doc, "Ingest.lon")["codes"] = Dict("map" => Dict("A" => 1))
            provs = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            err = try
                EA_LIS.provider_sample(provs["Ingest.lon"], 0.0)
                nothing
            catch e
                e
            end
            @test err !== nothing
            msg = sprint(showerror, err)
            @test occursin("a code map maps a TEXT", msg)
            @test occursin("provider_data_invalid", msg)
        end
    end

    # FORMAT-08-A-006: an unrecognised `reader_options` key is an ERROR, never a
    # silently-ignored one. EarthSciIO enforces it at Provider construction, so
    # a mis-spelling fails where `providers_from_document` builds the provider.
    @testset "an unrecognised reader_options key is refused" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            doc["data_sources"]["EGU_Emis"]["reader_options"] =
                Dict("member_filter" => "*egu*", "skip_header_row" => true)
            err = try
                EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
                nothing
            catch e
                e
            end
            @test err !== nothing
            msg = sprint(showerror, err)
            @test occursin("member_filter", msg)
            @test occursin("member_glob", msg)     # says what it DOES take
        end
    end

    # ---- U2: a range select in the loader ---------------------------------- #

    @testset "a range select delivers a prefix of the same on-disk array" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            full = _lis_sample(providers, "Ingest.W")
            @test length(full) == 10               # the unselected variable is unaffected
            @test full[1] == 100.0
            # `stop` is the METAPARAMETER NAME N_SRC (default 4), not a literal.
            prefix = _lis_sample(providers, "Ingest.src_W")
            @test prefix == full[1:4]
            @test prefix == [100.0, 101.0, 102.0, 103.0]
        end
    end

    # FORMAT-08-A-009: pushing the selection to the reader and applying it after
    # the read MUST agree exactly. `Ingest.src_W` is store-backed (pushed down);
    # the same declaration over a filtered table is applied engine-side.
    @testset "reader-pushed and engine-applied selections agree" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            provs = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            src = provs["Ingest.src_W"]
            @test src.push_to_reader                       # zarr fetches pre-sliced
            pushed = Float64.(EA_LIS.provider_sample(src, 0.0))
            # the same provider forced onto the post-read path
            EXT = Base.get_extension(EarthSciAST, :EarthSciASTEarthSciIOExt)
            engine = EXT.DeclaredProvider(
                src.key, src.varname, src.inner, src.table,
                src.column, src.select, false, src.extent_mp,
                src.unit_conversion, src.origin
            )
            @test Float64.(EA_LIS.provider_sample(engine, 0.0)) == pushed
        end
    end

    @testset "a range select over a filtered table counts SURVIVING records" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            # A loader-level select is the default for every variable of the
            # loader — which is what keeps a truncated table aligned.
            doc["data_sources"]["EGU_Emis"]["select"] =
                Dict("axes" => [Dict("range" => Dict("start" => 0, "stop" => 2))])
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            # [0:2] is the first two SURVIVING records (100, 7) — never the first
            # two raw rows (100, 50) of which one is dropped.
            @test _lis_sample(providers, "Ingest.annual") == [100.0, 7.0]
            @test _lis_sample(providers, "Ingest.pollutant") == [36.0, 36.0]
            @test _lis_sample(providers, "Ingest.lon") == [-90.0, -92.0]
        end
    end

    @testset "a truncated table re-discovers its own smaller extent" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            doc["data_sources"]["EGU_Emis"]["select"] =
                Dict("axes" => [Dict("range" => Dict("start" => 0, "stop" => 2))])
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            insp = EA_LIS.BuildInspection()
            prep = EA_LIS.esm_problem(
                doc, (0.0, 1.0); providers = providers, inspect = insp,
                pushdown_rewrite = true
            )
            @test only(EA_LIS.observed_field(prep, "E_NOx")) == 107.0
            # N_REC follows the DELIVERED records, so a reduced run needs no
            # other knob.
            @test length(EA_LIS.observed_field(prep, "is_NOx")) == 2
        end
    end

    @testset "the selected prefix reaches the model as its own axis" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            providers = EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
            insp = EA_LIS.BuildInspection()
            prep = EA_LIS.esm_problem(
                doc, (0.0, 1.0); providers = providers, inspect = insp,
                pushdown_rewrite = true
            )
            w = EA_LIS.observed_field(prep, "src_width")
            # src_W is delivered on src_cells (N_SRC), not the full pop_cells axis
            @test size(w) == (4,)
            @test w == [101.0, 102.0, 103.0, 104.0]
        end
    end

    @testset "an unrecognised axis selector is refused at construction" begin
        mktempdir() do dir
            doc = _lis_document(dir)
            _lis_binding(doc, "Ingest.src_W")["select"] =
                Dict("axes" => [Dict("prefix" => 4)])
            err = try
                EA_LIS.providers_from_document(doc; cache_root = joinpath(dir, "cache"))
                nothing
            catch e
                e
            end
            @test err !== nothing               # an unknown selector is not ignored
            @test occursin("unrecognised axis selector keys", sprint(showerror, err))
        end
    end
end

@testset "inline tests read ingested parameters and integrate their consumers" begin
    path = joinpath(
        TESTUTILS_REPO_ROOT, "tests", "conformance", "native_model_shapes",
        "ingest", "assert_ingested_parameter.esm"
    )
    loaded = load_path(path; metaparameters = Dict("n_rows" => 4))
    for compiler in (:native, :interpreter), input in (path, loaded)
        rows = run_inline_tests(input; compiler)
        @test length(rows) == 5
        @test all(r -> r.passed, rows)
    end
end

@testset "inline pins and source extents" begin
    mktempdir() do dir
        fixture = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "conformance", "native_model_shapes",
            "ingest", "assert_ingested_parameter.esm"
        )
        doc = JSON.parsefile(fixture)
        csv = joinpath(dir, "rows.csv")
        source = doc["data_sources"]["rows_table"]
        source["source"]["url_template"] = "file://" * csv
        source["reader_options"] = Dict("numeric_columns" => ["val"])
        delete!(source, "metadata")
        model = doc["models"]["AssertIngestedParameter"]
        test = only(model["tests"])
        test["assertions"] = [
            Dict("variable" => "v_total", "time" => 0.0, "expected" => 6.0),
            Dict("variable" => "m_val", "time" => 0.0, "coords" => Dict("rows" => 3), "expected" => 2.0),
        ]
        path = joinpath(dir, "pinned_extent.esm")

        @testset "whole-array pin uses the resolved grid offline" begin
            offline = deepcopy(doc)
            offline["metaparameters"]["n_rows"]["default"] = 3
            offline_test = only(offline["models"]["AssertIngestedParameter"]["tests"])
            offline_test["parameter_overrides"] = Dict("m_val" => [3.0, 1.0, 2.0])
            write(path, JSON.json(offline))

            results = run_inline_tests(path)
            @test all(r -> r.passed, results)
            @test [r.actual for r in results] == [6.0, 2.0]
        end

        @testset "a whole-array pin satisfies a shared extent in either source order" begin
            write(csv, "val\n1\n4\n9\n")
            for (coords, emissions) in (("a_coords", "z_emissions"), ("z_coords", "a_emissions"))
                shared = deepcopy(doc)
                shared["metaparameters"]["n_rows"]["default"] = 3
                shared_model = shared["models"]["AssertIngestedParameter"]
                vars = shared_model["variables"]
                vars["m_val"]["update"]["source"] = coords
                vars["m_emissions"] = deepcopy(vars["m_val"])
                vars["m_emissions"]["update"]["source"] = emissions
                sources = shared["data_sources"]
                sources[coords] = pop!(sources, "rows_table")
                sources[emissions] = deepcopy(sources[coords])
                sources[emissions]["source"]["url_template"] = "file://" * joinpath(dir, "missing.csv")
                inline = only(shared_model["tests"])
                inline["parameter_overrides"] =
                    Dict("m_val" => [3.0, 1.0, 2.0], "m_emissions" => 2.0)
                push!(
                    inline["assertions"],
                    Dict("variable" => "m_emissions", "time" => 0.0, "coords" => Dict("rows" => 3), "expected" => 2.0)
                )
                write(path, JSON.json(shared))

                results = run_inline_tests(path)
                @test all(r -> r.passed, results)
                @test [r.actual for r in results] == [6.0, 2.0, 2.0]
            end
        end

        @testset "scalar pin preserves its source extent" begin
            write(csv, "val\n1\n4\n9\n")
            test["parameter_overrides"] = Dict("m_val" => 2.0)
            write(path, JSON.json(doc))

            results = run_inline_tests(path)
            @test all(r -> r.passed, results)
            @test [r.actual for r in results] == [6.0, 2.0]
        end

        @testset "extent-only table reads decode just the columns needed by the row mask" begin
            inventory = deepcopy(doc)
            ff10 = _lis_document(dir)["data_sources"]["EGU_Emis"]
            ff10["extent"]["metaparameter"] = "n_rows"
            inventory["data_sources"]["rows_table"] = ff10
            inventory_model = inventory["models"]["AssertIngestedParameter"]
            vars = inventory_model["variables"]
            vars["m_val"]["update"]["from"]["file_variable"] = "ANN_VALUE"
            vars["m_zpollutant"] = deepcopy(vars["m_val"])
            vars["m_zpollutant"]["update"]["from"] = Dict(
                "file_variable" => "POLID",
                "codes" => Dict("map" => Dict("NOX" => 36), "unmapped" => "error")
            )
            inline = only(inventory_model["tests"])
            inline["parameter_overrides"] = Dict("m_val" => 2.0, "m_zpollutant" => 36.0)
            # The five rows contain unmapped POLIDs and one non-finite longitude.
            inline["assertions"][1]["expected"] = 8.0
            push!(
                inline["assertions"],
                Dict("variable" => "m_zpollutant", "time" => 0.0, "coords" => Dict("rows" => 4), "expected" => 36.0)
            )
            write(path, JSON.json(inventory))

            results = run_inline_tests(path)
            @test all(r -> r.passed, results)
            @test [r.actual for r in results] == [8.0, 2.0, 36.0]

            vars["m_zpollutant"]["update"]["from"]["select"] =
                Dict("axes" => [Dict("range" => Dict("start" => 0, "stop" => 3))])
            write(path, JSON.json(inventory))
            results = run_inline_tests(path)
            @test !isempty(results)
            @test all(r -> r.code == "provider_extent_conflict", results)
        end

        @testset "extent discovery compares every pinned binding's selection" begin
            write(csv, "val,other\n1,10\n4,20\n9,30\n")
            source["reader_options"]["numeric_columns"] = ["val", "other"]
            other = deepcopy(model["variables"]["m_val"])
            other["update"]["from"] = Dict{String, Any}(
                "file_variable" => "other",
                "select" => Dict("axes" => [Dict("range" => Dict("start" => 0, "stop" => 2))])
            )
            model["variables"]["m_other"] = other
            test["parameter_overrides"] = Dict("m_val" => 2.0, "m_other" => 2.0)
            write(path, JSON.json(doc))

            results = run_inline_tests(path)
            @test !isempty(results)
            @test all(r -> r.code == "provider_extent_conflict", results)
        end
    end
end

@testset "a whole-array pin supplies a mounted record axis offline" begin
    mktempdir() do dir
        fixtures = joinpath(TESTUTILS_REPO_ROOT, "tests", "fixtures", "data_source_extent_scope")
        leaf = JSON.parsefile(joinpath(fixtures, "extent_axis_leaf.esm"))
        leaf["metaparameters"]["N_REC"]["default"] = 3
        write(joinpath(dir, "extent_axis_leaf.esm"), JSON.json(leaf))
        doc = JSON.parsefile(joinpath(fixtures, "extent_root_subsystem.esm"))
        doc["data_sources"]["EGU_Emis"]["source"]["url_template"] = "file://" * joinpath(dir, "missing.csv")
        host = doc["models"]["Host"]
        path = joinpath(dir, "mounted_extent.esm")

        for axis in ("records", "inventory_rows")
            host["subsystems"]["Ingest"]["index_set_rename"] = Dict("records" => axis)
            host["tests"] = [
                Dict(
                    "id" => "offline_mount",
                    "time_span" => Dict("start" => 0.0, "end" => 1.0),
                    "parameter_overrides" => Dict("Host.Ingest.annual" => [1.0, 2.0, 3.0]),
                    "assertions" => [
                        Dict(
                            "variable" => "Host.Ingest.annual_obs", "time" => 0.0,
                            "coords" => Dict(axis => 3), "expected" => 3.0
                        ),
                    ]
                ),
            ]
            write(path, JSON.json(doc))

            result = only(run_inline_tests(path))
            @test result.passed
            @test result.actual == 3.0
        end
    end
end

struct _InlineTestCadencedColumn end
EA_LIS.provider_refresh_times(::_InlineTestCadencedColumn) = [0.5]
EA_LIS.provider_sample(::_InlineTestCadencedColumn, t::Real) =
    t < 0.5 ? [1.0, 2.0, 4.0, 8.0] : [3.0, 4.0, 6.0, 10.0]

@testset "inline assertions read an observed at its historical forcing" begin
    path = joinpath(
        TESTUTILS_REPO_ROOT, "tests", "conformance", "native_model_shapes",
        "ingest", "assert_ingested_parameter.esm"
    )
    owner = "AssertIngestedParameter"
    file = load_path(path; metaparameters = Dict("n_rows" => 4))
    providers = Dict(owner * ".m_val" => _InlineTestCadencedColumn())
    for compiler in (:native, :interpreter)
        prob = esm_problem(file, (0.0, 1.0); providers, compiler)
        sim = SciMLBase.solve(prob, OrdinaryDiffEqTsit5.Tsit5(); saveat = [0.0, 1.0])
        @test SciMLBase.successful_retcode(sim)
        forcing_time = Ref{Union{Nothing, Float64}}(nothing)
        check(a) = EA_LIS._with_compiler_plan(EA_LIS._plan(compiler)) do
            EA_LIS._evaluate_assertion(
                a, sim, prob.var_map, prob.build.products, file, owner, dirname(path);
                ctx = EA_LIS._obs_ctx(prob), problem = prob, forcing_time
            )
        end
        @test check(EA_LIS.Assertion("v_total", 0.0, 15.0)) == 15.0
        @test check(EA_LIS.Assertion("m_val", 0.0, 1.0; coords = Dict("rows" => 1))) == 1.0
        @test check(EA_LIS.Assertion("v_total", 1.0, 23.0)) == 23.0
        @test check(EA_LIS.Assertion("", 0.0, 15.0; expression = EA_LIS.VarExpr("v_total"))) == 15.0
        @test check(EA_LIS.Assertion("v_total", 0.0, 15.0)) == 15.0
    end
end
