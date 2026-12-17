# The cost of one evaluation of a document against the number of cells it
# covers (its width), through the entry points a runtime calls, with
# EarthSciAST's native compiler on the calling thread: the whole-domain program
# (`rhs!(du, prog, ws, u, aux, p, t, fs)`), the evaluation at a list of cells
# (`rhs!(du, cell_program(prog, sets), ...)`) and the lane program
# (`rhs!(du, lanes(prog, kind, sets), ...)`). For every entry point and width it
# prints the time per call and per cell, the bytes and allocations per call, and
# the generated functions the evaluation's workspace holds. The Rust
# counterpart is `pkg/earthsci-ast-rs/examples/kernel_width.rs`; the state file
# and the options are the same. See README.md beside this file.
#
#     julia --project=<env with EarthSciAST> kernel_width.jl <document.esm> <state.json> \
#         [--widths 1,8,59,512] [--entries whole,cells,lanes] [--sets lev] \
#         [--lane-kind columns|cells] [--chunk N] [--min-time 1.0] [--json out.json] \
#         [--no-runtime-array-parameters]
#
# `--chunk N` builds the cell and lane programs with `chunk = N` at every width
# (a call evaluates its cells N at a time, a short batch padded to N); without
# it the chunk is the width, as the Rust benchmark's capacity is.

using EarthSciAST
using JSON
using Printf

const ESA = EarthSciAST

function parse_args(args)
    o = Dict{String, Any}(
        "widths" => [1, 8, 59, 512], "entries" => ["whole", "cells", "lanes"],
        "sets" => nothing, "lane-kind" => "columns", "chunk" => nothing,
        "min-time" => 1.0, "json" => nothing, "runtime-array-parameters" => true,
    )
    pos = String[]
    i = 1
    while i <= length(args)
        a = args[i]
        if a == "--no-runtime-array-parameters"
            o["runtime-array-parameters"] = false
            i += 1
        elseif startswith(a, "--")
            k = a[3:end]
            v = args[i + 1]
            i += 2
            o[k] = k == "widths" ? parse.(Int, split(v, ',')) :
                k in ("entries", "sets") ? String.(split(v, ',')) :
                k == "chunk" ? parse(Int, v) :
                k == "min-time" ? parse(Float64, v) : v
        else
            push!(pos, a)
            i += 1
        end
    end
    length(pos) == 2 || error("usage: kernel_width.jl <document.esm> <state.json> [options]")
    return pos[1], pos[2], o
end

# The unknowns EarthSciAST's missing-initial-value refusal names, as base names.
function unset_names(e)
    (e isa ESA.TreeWalkError && e.code == "E_TREEWALK_MISSING_INITIAL_VALUE") || return String[]
    m = match(r"\(('[^)]*)\)", e.detail)
    m === nothing && return String[]
    return unique!(String[first(split(x.captures[1], '['; limit = 2)) for x in eachmatch(r"'([^']*)'", m.captures[1])])
end

# The document's program as a runtime builds it: native, its shaped parameters
# as runtime slots. An unknown without a starting value starts from zero: the
# benchmark sets the state itself.
function build(path, runtime_array_parameters)
    flat = ESA.flatten(ESA.load_path(path))
    filled = Set{String}()
    while true
        u0 = isempty(filled) ? nothing : Dict{String, Float64}(n => 0.0 for n in filled)
        prob = try
            ESA.esm_problem(
                flat, (0.0, 1.0); compiler = :native, program_build = true,
                runtime_array_parameters = runtime_array_parameters, u0 = u0
            )
        catch e
            new = setdiff(unset_names(e), filled)
            isempty(new) && rethrow()
            union!(filled, new)
            continue
        end
        return prob, ESA.rhs_program(prob)
    end
    return
end

numbers(v::AbstractVector) = reduce(vcat, (numbers(x) for x in v); init = Float64[])
numbers(v::Number) = [Float64(v)]
numbers(::Nothing) = [NaN]

function inputs(prob, prog, state)
    missing_ = String[]
    L = ESA.tile_layout(prog)
    u = Vector{Float64}(copy(prob.u0))
    length(u) == L.n_u || (u = zeros(L.n_u))
    aux = zeros(L.n_aux)
    for (blocks, key, dst) in ((L.u, "u", u), (L.aux, "aux", aux))
        for b in blocks
            n = prod(length.(b.storage); init = 1)
            v = get(get(state, key, Dict()), b.name, nothing)
            if v === nothing
                n > 0 && push!(missing_, "$key.$(b.name)")
                continue
            end
            xs = numbers(v)
            # A block of another shape (a name another document uses too)
            # keeps its default, listed as missing.
            if length(xs) != n
                push!(missing_, "$key.$(b.name) ($(length(xs)) values in the state file, the block $n)")
                continue
            end
            dst[b.base:(b.base + n - 1)] .= xs
        end
    end
    pv = get(state, "parameters", Dict())
    p = Float64[]
    for s in ESA.parameters(prog)
        x = get(pv, s.name, nothing)
        x === nothing && push!(missing_, "parameters.$(s.name)")
        push!(p, x === nothing ? something(s.default, 0.0) : Float64(x))
    end
    fv = get(state, "forcing", Dict())
    defaults = ESA.default_forcing_set(prog)
    bufs = Vector{Float64}[]
    for (i, s) in enumerate(ESA.forcing_slots(prog))
        x = get(fv, s.name, nothing)
        x === nothing && push!(missing_, "forcing.$(s.name)")
        push!(bufs, x === nothing ? copy(defaults.bufs[i]) : numbers(x))
    end
    fs = ESA.forcing_set(prog, bufs)
    t = Float64(get(state, "t", 0.0))
    return (; t, u, aux, p, fs, missing = missing_)
