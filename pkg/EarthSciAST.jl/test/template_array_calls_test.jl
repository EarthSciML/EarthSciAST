# Template references with ARRAY parameters compiled as calls (call.jl): the
# array a reference binds is passed at run time (a state array, a const
# array, an inline const table), and a reduction bound bound to a literal is
# fixed per instance. Under both compilers the right-hand side must be bit for
# bit the build of the expanded document's, and the number of call targets
# must not grow with the number of tracers.

using Test
using JSON3
using EarthSciAST
using EarthSciAST: load_path, flatten, expand_flattened_refs

const _TA_N = 9

_ta_ref(name, bindings) = Dict(
    "op" => "apply_operator", "args" => Any[], "name" => name,
    "bindings" => bindings
)
_ta_op(op, args...) = Dict("op" => op, "args" => Any[args...])

@testset "a contraction calling a template with a state block tracks the state" begin
    n = 16
    zero_grid = Dict("op" => "makearray", "args" => [], "regions" => [[[1, n]]], "values" => [0.0])
    grid(expr, output_idx) = Dict(
        "op" => "faq", "args" => [], "output_idx" => output_idx, "ranges" => Dict("i" => [1, n]),
        "expr" => expr
    )
    total(a) = grid(_ta_ref("sample", Dict("a" => a, "j" => "i")), [])
    model = Dict(
        "operators" => Dict(
            "sample" => Dict(
                "params" => ["a", "j"],
                "body" => _ta_op("ifelse", _ta_op(">", "j", 1), _ta_op("index", "a", "j"), 0.0)
            )
        ),
        "variables" => Dict(
            "q" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0),
            "c" => Dict("type" => "unknown", "shape" => ["x"]),
            "k" => Dict("type" => "parameter", "default" => 3.0),
            "q_total" => Dict("type" => "unknown"),
            "c_total" => Dict("type" => "unknown"),
            "out" => Dict("type" => "unknown", "default" => 0.0)
        ),
        "equations" => [
            Dict("lhs" => Dict("op" => "D", "args" => ["q"], "wrt" => "t"), "rhs" => zero_grid),
            Dict("lhs" => "c", "rhs" => grid(_ta_op("*", "k", "i"), ["i"])),
            Dict("lhs" => "q_total", "rhs" => total("q")),
            Dict("lhs" => "c_total", "rhs" => total("c")),
            Dict(
                "lhs" => Dict("op" => "D", "args" => ["out"], "wrt" => "t"),
                "rhs" => _ta_op("+", "q_total", "c_total")
            ),
        ]
    )
    doc = Dict(
        "esm" => "2.5.0", "metadata" => Dict("name" => "StateBlockContraction"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => n)),
        "models" => Dict("M" => model)
    )
    flat = flatten(EarthSciAST.load_string(JSON3.write(doc)))
    f!, u0, p, _, vm, rep = EarthSciAST.Internal.build(flat; compiler = :native)
    @test get(rep.counts, :call_targets, 0) == 1
    @test rep.stats.n_mat_const_levels == 1
    @test rep.stats.n_const_slots == 1  # c_total
    @test rep.stats.n_dynamic_slots == 1  # q_total
    du = similar(u0)
    c_total = 3 * sum(2:n)
    f!(du, u0, p, 0.0)
    @test du[vm["M.out"]] == c_total + n - 1
    f!(du, 2 .* u0, p, 0.0)
    @test du[vm["M.out"]] == c_total + 2 * (n - 1)
end

@testset "whole-array template arguments follow RHS liveness" begin
    n = 4
    grid(expr) = Dict(
        "op" => "faq", "args" => [], "output_idx" => ["i"],
        "ranges" => Dict("i" => [1, n]), "expr" => expr
    )
    call = _ta_ref("sample", Dict("a" => "a", "j" => "i"))
    rate = Dict("lhs" => Dict("op" => "D", "args" => ["u"], "wrt" => "t"), "rhs" => grid(0.0))
    model = Dict(
        "operators" => Dict(
            "sample" => Dict(
                "params" => ["a", "j"],
                "body" => _ta_op("ifelse", _ta_op("<=", "j", 2), _ta_op("index", "a", "j"), 0.0)
            )
        ),
        "variables" => Dict(
            "u" => Dict("type" => "unknown", "shape" => ["x"], "default" => 1.0),
            "a" => Dict("type" => "unknown", "shape" => ["x"]),
            "diagnostic" => Dict("type" => "unknown", "shape" => ["x"]),
            "wet_table" => Dict("type" => "parameter", "shape" => ["wet"], "default" => [2.0, 3.0])
        ),
        "equations" => [
            rate,
            Dict("lhs" => "a", "rhs" => grid(_ta_op("*", _ta_op("index", "u", "i"), _ta_op("index", "wet_table", "i")))),
            Dict("lhs" => "diagnostic", "rhs" => grid(call)),
        ]
    )
    doc = Dict(
        "esm" => EarthSciAST.SCHEMA_VERSION, "metadata" => Dict("name" => "GuardedArrayCall"),
        "index_sets" => Dict(
            "x" => Dict("kind" => "interval", "size" => n),
            "wet" => Dict("kind" => "interval", "size" => 2)
        ),
        "models" => Dict("M" => model)
    )
    @testset "output-only call needs no RHS fill" begin
        flat = flatten(EarthSciAST.load_string(JSON3.write(doc)))
        _, _, _, _, _, rep = EarthSciAST.Internal.build(flat; compiler = :native)
        @test rep.stats.n_mat_array_obs == 0
        @test rep.stats.n_mat_levels == 0
    end

    @testset "an element call can read a contracted observed" begin
        sample = model["operators"]["sample"]
        sample["params"] = ["a"]
        sample["body"] = grid(
            _ta_op("ifelse", _ta_op("<=", "i", 2), _ta_op("index", "a", "i"), 0.0)
        )
        element_call = _ta_ref("sample", Dict("a" => "a"))
        rate["rhs"] = element_call
        model["equations"][3]["rhs"] = element_call
        producer = grid(_ta_op("*", "k", _ta_op("index", "u", "i")))
        producer["ranges"]["k"] = [1, 2]
        producer["reduce"] = "+"
        model["equations"][2]["rhs"] = producer

        prob = esm_problem(doc, (0.0, 1.0); compiler = :interpreter)
        du = similar(prob.u0)
        prob.f!(du, [2.0, 5.0, 7.0, 11.0], prob.p, 0.0)
        @test du == [6.0, 15.0, 0.0, 0.0]
        @test prob.build.products.stats.n_mat_array_obs == 1
    end
