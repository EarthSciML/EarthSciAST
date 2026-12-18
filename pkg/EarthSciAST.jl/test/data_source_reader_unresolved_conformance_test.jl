# Manifest-driven adapter for `tests/conformance/data_source_reader_unresolved`.
#
# `providers_from_document` refuses a data source it builds that declares no
# `metadata.esio_format` and whose location's extension names no reader
# (esm-spec §8.1.1, §9.6.6), and never skips it. No case reads a file. The
# Python and Rust mirrors read the same manifest.

using Test
using EarthSciAST
using EarthSciIO
import JSON

const _DSRU_DIR = normpath(
    joinpath(@__DIR__, "..", "..", "..", "tests", "conformance", "data_source_reader_unresolved")
)

@testset "conformance: data_source_reader_unresolved (esm-spec §8.1.1)" begin
    manifest = JSON.parsefile(joinpath(_DSRU_DIR, "manifest.json"))
    code = String(manifest["code"])
    @test code == EarthSciAST.ERROR_CODES.DATA_SOURCE_READER_UNRESOLVED
    @test code in EarthSciAST.error_code_names()
    for case in manifest["cases"]
        @testset "$(case["id"])" begin
            path = joinpath(_DSRU_DIR, String(case["path"]))
            doc = get(case, "load", false) ? EarthSciAST.load_path(path) : JSON.parsefile(path)
            loaders = case["loaders"] === nothing ? nothing : String.(case["loaders"])
            mktempdir() do dir
                build() = EarthSciAST.providers_from_document(
                    doc; cache_root = joinpath(dir, "cache"), loaders
                )
                if case["expect"] == "refuse"
                    err = try
                        build()
                        nothing
                    catch e
                        e
                    end
                    @test err isa EarthSciAST.RefreshError
                    @test err !== nothing && err.code == code
                    @test err !== nothing && occursin(String(case["source"]), sprint(showerror, err))
                elseif case["expect"] == "providers"
                    @test sort!(collect(keys(build()))) == sort!(String.(case["providers"]))
                else
                    @test case["expect"] == "no_providers"
                    @test isempty(build())
                end
            end
        end
    end
    @testset "reader inferred from the extension" begin
        for entry in manifest["inference"]
            url = String(entry["url_template"])
            @test EarthSciAST.reader_format(get(entry, "metadata", nothing), url) ==
                entry["reader"]
        end
    end
end