end

function cell_sets(prog, given)
    given === nothing || return String.(given)
    blocks = [b for b in ESA.tile_layout(prog).u if prod(length.(b.storage); init = 1) > 0]
    isempty(blocks) && error("the program has no state")
    sets = [s for s in first(blocks).sets if all(b -> s in b.sets, blocks)]
    isempty(sets) && error("no index set is on every state; name the cell sets with --sets")
    return sets
end

# `width` cells of the sets (a [D, width] matrix), every cell of the sets in
# storage order, again from the first when the width is larger.
function cells_of(prog, sets, width)
    b = first(b for b in ESA.tile_layout(prog).u if all(s -> s in b.sets, sets) && prod(length.(b.storage); init = 1) > 0)
    ranges = [b.storage[findfirst(==(s), b.sets)] for s in sets]
    n = prod(length.(ranges); init = 1)
    cells = Matrix{Int}(undef, length(sets), width)
    for k in 0:(width - 1)
        c = k % max(n, 1)
        for (d, r) in enumerate(ranges)
            cells[d, k + 1] = first(r) + c % length(r)
            c ÷= length(r)
        end
    end
    return cells, n
end

# Each lane's column of the whole-domain inputs at its cell, in the lane layout.
function lane_inputs(prog, lp, inp, cells, sets)
    lay = ESA.lane_layout(lp)
    W = size(cells, 2)
    whole = ESA.tile_layout(prog)
    byname = Dict(b.name => b for b in vcat(whole.u, whole.aux))
    u = zeros(lay.n_u * W)
    aux = zeros(lay.n_aux * W)
    for (blocks, src, dst) in ((lay.u, inp.u, u), (lay.aux, inp.aux, aux))
        for lb in blocks
            wb = byname[lb.name]
            for l in 1:W
                column = [wb.base]
                for (d, s) in enumerate(wb.sets)
                    k = findfirst(==(s), sets)
                    if k === nothing
                        column = [c + j * wb.strides[d] for j in 0:(length(wb.storage[d]) - 1) for c in column]
                    else
                        column .+= (cells[k, l] - first(wb.storage[d])) * wb.strides[d]
                    end
                end
                for (e, slot) in enumerate(column)
                    dst[(lb.offset + e - 1) * W + l] = src[slot]
                end
            end
        end
    end
    return u, aux
end

# The generated functions reachable from `x` (an evaluation's workspace): the
# RuntimeGeneratedFunctions (one per generated section) and the sub-functions
# their bodies were split into.
function generated_functions(x)
    seen = IdDict{Any, Nothing}()
    counts = Dict("functions" => 0, "subfunctions" => 0)
    stack = Any[x]
    while !isempty(stack)
        y = pop!(stack)
        isbits(y) && continue
        haskey(seen, y) && continue
        seen[y] = nothing
        if y isa ESA.RuntimeGeneratedFunctions.RuntimeGeneratedFunction
            counts["functions"] += 1
            continue
        end
        if y isa ESA._CGFns
            counts["subfunctions"] += length(y.fns)
            continue
        end
        y isa Union{Module, DataType, UnionAll, Union, Method, Core.MethodInstance, String, Symbol, Expr} && continue
        if y isa AbstractArray
            eltype(y) <: Union{Number, Bool} || append!(stack, (v for v in y if v !== nothing))
            continue
        end
        if y isa AbstractDict
            for (k, v) in y
                push!(stack, k)
                push!(stack, v)
            end
            continue
        end
        T = typeof(y)
        for f in 1:fieldcount(T)
            isdefined(y, f) && push!(stack, getfield(y, f))
        end
    end
    return counts
end

# Seconds per call of `f`: the median over batches of at least 20 ms each,
# after warm-up calls, until `min_time` has passed; the smallest batch mean;
# and the bytes and allocations of one call.
function timeit(f, min_time)
    for _ in 1:3
        f()
    end
    one = max(@elapsed(f()), 1.0e-9)
    per = max(1, ceil(Int, 0.02 / one))
    means = Float64[]
    calls = 0
    start = time()
    while length(means) < 5 || time() - start < min_time
        t = @elapsed for _ in 1:per
            f()
        end
        push!(means, t / per)
        calls += per
    end
    sort!(means)
    stats = @timed f()
    allocs = Base.gc_alloc_count(stats.gcstats)
    return means[cld(length(means), 2)], means[1], calls, stats.bytes, allocs