end

function _ta_templates()
    lib = JSON3.read(
        read(joinpath(pkgdir(EarthSciAST), "data", "lib", "interp.esm"), String), Dict{String, Any}
    )
    t = Dict{String, Any}("linear" => lib["operators"]["linear"])
    # A neighbour average of an array parameter around the caller's `i`, the
    # cells past the ends reading 0 (ghost cells).
    t["smooth"] = Dict(
        "params" => Any["q", "w"],
        "body" => _ta_op(
            "+",
            _ta_op("*", "w", _ta_op("index", "q", _ta_op("-", "i", 1))),
            _ta_op("*", _ta_op("-", 1, _ta_op("*", 2, "w")), _ta_op("index", "q", "i")),
            _ta_op("*", "w", _ta_op("index", "q", _ta_op("+", "i", 1)))
        ),
    )
    return t
end

function _ta_document(tracers)
    axis = Dict("op" => "const", "args" => Any[], "value" => Any[0.0, 1.0, 2.5, 4.0, 7.0])
    vars = Dict{String, Any}(
        "T" => Dict(
            "type" => "parameter", "units" => "1", "shape" => Any["x"],
            "default" => Any[0.2 + 0.1 * k for k in 1:_TA_N]
        ),
        "s" => Dict("type" => "unknown", "units" => "1", "default" => 0.5),
    )
    eqs = Any[]
    for (n, q) in enumerate(tracers)
        vars[q] = Dict("type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 1.0 + 0.1 * n)
        rate = _ta_ref(
            "linear", Dict(
                "table" => Dict("op" => "const", "args" => Any[], "value" => Any[1.0, 0.5, 0.25, 0.1, 0.05 * n]),
                "axis" => axis, "x" => _ta_op("*", "s", 3.0), "n" => 5
            )
        )
        push!(
            eqs, Dict(
                "lhs" => Dict(
                    "op" => "faq", "output_idx" => Any["i"], "args" => Any[],
                    "ranges" => Dict("i" => Any[1, _TA_N]),
                    "expr" => Dict("op" => "D", "args" => Any[_ta_op("index", q, "i")], "wrt" => "t"),
                ),
                "rhs" => Dict(
                    "op" => "faq", "output_idx" => Any["i"], "args" => Any[],
                    "ranges" => Dict("i" => Any[1, _TA_N]),
                    "expr" => _ta_op(
                        "-",
                        _ta_ref("smooth", Dict("q" => q, "w" => 0.25)),
                        _ta_op("*", rate, _ta_op("index", q, "i"))
                    ),
                ),
            )
        )
    end
    # A scalar equation reading a parameter table through the template.
    push!(
        eqs, Dict(
            "lhs" => Dict("op" => "D", "args" => Any["s"], "wrt" => "t"),
            "rhs" => _ta_op(
                "-", _ta_ref(
                    "linear", Dict(
                        "table" => "T",
                        "axis" => Dict("op" => "const", "args" => Any[], "value" => Any[Float64(k) for k in 1:_TA_N]),
                        "x" => _ta_op("+", 1.5, _ta_op("*", 4.0, "s")), "n" => _TA_N
                    )
                ), "s"
            ),
        )
    )
    return Dict(
        "esm" => "2.0.0",
        "metadata" => Dict("name" => "template_array_calls_1d"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => _TA_N)),
        "models" => Dict(
            "M" => Dict(
                "operators" => _ta_templates(),
                "variables" => vars,
                "equations" => eqs,
            )
        ),
    )
end

function _ta_build_and_probe(fix; atload = false, compiler = :native)
    flat = flatten(load_path(fix))
    atload && (flat = expand_flattened_refs(flat))
    (f, u0, p, _, _, rep), counts = EarthSciAST._with_counts(
        () -> EarthSciAST.Internal.build(flat; compiler = compiler)
    )
    dus = Vector{Float64}[]
    for (k, ti) in enumerate((0.0, 0.7, 3.25))
        u = Float64[0.3 + 0.4 * sin(0.37 * i * k) for i in eachindex(u0)]
        du = similar(u0)
        f(du, u, p, ti)
        push!(dus, copy(du))
    end
    du = similar(u0)
    f(du, u0, p, 0.1)
    alloc = @allocated f(du, u0, p, 0.2)
    return dus, counts, alloc
