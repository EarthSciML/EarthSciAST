# The Julia batch driver of the document-format gate
# (scripts/run-document-format-gate.py). Run in a project with EarthSciAST and JSON:
#
#     julia --project=GATE_PROJECT julia_driver.jl print MANIFEST OUT
#     julia --project=GATE_PROJECT julia_driver.jl parse MANIFEST OUT

using EarthSciAST
using JSON

errtext(e) = first(split(sprint(showerror, e), '\n'))

const EXT = ("markdown" => (:markdown, "md"), "typst" => (:typst, "typ"))

function run_print(items, out)
    for item in items
        stem = joinpath(out, item["id"])
        canon = try
            # As in the document source tests, JSON.jl preserves large integer
            # tokens and supports string keys containing NUL.
            c = canonicalize_document(JSON.parsefile(item["path"]))
            write("$stem.canon.json", JSON.json(c))
            c
        catch e
            write("$stem.canon.error", errtext(e))
            continue
        end
        for (_, (fmt, ext)) in EXT
            try
                write("$stem.$ext", print_document(canon, fmt))
            catch e
                write("$stem.$ext.error", errtext(e))
            end
        end
    end
    return
end

function run_parse(items, out)
    formats = Dict(EXT)
    for item in items
        stem = joinpath(out, item["id"])
        try
            doc = parse_document(read(item["path"], String), first(formats[item["format"]]))
            write("$stem.json", JSON.json(doc))
        catch e
            write("$stem.error", errtext(e))
        end
    end
    return
end

function main(args)
    mode, manifest, out = args
    items = JSON.parsefile(manifest, Vector{Dict{String, String}})
    return mode == "print" ? run_print(items, out) :
        mode == "parse" ? run_parse(items, out) : error("unknown mode $mode")
end

main(ARGS)