end

function main(args)
    doc, statefile, o = parse_args(args)
    t0 = time()
    prob, prog = build(doc, o["runtime-array-parameters"])
    build_s = time() - t0
    state = JSON.parsefile(statefile)
    inp = inputs(prob, prog, state)
    sets = cell_sets(prog, something(o["sets"], Some(get(state, "cell_sets", nothing))))
    _, domain = cells_of(prog, sets, 1)
    println(
        stderr, @sprintf(
            "%s: built in %.1f s; %d state elements, %d parameters, %d forcing slots; cell sets %s (%d cells)",
            doc, build_s, ESA.n_states(prog), length(ESA.parameters(prog)), length(ESA.forcing_slots(prog)), sets, domain
        )
    )
    isempty(inp.missing) || println(stderr, "  not in the state file (document defaults used): ", join(inp.missing, ", "))
    rows = Any[]
    @printf("%-6s %6s %12s %12s %12s %10s %10s %10s %8s\n", "entry", "width", "us/call", "us/cell", "first s", "bytes", "allocs", "functions", "subfns")
    function report(entry, width, tm, first_s, ws; extra...)
        g = generated_functions(ws)
        @printf(
            "%-6s %6d %12.2f %12.3f %12.2f %10d %10d %10d %8d\n", entry, width, tm[1] * 1.0e6, tm[1] * 1.0e6 / width,
            first_s, tm[4], tm[5], g["functions"], g["subfunctions"]
        )
        flush(stdout)
        return push!(
            rows, Dict{String, Any}(
                "entry" => entry, "width" => width, "seconds_per_call" => tm[1], "seconds_per_call_min" => tm[2],
                "calls_timed" => tm[3], "bytes_per_call" => tm[4], "allocations_per_call" => tm[5],
                "first_call_seconds" => first_s, "generated_functions" => g["functions"],
                "generated_subfunctions" => g["subfunctions"], (String(k) => v for (k, v) in extra)...,
            )
        )
    end
    if "whole" in o["entries"]
        ws = ESA.rhs_workspace(prog)
        # Each closure captures bindings assigned once, so a call is
        # specialised and allocates only what the evaluation allocates.
        f = let du = zeros(length(inp.u)), prog = prog, ws = ws, inp = inp
            () -> ESA.rhs!(du, prog, ws, inp.u, inp.aux, inp.p, inp.t, inp.fs)
        end
        first_s = @elapsed f()
        report("whole", domain, timeit(f, o["min-time"]), first_s, ws)
    end
    for width in o["widths"]
        cells, _ = cells_of(prog, sets, width)
        chunk = something(o["chunk"], width)
        if "cells" in o["entries"]
            cp = try
                ESA.cell_program(prog, sets; chunk = chunk)
            catch e
                println(stderr, "  no cell program at width $width: ", sprint(showerror, e))
                nothing
            end
            if cp !== nothing
                cw = ESA.rhs_workspace(cp)
                f = let du = zeros(length(inp.u)), cp = cp, cw = cw, inp = inp, cells = cells
                    () -> ESA.rhs!(du, cp, cw, inp.u, inp.aux, inp.p, inp.t, inp.fs, cells)
                end
                first_s = @elapsed f()
                report("cells", width, timeit(f, o["min-time"]), first_s, cw; chunk = chunk)
            end
        end
        if "lanes" in o["entries"]
            kind = o["lane-kind"] == "cells" ? :cells : :columns
            lp = try
                ESA.lanes(prog, kind, sets; chunk = chunk)
            catch e
                println(stderr, "  no lane program at width $width: ", sprint(showerror, e))
                nothing
            end
            if lp !== nothing
                lu, laux = lane_inputs(prog, lp, inp, cells, sets)
                ws = ESA.rhs_workspace(lp)
                f = let ldu = zeros(length(lu)), lp = lp, ws = ws, lu = lu, laux = laux, inp = inp, cells = cells, width = width
                    () -> ESA.rhs!(ldu, lp, ws, lu, laux, inp.p, inp.t, inp.fs, cells, width)
                end
                first_s = @elapsed f()
                report("lanes", width, timeit(f, o["min-time"]), first_s, ws; chunk = chunk, lane_kind = o["lane-kind"])
            end
        end
    end
    if o["json"] !== nothing
        open(o["json"], "w") do io
            JSON.print(
                io, Dict(
                    "language" => "julia", "document" => doc, "state" => statefile, "build_seconds" => build_s,
                    "n_states" => ESA.n_states(prog), "cell_sets" => sets, "domain_cells" => domain,
                    "missing" => inp.missing, "rows" => rows,
                ), 1
            )
        end
    end
    return
end

if abspath(PROGRAM_FILE) == @__FILE__
    main(ARGS)
end