end

@testset "template references with array arguments compiled as calls" begin
    ntargets = Dict{Int, Int}()
    mktempdir() do dir
        for tracers in (["a"], ["a", "b", "c"])
            fix = joinpath(dir, "arrcalls_$(length(tracers)).esm")
            open(io -> JSON3.write(io, _ta_document(tracers)), fix, "w")
            fast, counts, alloc = _ta_build_and_probe(fix)
            atload, _, _ = _ta_build_and_probe(fix; atload = true)
            interp, icounts, _ = _ta_build_and_probe(fix; compiler = :interpreter)
            @test alloc == 0
            for k in 1:3
                @test fast[k] == atload[k]
                @test interp[k] == atload[k]
                @test sum(abs, fast[k]) > 0
            end
            # `smooth` (one state array kind) and `linear` (two instances:
            # n = 5 and n = 9, const tables) are calls, whatever the tracers.
            @test get(counts, :call_targets, 0) == 3
            @test get(icounts, :call_targets, 0) == 3
            ntargets[length(tracers)] = get(counts, :call_targets, 0)
        end
    end
    @test ntargets[3] == ntargets[1]
end

# Array-valued templates (a `faq` body over output indices) read per cell
# (`index`) and whole (a `makearray` region value): element calls, the reads
# made by the caller (lanes), bodies shared between instances that differ only
# in which cells they read, an array passed on to a nested call, and a
# compound binding read on one arm only, compiled into its instance.
function _ta_elem_document(tracers)
    N = _TA_N
    ix(a, s...) = _ta_op("index", a, s...)
    tpl = Dict{String, Any}(
        # Interior flux and the two boundary rows: the same arithmetic over
        # different cells (one compiled body for all three).
        "flux" => Dict(
            "params" => Any["q", "U"], "body" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => Dict("i" => Any[2, N - 1]),
                "expr" => _ta_op("*", ix("U", "i"), _ta_op("-", ix("q", _ta_op("+", "i", 1)), ix("q", _ta_op("-", "i", 1)))),
            )
        ),
        "flux_w" => Dict(
            "params" => Any["q", "U", "qbc"], "body" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => Dict("i" => Any[1, 1]),
                "expr" => _ta_op("*", ix("U", "i"), _ta_op("-", ix("q", 2), ix("qbc", 1))),
            )
        ),
        "flux_e" => Dict(
            "params" => Any["q", "U", "qbc"], "body" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => Dict("i" => Any[N, N]),
                "expr" => _ta_op("*", ix("U", "i"), _ta_op("-", ix("qbc", 1), ix("q", N - 1))),
            )
        ),
        # A whole-array observed of an array-valued template.
        "ramp" => Dict(
            "params" => Any[], "body" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["g"], "ranges" => Dict("g" => Any[1, N]),
                "expr" => _ta_op("*", 0.01, "g"),
            )
        ),
        # A reduction over its array argument, called by `outer`, which
        # passes its own array argument on and reads it on one arm only.
        "colsum" => Dict(
            "params" => Any["a", "w"], "body" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => Dict("m" => Any[1, N]),
                "expr" => _ta_op("*", ix("w", "m"), ix("a", "m")),
            )
        ),
        "outer" => Dict(
            "params" => Any["q", "w", "c"], "body" => _ta_op(
                "+", _ta_ref("colsum", Dict("a" => "q", "w" => "w")),
                _ta_op("ifelse", _ta_op(">", "c", 0.5), ix("q", 2), _ta_op("*", 2.0, ix("q", 3)))
            )
        ),
        # Reads `x` on one arm only: a compound binding is part of the instance.
        "pick" => Dict("params" => Any["c", "x"], "body" => _ta_op("ifelse", _ta_op(">", "c", 0.5), _ta_op("^", "x", 2), 0.0)),
    )
    vars = Dict{String, Any}(
        "U" => Dict("type" => "parameter", "units" => "1", "shape" => Any["x"], "default" => Any[0.1 * sin(k) for k in 1:N]),
        "w" => Dict("type" => "parameter", "units" => "1", "shape" => Any["x"], "default" => Any[0.1 * k for k in 1:N]),
        "kc" => Dict("type" => "parameter", "units" => "1", "default" => 0.7),
        "r" => Dict("type" => "unknown", "units" => "1", "shape" => Any["x"]),
    )
    eqs = Any[Dict("lhs" => "r", "rhs" => _ta_ref("ramp", Dict()))]
    for (n, q) in enumerate(tracers)
        vars[q] = Dict("type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 1.0 + 0.1 * n)
        vars[q * "_bc"] = Dict("type" => "parameter", "units" => "1", "shape" => Any["bc"], "default" => Any[0.3 * n])
        bc = q * "_bc"
        ma = Dict(
            "op" => "makearray", "args" => Any[], "regions" => Any[Any[Any[1, 1]], Any[Any[2, N - 1]], Any[Any[N, N]]],
            "values" => Any[
                _ta_ref("flux_w", Dict("q" => q, "U" => "U", "qbc" => bc)),
                _ta_ref("flux", Dict("q" => q, "U" => "U")),
                _ta_ref("flux_e", Dict("q" => q, "U" => "U", "qbc" => bc)),
            ]
        )
        rhs = _ta_op(
            "+", _ta_op("-", ix(ma, "i"), _ta_op("*", 0.05, ix(q, "i"))),
            _ta_op("*", 0.01, _ta_ref("outer", Dict("q" => q, "w" => "w", "c" => "kc"))),
            _ta_op("*", 1.0e-3, _ta_ref("pick", Dict("c" => "kc", "x" => _ta_op("+", _ta_op("*", "kc", 2.0), "i")))),
            ix("r", "i")
        )
        push!(
            eqs, Dict(
                "lhs" => Dict(
                    "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Any[1, N]),
                    "expr" => Dict("op" => "D", "args" => Any[ix(q, "i")], "wrt" => "t")
                ),
                "rhs" => Dict("op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Any[1, N]), "expr" => rhs),
            )
        )
    end
    return Dict(
        "esm" => "2.0.0", "metadata" => Dict("name" => "template_element_calls_1d"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => N), "bc" => Dict("kind" => "interval", "size" => 1)),
        "models" => Dict("M" => Dict("operators" => tpl, "variables" => vars, "equations" => eqs)),
    )
end

@testset "array-valued templates, nested array arguments, inlined bindings" begin
    seen = Dict{Int, Any}()
    mktempdir() do dir
        for tracers in (["a"], ["a", "b", "c"])
            fix = joinpath(dir, "elemcalls_$(length(tracers)).esm")
            open(io -> JSON3.write(io, _ta_elem_document(tracers)), fix, "w")
            fast, counts, alloc = _ta_build_and_probe(fix)
            atload, _, _ = _ta_build_and_probe(fix; atload = true)
            interp, icounts, _ = _ta_build_and_probe(fix; compiler = :interpreter)
            @test alloc == 0
            for k in 1:3
                @test fast[k] == atload[k]
                @test interp[k] == atload[k]
                @test sum(abs, fast[k]) > 0
            end
            # No expansion sub-kernel; the flux family is one body.
            @test get(counts, :body_variants, 0) == 0
            @test get(counts, :call_targets_shared, 0) >= 2
            seen[length(tracers)] = (
                get(counts, :call_targets, 0), get(counts, :cg_call_fn, 0), get(counts, :codegen_kernel, 0),
            )
        end
    end
    # Compiled bodies, emitted functions and kernels do not grow with tracers.
    @test seen[3] == seen[1]
end

# A body that reads an ELEMENT of another template's array (`index(ref, s)`
# inside a body) is a body with an element call in it: the outer template is
# a call, not an expansion, and the bits are the expanded document's.
function _ta_inner_elem_document(tracers)
    N = _TA_N
    ix(a, s...) = _ta_op("index", a, s...)
    tpl = Dict{String, Any}(
        "sm" => Dict(
            "params" => Any["q"], "body" => Dict(
                "op" => "faq", "args" => Any[], "output_idx" => Any["i"], "ranges" => Dict("i" => Any[1, N]),
                "expr" => _ta_op("*", 0.5, _ta_op("+", ix("q", _ta_op("-", "i", 1)), ix("q", _ta_op("+", "i", 1)))),
            )
        ),
        "useelem" => Dict(
            "params" => Any["q", "c"], "body" => _ta_op(
                "*", "c", _ta_op("-", ix(_ta_ref("sm", Dict("q" => "q")), "i"), ix("q", "i"))
            )
        ),
    )
    vars = Dict{String, Any}("kc" => Dict("type" => "parameter", "units" => "1", "default" => 0.7))
    eqs = Any[]
    for (n, q) in enumerate(tracers)
        vars[q] = Dict("type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 1.0 + 0.1 * n)
        push!(
            eqs, Dict(
                "lhs" => Dict(
                    "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Any[1, N]),
                    "expr" => Dict("op" => "D", "args" => Any[ix(q, "i")], "wrt" => "t")
                ),
                "rhs" => Dict(
                    "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Any[1, N]),
                    "expr" => _ta_op("-", _ta_ref("useelem", Dict("q" => q, "c" => "kc")), _ta_op("*", 0.05, ix(q, "i")))
                ),
            )
        )
    end
    return Dict(
        "esm" => "2.0.0", "metadata" => Dict("name" => "template_inner_element_calls_1d"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => N)),
        "models" => Dict("M" => Dict("operators" => tpl, "variables" => vars, "equations" => eqs)),
    )
end

@testset "a body reading an element of an array-valued template" begin
    seen = Dict{Int, Any}()
    mktempdir() do dir
        for tracers in (["a"], ["a", "b", "c"])
            doc = _ta_inner_elem_document(tracers)
            fix = joinpath(dir, "innerelem_$(length(tracers)).esm")
            open(io -> JSON3.write(io, doc), fix, "w")
            # The build calls `useelem`; nothing is expanded.
            flat = flatten(load_path(fix))
            tt = EarthSciAST._TplTable(flat.template_registry)
            name = only(k for k in keys(flat.template_registry) if endswith(k, "useelem"))
            @test EarthSciAST._tpl_call_info(tt, name) !== nothing
            fast, counts, alloc = _ta_build_and_probe(fix)
            atload, _, _ = _ta_build_and_probe(fix; atload = true)
            interp, _, _ = _ta_build_and_probe(fix; compiler = :interpreter)
            @test alloc == 0
            for k in 1:3
                @test fast[k] == atload[k]
                @test interp[k] == atload[k]
                @test sum(abs, fast[k]) > 0
            end
            @test get(counts, :call_targets, 0) == 2
            seen[length(tracers)] = (get(counts, :call_targets, 0), get(counts, :codegen_kernel, 0))
        end
    end
    @test seen[3] == seen[1]
end

# A template with a parameter in a structural position (here an output index
# name) read with a name there is a template of its own: the reference is
# re-pointed at the instance, whose declaration has the value substituted and
# no structural parameter left.
@testset "structural parameters: one template per structural value" begin
    reg = EarthSciAST.OrderedDict{String, Any}(
        "ramp" => Dict{String, Any}(
            "params" => Any["n", "s"], "body" => Dict{String, Any}(
                "op" => "faq", "args" => Any[], "output_idx" => Any["n"], "ranges" => Dict{String, Any}("n" => Any[1, 4]),
                "expr" => _ta_op("*", "s", "n")
            )
        ),
    )
    tt = EarthSciAST._TplTable(reg)
    @test EarthSciAST._tpl_def(tt, "ramp").structural == ["n"]
    ref = EarthSciAST.expression_from_json(_ta_ref("ramp", Dict("n" => "g", "s" => 2.0)))
    inst = EarthSciAST._tpl_structural_refs(tt, ref)
    @test inst.name != "ramp" && startswith(inst.name, "ramp")
    @test sort!(collect(keys(inst.bindings))) == ["s"]
    d = EarthSciAST._tpl_def(tt, inst.name)
    @test isempty(d.structural) && d.params == ["s"]
    @test d.closed.body.output_idx == ["g"]
    # A reference whose structural binding is not a name or a number keeps
    # the template.
    ref2 = EarthSciAST.expression_from_json(_ta_ref("ramp", Dict("n" => _ta_op("+", "g", 1), "s" => 2.0)))
    @test EarthSciAST._tpl_structural_refs(tt, ref2).name == "ramp"
end

# An elementwise array observed that broadcasts (`v = rh * c`, `rh` over `[lev]`,
# `v` over `[lev, bin]`), passed whole to a reference's array parameter: it is
# the `faq` it denotes, aligned by index-set name, and the reference stays a
# call. The observed used to be folded into the binding instead, an
# expression the call cannot pass as an array.
function _ta_bcast_document(nlev, nbin; nested)
    ix(v, i...) = _ta_op("index", v, i...)
    inner = nested ? _ta_ref("zi", Dict{String, Any}("a" => "a", "e" => "e", "tw" => "tw")) : "a"
    body = _ta_op(
        "+",
        Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => Dict("e" => Any[1, 3]),
            "reduce" => "+", "expr" => _ta_op("/", ix("elec", "k", "b", "e"), inner)
        ),
        _ta_op("*", ix("v", "k", "b"), "a")
    )
    bind = Dict{String, Any}("a" => ix("aw", "k", "b"), "k" => "k", "b" => "b", "elec" => "elec", "v" => "v")
    nested && (bind["tw"] = "tw")
    faq(e) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any["k", "b"],
        "ranges" => Dict("k" => Dict("from" => "lev"), "b" => Dict("from" => "bin")), "expr" => e
    )
    return Dict{String, Any}(
        "esm" => "2.5.0", "metadata" => Dict("name" => "m"),
        "index_sets" => Dict(
            "lev" => Dict("kind" => "interval", "size" => nlev),
            "bin" => Dict("kind" => "interval", "size" => nbin),
            "el" => Dict("kind" => "interval", "size" => 3)
        ),
        "models" => Dict(
            "P" => Dict(
                "operators" => Dict(
                    "zw" => Dict("params" => vcat(["a", "k", "b", "elec", "v"], nested ? ["tw"] : String[]), "body" => body),
                    "zi" => Dict("params" => ["a", "e", "tw"], "body" => _ta_op("+", _ta_op("*", ix("tw", "e"), "a"), 1))
                ),
                "variables" => Dict(
                    "aw" => Dict("type" => "unknown", "shape" => ["lev", "bin"], "default" => 0.5),
                    "water" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                    "v" => Dict("type" => "unknown", "shape" => ["lev", "bin"]),
                    "elec" => Dict("type" => "parameter", "shape" => ["lev", "bin", "el"], "default" => 3.0),
                    "rh" => Dict("type" => "parameter", "shape" => ["lev"], "default" => 3.0),
                    "tw" => Dict("type" => "parameter", "shape" => ["el"], "default" => 1.0),
                    "c" => Dict("type" => "parameter", "default" => 0.5)
                ),
                "equations" => Any[
                    Dict("lhs" => "water", "rhs" => faq(_ta_ref("zw", bind))),
                    Dict("lhs" => "v", "rhs" => _ta_op("*", "rh", "c")),
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["aw"], "wrt" => "t"),
                        "rhs" => faq(_ta_op("-", ix("water", "k", "b"), ix("aw", "k", "b")))
                    ),
                ]
            )
        )
    )
end

@testset "an elementwise observed that broadcasts, passed whole to a reference" begin
    # water = sum_e elec / d + v a, d = a (or tw[e] a + 1 = 1.5), v = rh c = 1.5:
    # 3 * 6 + 0.75 (nested: 3 * 2 + 0.75); du = water - aw.
    for (nlev, nbin) in ((1, 1), (2, 3)), nested in (false, true), program_build in (false, true)
        (prob, counts) = EarthSciAST._with_counts(
            () -> esm_problem(
                _ta_bcast_document(nlev, nbin; nested), (0.0, 1.0);
                compiler = :native, program_build = program_build
            )
        )
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        @test du == fill(nested ? 6.25 : 18.25, nlev * nbin)
        @test get(counts, :call_targets, 0) >= (nested ? 2 : 1)
    end
end

# A binding the body reads on some paths only that is a scalar reduction
# (`sum over a` of an array read at the enclosing cell's index) is compiled
# into the instance with its own index kept a name, as the expansion reads it:
# the reference is a call, and the derivative is the hand-expanded document's.
function _ta_reduction_binding_document(; expanded::Bool)
    N = 4
    ix(a, s...) = _ta_op("index", a, s...)
    red = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => Any[], "reduce" => "+",
        "ranges" => Dict("a" => Dict("from" => "x")),
        "expr" => _ta_op("ifelse", _ta_op("==", "a", "i"), _ta_op("*", ix("M.A", "a"), ix("M.u", "a")), 0)
    )
    pick(g, v) = _ta_op("ifelse", _ta_op("==", g, 2), v, 0)
    body = expanded ? pick(ix("M.G", "i"), red) :
        _ta_ref("pick", Dict("g" => ix("M.G", "i"), "v" => red))
    return Dict(
        "esm" => "2.0.0", "metadata" => Dict("name" => "template_reduction_binding"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => N)),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict("pick" => Dict("params" => Any["g", "v"], "body" => pick("g", "v"))),
                "variables" => Dict(
                    "A" => Dict("type" => "parameter", "units" => "1", "shape" => Any["x"], "default" => Any[1.0, 2.0, 3.0, 4.0]),
                    "G" => Dict("type" => "parameter", "units" => "1", "shape" => Any["x"], "default" => Any[2.0, 1.0, 2.0, 2.0]),
                    "u" => Dict("type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 0.5),
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => Dict(
                            "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Dict("from" => "x")),
                            "expr" => Dict("op" => "D", "args" => Any[ix("M.u", "i")], "wrt" => "t")
                        ),
                        "rhs" => Dict(
                            "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Dict("from" => "x")),
                            "expr" => body
                        ),
                    ),
                ],
            ),
        ),
    )
end

@testset "a scalar reduction bound to a parameter read on some paths" begin
    du_of(doc; kw...) = begin
        flat = flatten(EarthSciAST.load_string(JSON3.write(doc)))
        prob = EarthSciAST.esm_problem(flat, (0.0, 1.0); kw...)
        u = collect(1.0:length(prob.u0))
        du = zeros(length(u))
        prob.f!(du, u, prob.p, 0.0)
        du
    end
    for compiler in (:interpreter, :native), runtime in (false, true)
        compiler === :interpreter && runtime && continue
        kw = runtime ? (; compiler, runtime_array_parameters = true) : (; compiler)
        want = du_of(_ta_reduction_binding_document(; expanded = true); kw...)
        @test want == [1.0, 0.0, 9.0, 16.0]
        @test du_of(_ta_reduction_binding_document(; expanded = false); kw...) == want
    end
end

@testset "a conditional template binding refuses a ragged reduction at admission" begin
    doc = _ta_reduction_binding_document(; expanded = false)
    doc["index_sets"]["neighbors"] = Dict(
        "kind" => "ragged", "of" => ["x"], "offsets" => "M.counts", "values" => "M.neighbors"
    )
    model = doc["models"]["M"]
    model["variables"]["counts"] = Dict("type" => "parameter", "shape" => ["x"], "default" => fill(1.0, 4))
    model["variables"]["neighbors"] = Dict(
        "type" => "parameter", "shape" => ["x", "x"], "default" => [fill(1.0, 4) for _ in 1:4]
    )
    model["variables"]["G"]["default"] = [2.0, 2.0, 2.0, 1.0]
    red = only(model["equations"])["rhs"]["expr"]["bindings"]["v"]
    red["ranges"] = Dict("a" => Dict("from" => "neighbors", "of" => ["i"]))
    red["expr"] = _ta_op("index", "M.A", _ta_op("+", "i", 1))

    flat = flatten(EarthSciAST.load_string(JSON3.write(doc)))
    @test_throws r"template reference '.*pick.*' cannot be compiled as a call" esm_problem(flat, (0.0, 1.0))
end

@testset "a reduction in an array argument keeps its own index" begin
    ix(a, i) = _ta_op("index", a, i)
    faq(outs, ranges, expr) = Dict(
        "op" => "faq", "args" => Any[], "output_idx" => outs,
        "ranges" => ranges, "expr" => expr
    )
    function red(expr)
        r = faq(String[], Dict("j" => [1, 3]), expr)
        r["reduce"] = "+"
        return r
    end
    grid(i, expr) = faq([i], Dict(i => Dict("from" => "cells")), expr)
    doc = Dict(
        "esm" => "2.6.0", "metadata" => Dict("name" => "array_argument_reduction"),
        "index_sets" => Dict("cells" => Dict("kind" => "interval", "size" => 3)),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict(
                    "add_total" => Dict(
                        "params" => ["a"], "body" => grid("q", _ta_op("+", "q", red(ix("a", "j"))))
                    )
                ),
                "variables" => Dict(
                    "x" => Dict("type" => "unknown", "shape" => ["cells"], "default" => [1.0, 2.0, 3.0])
                ),
                "equations" => [
                    Dict(
                        "lhs" => Dict("op" => "D", "args" => ["x"], "wrt" => "t"),
                        "rhs" => _ta_ref("add_total", Dict("a" => grid("i", red(_ta_op("*", "j", ix("x", "i"))))))
                    ),
                ]
            )
        )
    )
    prob = esm_problem(doc, (0.0, 1.0); compiler = :native)
    du = similar(prob.u0)
    prob.f!(du, prob.u0, prob.p, 0.0)
    @test du == [37.0, 38.0, 39.0]
end

@testset "template FAQ element reads" begin
    faq(outs, ranges, expr) = Dict{String, Any}(
        "op" => "faq", "args" => [], "output_idx" => outs, "ranges" => ranges, "expr" => expr
    )
    ix(a, s) = _ta_op("index", a, s)
    ref(name) = _ta_ref(name, Dict())
    definition(body) = Dict("params" => [], "body" => body)
    grid(expr) = faq(["i"], Dict("i" => Dict("from" => "cells")), expr)
    function rates(operators, rhs)
        doc = Dict(
            "esm" => "2.5.0", "metadata" => Dict("name" => "template_faq_elements"),
            "index_sets" => Dict("cells" => Dict("kind" => "interval", "size" => 3)),
            "models" => Dict(
                "M" => Dict(
                    "operators" => operators,
                    "variables" => Dict(
                        "q" => Dict("type" => "parameter", "shape" => ["cells"], "default" => [10.0, 20.0, 30.0]),
                        "u" => Dict("type" => "unknown", "shape" => ["cells"], "default" => 0.0),
                    ),
                    "equations" => [Dict("lhs" => Dict("op" => "D", "args" => ["u"], "wrt" => "t"), "rhs" => rhs)]
                )
            )
        )
        prob = esm_problem(doc, (0.0, 1.0); compiler = :native)
        du = similar(prob.u0)
        prob.f!(du, prob.u0, prob.p, 0.0)
        return du
    end

    @testset "indexed calls use positions and whole views use coordinates" begin
        profile = faq(["j"], Dict("j" => [0, 2], "m" => [1, 2]), _ta_op("*", "m", ix("q", _ta_op("+", "j", 1))))
        profile["args"] = ["q"]
        operators = Dict("profile" => definition(profile), "sample" => definition(ix(ref("profile"), "i")))
        expected = [30, 60, 90]
        @test rates(operators, grid(ref("sample"))) == expected
        @test rates(operators, grid(ix(ref("profile"), "i"))) == expected
        @test rates(operators, ref("profile")) == expected
    end
    @testset "strided FAQ reads round runtime positions before converting to coordinates" begin
        profile = faq(["j"], Dict("j" => [1, 2, 3]), ix("q", "j"))
        profile["args"] = ["q"]
        position = _ta_op("+", "t", 1.4)
        operators = Dict(
            "profile" => definition(profile),
            "sample" => definition(ix(ref("profile"), position)),
            "inline_sample" => definition(ix(profile, position)),
        )
        expected = fill(10.0, 3)
        @test rates(operators, grid(ix(profile, position))) == expected
        @test rates(operators, grid(ix(ref("profile"), position))) == expected
        @test rates(operators, grid(ref("sample"))) == expected
        @test rates(operators, grid(ref("inline_sample"))) == expected
        @test rates(operators, grid(ix(ref("profile"), _ta_op("min", "i", 2)))) == [10, 30, 30]
    end
    @testset "a nested reduction cannot capture the subscript" begin
        total = faq(String[], Dict("i" => [1, 2]), _ta_op("+", "j", "i"))
        profile = faq(["j"], Dict("j" => [1, 3]), total)
        @test rates(Dict("sample" => definition(ix(profile, "i"))), grid(ref("sample"))) == [5, 7, 9]
        @test rates(Dict("sample" => definition(grid(ix(profile, "i")))), ref("sample")) == [5, 7, 9]
    end
    @testset "a filtered element with no contracted ranges uses the semiring identity" begin
        profile = faq(["j"], Dict("j" => Dict("from" => "cells")), ix("q", "j"))
        profile["args"] = ["q"]
        profile["filter"] = _ta_op(">=", "j", 2)
        profile["semiring"] = "max_sum"
        @test rates(Dict("sample" => definition(ix(profile, "i"))), grid(ref("sample"))) == [-Inf, 20, 30]
    end
end

# A scalar argument that a body uses as a subscript: at one site the cell's own
# index, which is always on the axis, at another a parameter, which may not be.
# The body is emitted once for each: the first reads without a range test, the
# second keeps it.
@testset "a subscript argument known to be on its axis" begin
    N = _TA_N
    ix(a, s...) = _ta_op("index", a, s...)
    doc = Dict(
        "esm" => "2.0.0", "metadata" => Dict("name" => "subscript_argument"),
        "index_sets" => Dict("x" => Dict("kind" => "interval", "size" => N)),
        "models" => Dict(
            "M" => Dict(
                "operators" => Dict(
                    "row" => Dict(
                        "params" => Any["K", "q", "r"], "body" => Dict(
                            "op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => Dict("m" => Any[1, N]),
                            "expr" => _ta_op("*", ix("K", "r", "m"), ix("q", "m")),
                        )
                    ),
                ),
                "variables" => Dict(
                    "q" => Dict("type" => "unknown", "units" => "1", "shape" => Any["x"], "default" => 1.0),
                    "kr" => Dict("type" => "parameter", "units" => "1", "default" => 2.0),
                    "K" => Dict(
                        "type" => "parameter", "units" => "1", "shape" => Any["x", "x"],
                        "default" => Any[Any[0.1 * sin(i + 3.0 * m) for m in 1:N] for i in 1:N]
                    ),
                ),
                "equations" => Any[
                    Dict(
                        "lhs" => Dict(
                            "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Any[1, N]),
                            "expr" => Dict("op" => "D", "args" => Any[ix("q", "i")], "wrt" => "t")
                        ),
                        "rhs" => Dict(
                            "op" => "faq", "output_idx" => Any["i"], "args" => Any[], "ranges" => Dict("i" => Any[1, N]),
                            "expr" => _ta_op(
                                "+", _ta_ref("row", Dict("K" => "K", "q" => "q", "r" => "i")),
                                _ta_op("*", ix("q", "i"), _ta_ref("row", Dict("K" => "K", "q" => "q", "r" => "kr")))
                            )
                        ),
                    ),
                ],
            )
        ),
    )
    mktempdir() do dir
        fix = joinpath(dir, "subscript_argument.esm")
        open(io -> JSON3.write(io, doc), fix, "w")
        fast, counts, alloc = _ta_build_and_probe(fix)
        atload, _, _ = _ta_build_and_probe(fix; atload = true)
        interp, _, _ = _ta_build_and_probe(fix; compiler = :interpreter)
        @test alloc == 0
        @test fast == atload == interp
        @test all(du -> sum(abs, du) > 0, fast)
        @test get(counts, :call_targets, 0) == 1
        @test get(counts, :call_subscripts_in_range, 0) == 1
        @test get(counts, :cg_call_fn, 0) == 2

        # Each body proves m for K[r,m] and q[m]. Only the specialized
        # body also proves r. Pass kr at both sites for a checked baseline.
        model = doc["models"]["M"]
        rhs = model["equations"][1]["rhs"]
        bindings = rhs["expr"]["args"][1]["bindings"]
        bindings["r"] = "kr"
        open(io -> JSON3.write(io, doc), fix, "w")
        _, baseline, _ = _ta_build_and_probe(fix)
        @test baseline[:gather_in_range] == 2
        @test counts[:gather_in_range] == 2 * baseline[:gather_in_range] + 1
        bindings["r"] = "i"

        # A subscript that leaves the axis is refused, as before, by every
        # form: the tested body's call raises it, never a silent read.
        doc["models"]["M"]["variables"]["kr"]["default"] = N + 1.0
        off = joinpath(dir, "subscript_off_axis.esm")
        open(io -> JSON3.write(io, doc), off, "w")
        faults = map(((false, :native), (true, :native), (false, :interpreter))) do (atload, compiler)
            try
                _ta_build_and_probe(off; atload = atload, compiler = compiler)
                nothing
            catch err
                (typeof(err), sprint(showerror, err))
            end
        end
        @test faults[1] !== nothing
        @test faults[1] == faults[2] == faults[3]

        @testset "nested calls share a checked body beyond the variant limit" begin
            model["variables"]["kr"]["default"] = 2.0
            ops = Dict{String, Any}()
            params = ["K", "a", "b", "c", "runtime"]
            ops["leaf"] = Dict(
                "params" => params, "body" => _ta_op(
                    "+",
                    ix("K", "a", "b"), ix("K", "b", "c"), ix("K", "c", "runtime")
                )
            )
            target = "leaf"
            for arg in ("a", "b", "c")
                forward = Dict(p => p for p in params)
                body = _ta_op(
                    "+", _ta_ref(target, forward),
                    _ta_ref(target, merge(forward, Dict(arg => "runtime")))
                )
                target = "wrap_" * arg
                ops[target] = Dict("params" => params, "body" => body)
            end
            model["operators"] = ops
            rhs["expr"] = _ta_ref(target, Dict("K" => "K", "a" => "i", "b" => "i", "c" => "i", "runtime" => "kr"))
            open(io -> JSON3.write(io, doc), fix, "w")
            nested, stats, _ = _ta_build_and_probe(fix)
            @test nested == first(_ta_build_and_probe(fix; compiler = :interpreter))
            @test stats[:call_targets] == 4
            # Each wrapper doubles the masks reaching its callee. The
            # leaf receives eight masks but emits only four bodies.
            @test stats[:cg_call_fn] == 1 + 2 + 4 + 4
        end
    end
end
